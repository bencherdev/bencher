use std::{fmt, time::Duration};

use bencher_valid::{
    DateTime, GitHash, GitHubAppSlug, GitHubInstallationId, GitHubOwnerId, GitHubRepositoryId,
    GitHubRepositoryName, Jwt, NonEmpty, Secret, ValidError,
};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

use crate::{
    GitHubCommitsError, GitHubHost, GitHubInstallationChange, GitHubWebhookError,
    api::{Authorization, GitHubApi, GitHubApiError, JsonOwner},
    webhook,
};

/// Issued this far in the past, so a GitHub clock behind ours still accepts the JWT.
const JWT_DRIFT_SECS: i64 = 60;
/// GitHub refuses a JWT that expires more than 10 minutes after its own clock.
const JWT_TTL_SECS: i64 = 9 * 60;

/// The GitHub App that mints the tokens for a linked repository.
pub struct GitHubApp {
    client_id: NonEmpty,
    slug: GitHubAppSlug,
    key: EncodingKey,
    webhook_secret: Secret,
    host: GitHubHost,
    api: GitHubApi,
}

#[derive(Debug, thiserror::Error)]
pub enum GitHubAppError {
    #[error("Failed to read the GitHub App private key: {0}")]
    Key(jsonwebtoken::errors::Error),
    #[error("Failed to create a reqwest client: {0}")]
    Reqwest(reqwest::Error),
    #[error("Failed to sign a GitHub App JWT: {0}")]
    Sign(jsonwebtoken::errors::Error),
    #[error("Failed to mint an installation token: {0}")]
    Mint(GitHubApiError),
    #[error("GitHub minted a token for repositories {returned:?} instead of only {requested}")]
    Repositories {
        requested: GitHubRepositoryId,
        returned: Vec<GitHubRepositoryId>,
    },
    #[error("Failed to parse the minted repository's name: {0}")]
    RepositoryName(ValidError),
    #[error("Failed to look up the repository's installation: {0}")]
    Installation(GitHubApiError),
    #[error("Failed to look up the installation's page: {0}")]
    InstallationPage(GitHubApiError),
}

impl GitHubApp {
    /// The app is the one that `client_id` names, which GitHub accepts as the JWT issuer.
    pub fn new(
        client_id: NonEmpty,
        slug: GitHubAppSlug,
        private_key: &Secret,
        webhook_secret: Secret,
    ) -> Result<Self, GitHubAppError> {
        Self::new_with_host(
            client_id,
            slug,
            private_key,
            webhook_secret,
            GitHubHost::default(),
        )
    }

    /// The app registered on `host` in place of github.com.
    pub fn new_with_host(
        client_id: NonEmpty,
        slug: GitHubAppSlug,
        private_key: &Secret,
        webhook_secret: Secret,
        host: GitHubHost,
    ) -> Result<Self, GitHubAppError> {
        let key = EncodingKey::from_rsa_pem(private_key.as_ref().as_bytes())
            .map_err(GitHubAppError::Key)?;
        let api = GitHubApi::for_host(reqwest::Client::builder(), &host)
            .map_err(GitHubAppError::Reqwest)?;
        let app = Self {
            client_id,
            slug,
            key,
            webhook_secret,
            host,
            api,
        };
        // jsonwebtoken reads an RSA key only when it signs, so a key that cannot sign fails here.
        app.jwt(DateTime::now()).map_err(GitHubAppError::Key)?;
        Ok(app)
    }

    /// Sends every request to `base` instead of GitHub, as github.com lays its API out, with the
    /// default timeout.
    #[cfg(any(test, feature = "test-base-url"))]
    pub fn with_base_url(self, base: Url) -> Result<Self, GitHubAppError> {
        Ok(Self {
            api: GitHubApi::new(base, crate::api::TIMEOUT).map_err(GitHubAppError::Reqwest)?,
            ..self
        })
    }

    /// Each request waits `timeout` for GitHub's answer.
    pub fn with_timeout(self, timeout: Duration) -> Result<Self, GitHubAppError> {
        Ok(Self {
            api: self
                .api
                .with_timeout(timeout)
                .map_err(GitHubAppError::Reqwest)?,
            ..self
        })
    }

    pub fn webhook_secret(&self) -> &Secret {
        &self.webhook_secret
    }

    /// The app's slug, which names its bot user `{slug}[bot]`.
    pub fn slug(&self) -> &GitHubAppSlug {
        &self.slug
    }

    /// The GitHub instance the app is registered on.
    pub fn host(&self) -> &GitHubHost {
        &self.host
    }

    /// The GitHub REST API that the app mints on, for the requests an installation token makes.
    pub fn api(&self) -> &GitHubApi {
        &self.api
    }

    /// The change a webhook delivery makes, once its signature proves that the app's webhook
    /// secret signed its body. Any other event or action makes none.
    pub fn webhook(
        &self,
        signature: Option<&str>,
        event: Option<&str>,
        body: &[u8],
    ) -> Result<Option<GitHubInstallationChange>, GitHubWebhookError> {
        webhook::delivery(&self.webhook_secret, signature, event, body)
    }

    /// Where a user installs the app, with `state` to carry back to the app's first callback URL.
    pub fn install_url(&self, state: &Jwt) -> Url {
        let mut url = self.host.install(&self.slug);
        url.query_pairs_mut().append_pair("state", state.as_ref());
        url
    }

    /// Mints a token that can write the checks and the pull requests of the one repository and
    /// nothing else.
    pub async fn mint_post(
        &self,
        now: DateTime,
        installation: GitHubInstallationId,
        repository: GitHubRepositoryId,
    ) -> Result<GitHubInstallationToken, GitHubAppError> {
        let JsonMinted {
            token,
            repositories,
        } = self
            .mint_for(
                now,
                installation,
                repository,
                CHECKS_AND_PULL_REQUESTS_WRITE,
            )
            .await?;
        let (_, full_name) = minted_repository(repository, &repositories)?;
        Ok(GitHubInstallationToken { token, full_name })
    }

    /// Mints a token that can read the contents of the one repository and nothing else.
    pub async fn mint_read(
        &self,
        now: DateTime,
        installation: GitHubInstallationId,
        repository: GitHubRepositoryId,
    ) -> Result<GitHubReadToken, GitHubAppError> {
        let JsonMintedRead {
            token,
            expires_at,
            repositories,
        } = self
            .mint_for(now, installation, repository, CONTENTS_READ)
            .await?;
        let (owner_id, full_name) = minted_repository(repository, &repositories)?;
        Ok(GitHubReadToken {
            token,
            owner_id,
            full_name,
            expires_at,
        })
    }

    async fn mint_for<T>(
        &self,
        now: DateTime,
        installation: GitHubInstallationId,
        repository: GitHubRepositoryId,
        permissions: JsonMintPermissions,
    ) -> Result<T, GitHubAppError>
    where
        T: DeserializeOwned,
    {
        let jwt = self.jwt(now).map_err(GitHubAppError::Sign)?;
        let mint = JsonMint {
            repository_ids: [repository],
            permissions,
        };
        self.api
            .post(
                &[
                    "app",
                    "installations",
                    &installation.to_string(),
                    "access_tokens",
                ],
                &jwt,
                &mint,
            )
            .await
            .map_err(GitHubAppError::Mint)
    }

    /// The message of each commit, by its hash, in the repository that `token` can read: none for
    /// a hash that names no commit there. One request asks for every hash.
    pub async fn commit_messages(
        &self,
        token: &Secret,
        full_name: &GitHubRepositoryName,
        hashes: &[GitHash],
    ) -> Result<Vec<(GitHash, Option<String>)>, GitHubCommitsError> {
        crate::graphql::commit_messages(&self.api, token, full_name, hashes).await
    }

    /// The installation of the app that holds the repository now, if any does.
    pub async fn repository_installation(
        &self,
        now: DateTime,
        full_name: &GitHubRepositoryName,
    ) -> Result<Option<GitHubInstallationId>, GitHubAppError> {
        let jwt = self.jwt(now).map_err(GitHubAppError::Sign)?;
        match self
            .api
            .get_following_redirect(
                &["repos", full_name.owner(), full_name.name(), "installation"],
                Authorization::Bearer(&jwt),
            )
            .await
        {
            Ok(JsonRepositoryInstallation { id }) => Ok(Some(id)),
            Err(GitHubApiError::NotFound) => Ok(None),
            Err(e) => Err(GitHubAppError::Installation(e)),
        }
    }

    /// The installation's page on GitHub, where its owner approves the app's permissions.
    pub async fn installation_url(
        &self,
        now: DateTime,
        installation: GitHubInstallationId,
    ) -> Result<Url, GitHubAppError> {
        let jwt = self.jwt(now).map_err(GitHubAppError::Sign)?;
        let JsonInstallationPage { html_url } = self
            .api
            .get(
                &["app", "installations", &installation.to_string()],
                &[],
                &jwt,
            )
            .await
            .map_err(GitHubAppError::InstallationPage)?;
        Ok(html_url)
    }

    fn jwt(&self, now: DateTime) -> jsonwebtoken::errors::Result<String> {
        let now = now.timestamp();
        let claims = JsonAppClaims {
            iat: now - JWT_DRIFT_SECS,
            exp: now + JWT_TTL_SECS,
            iss: &self.client_id,
        };
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key)
    }
}

impl fmt::Debug for GitHubApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubApp")
            .field("client_id", &self.client_id)
            .field("slug", &self.slug)
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// The owner and the full name of the one repository a token was minted for, if it is the one
/// requested.
fn minted_repository(
    requested: GitHubRepositoryId,
    repositories: &[JsonMintedRepository],
) -> Result<(GitHubOwnerId, GitHubRepositoryName), GitHubAppError> {
    if let [
        JsonMintedRepository {
            id,
            owner: JsonOwner {
                id: owner_id,
                login,
            },
            name,
        },
    ] = repositories
        && *id == requested
    {
        return GitHubRepositoryName::new(login, name)
            .map(|full_name| (*owner_id, full_name))
            .map_err(GitHubAppError::RepositoryName);
    }
    Err(GitHubAppError::Repositories {
        requested,
        returned: repositories.iter().map(|minted| minted.id).collect(),
    })
}

/// A one-hour installation token, and the current full name of the one repository it can write.
pub struct GitHubInstallationToken {
    pub token: Secret,
    pub full_name: GitHubRepositoryName,
}

impl fmt::Debug for GitHubInstallationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubInstallationToken")
            .field("full_name", &self.full_name)
            .finish_non_exhaustive()
    }
}

/// An installation token that can read the one repository, the repository's owner and current full
/// name, and when the token expires.
pub struct GitHubReadToken {
    pub token: Secret,
    pub owner_id: GitHubOwnerId,
    pub full_name: GitHubRepositoryName,
    pub expires_at: DateTime,
}

impl fmt::Debug for GitHubReadToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubReadToken")
            .field("owner_id", &self.owner_id)
            .field("full_name", &self.full_name)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct JsonAppClaims<'a> {
    iat: i64,
    exp: i64,
    iss: &'a NonEmpty,
}

#[derive(Serialize)]
struct JsonMint {
    repository_ids: [GitHubRepositoryId; 1],
    permissions: JsonMintPermissions,
}

#[derive(Serialize)]
struct JsonMintPermissions {
    #[serde(skip_serializing_if = "Option::is_none")]
    contents: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checks: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pull_requests: Option<&'static str>,
}

const CONTENTS_READ: JsonMintPermissions = JsonMintPermissions {
    contents: Some("read"),
    checks: None,
    pull_requests: None,
};
const CHECKS_AND_PULL_REQUESTS_WRITE: JsonMintPermissions = JsonMintPermissions {
    contents: None,
    checks: Some("write"),
    pull_requests: Some("write"),
};

#[derive(Deserialize)]
struct JsonMinted {
    token: Secret,
    repositories: Vec<JsonMintedRepository>,
}

#[derive(Deserialize)]
struct JsonMintedRead {
    token: Secret,
    expires_at: DateTime,
    repositories: Vec<JsonMintedRepository>,
}

#[derive(Deserialize)]
struct JsonMintedRepository {
    id: GitHubRepositoryId,
    owner: JsonOwner,
    name: String,
}

#[derive(Deserialize)]
struct JsonRepositoryInstallation {
    id: GitHubInstallationId,
}

#[derive(Deserialize)]
struct JsonInstallationPage {
    html_url: Url,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use bencher_valid::{
        DateTime, GitHash, GitHubInstallationId, GitHubOwnerId, GitHubRepositoryId, Jwt, Secret,
    };
    use jsonwebtoken::{Algorithm, DecodingKey, Validation};
    use serde::Deserialize;

    use super::{GitHubApp, GitHubAppError, GitHubInstallationToken, GitHubReadToken};
    use crate::{
        GitHubApiError, GitHubCommitsError, GitHubHost,
        api::USER_AGENT,
        test_server::{
            HOLD, Received, Server, app_key, fresh_key, install_crypto_provider, run_out,
        },
    };

    const CLIENT_ID: &str = "Iv1.0123456789abcdef";
    const SLUG: &str = "bencher-test";
    const INSTALLATION_ID: u64 = 2048;
    const REPOSITORY_ID: u64 = 4096;
    const OTHER_REPOSITORY_ID: u64 = 8192;
    const OWNER_ID: u64 = 1024;
    const OTHER_INSTALLATION_ID: u64 = 6000;
    const ELSEWHERE: &str = "https://elsewhere.example/repositories/4096/installation";
    const TOKEN: &str = "installation-token-marker";
    const WEBHOOK_SECRET: &str = "webhook-secret-marker";
    /// A state in the shape of a JWT, which the install page carries as it is.
    const STATE: &str = "aGVhZGVy.cGF5bG9hZA.c2lnbmF0dXJl";
    const REPOSITORY_INACCESSIBLE: &str = "There is at least one repository that does not exist or is not accessible to the parent installation.";
    const PERMISSIONS_NOT_GRANTED: &str =
        "The permissions requested are not granted to this installation.";
    const SECONDARY: &str =
        "You have exceeded a secondary rate limit. Please wait a few minutes before you try again.";

    #[derive(Debug, Deserialize)]
    struct Claims {
        iat: i64,
        exp: i64,
        iss: String,
    }

    /// The app's key pair: the private key as a PKCS#8 PEM, and the public key to verify with.
    fn key_pair() -> (Secret, DecodingKey) {
        let (private_key, public_key) = app_key();
        (private_key, DecodingKey::from_rsa_der(&public_key))
    }

    fn app(private_key: &Secret, server: Option<&Server>) -> GitHubApp {
        install_crypto_provider();
        let app = GitHubApp::new(
            CLIENT_ID.parse().unwrap(),
            SLUG.parse().unwrap(),
            private_key,
            WEBHOOK_SECRET.parse().unwrap(),
        )
        .unwrap();
        if let Some(server) = server {
            app.with_base_url(server.base()).unwrap()
        } else {
            app
        }
    }

    /// The app on a GitHub Enterprise Server whose root is the fake GitHub's base.
    fn enterprise_app(private_key: &Secret, server: &Server) -> GitHubApp {
        install_crypto_provider();
        GitHubApp::new_with_host(
            CLIENT_ID.parse().unwrap(),
            SLUG.parse().unwrap(),
            private_key,
            WEBHOOK_SECRET.parse().unwrap(),
            GitHubHost::new(server.base()),
        )
        .unwrap()
    }

    fn installation() -> GitHubInstallationId {
        GitHubInstallationId::try_from(INSTALLATION_ID).unwrap()
    }

    fn repository() -> GitHubRepositoryId {
        GitHubRepositoryId::try_from(REPOSITORY_ID).unwrap()
    }

    fn minted(repositories: &str) -> (u16, String) {
        (
            201,
            format!(
                r#"{{"token": "{TOKEN}", "expires_at": "2024-07-11T07:23:00Z", "permissions": {{"contents": "write", "metadata": "read"}}, "repository_selection": "selected", "repositories": [{repositories}]}}"#
            ),
        )
    }

    fn minted_repository(id: u64) -> String {
        named_minted_repository(id, &format!("repo-{id}"))
    }

    fn named_minted_repository(id: u64, name: &str) -> String {
        format!(
            r#"{{"id": {id}, "name": "{name}", "full_name": "octo-cat/{name}", "owner": {{"login": "octo-cat", "id": {OWNER_ID}}}}}"#
        )
    }

    /// The claims of an RS256 JWT, verified with `public`.
    fn verify(jwt: &str, public: &DecodingKey) -> Result<Claims, jsonwebtoken::errors::Error> {
        let mut validation = Validation::new(Algorithm::RS256);
        // The claims are asserted against the fixed test clock instead.
        validation.validate_exp = false;
        validation.required_spec_claims.clear();
        jsonwebtoken::decode::<Claims>(jwt, public, &validation).map(|data| data.claims)
    }

    // Kills a wrong algorithm, issuer, or signing key, and any shift of the issue or expiry time.
    #[test]
    fn the_jwt_is_signed_by_the_app_key_for_nine_minutes() {
        let (private_key, public) = key_pair();
        let (_other_private_key, other_public) = fresh_key();
        let other_public = DecodingKey::from_rsa_der(&other_public);
        let now = DateTime::TEST.timestamp();

        let jwt = app(&private_key, None).jwt(DateTime::TEST).unwrap();

        let header = jsonwebtoken::decode_header(&jwt).unwrap();
        assert_eq!(header.alg, Algorithm::RS256);
        let claims = verify(&jwt, &public).unwrap();
        assert_eq!(claims.iss, CLIENT_ID);
        assert_eq!(claims.iat, now - 60);
        assert_eq!(claims.exp, now + 9 * 60);
        verify(&jwt, &other_public).unwrap_err();
    }

    // Kills a `new` that skips the signing check, which lets a key that cannot sign fail every
    // mint instead of the boot.
    #[test]
    fn new_refuses_a_key_that_cannot_sign() {
        install_crypto_provider();
        let (_private_key, public_key) = app_key();
        let public_key = format!(
            "-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n",
            STANDARD.encode(public_key)
        );

        let error = GitHubApp::new(
            CLIENT_ID.parse().unwrap(),
            SLUG.parse().unwrap(),
            &public_key.parse().unwrap(),
            WEBHOOK_SECRET.parse().unwrap(),
        )
        .unwrap_err();

        assert!(matches!(error, GitHubAppError::Key(_)), "{error:?}");
    }

    // Kills a post mint that asks for contents, for any other permission or access, or for any
    // other or more repositories, that sends anywhere else, under any other JWT, or with no user
    // agent, that reads the owner or the name from anywhere else, or that refuses a token for
    // exactly the one repository.
    #[tokio::test]
    async fn the_post_mint_asks_for_one_repository_with_checks_and_pull_requests_write() {
        let (private_key, public) = key_pair();
        let server = Server::start(vec![minted(&minted_repository(REPOSITORY_ID))]).await;

        let token = app(&private_key, Some(&server))
            .mint_post(DateTime::TEST, installation(), repository())
            .await
            .unwrap();

        assert_eq!(token.token.as_ref(), TOKEN);
        assert_eq!(
            (token.full_name.owner(), token.full_name.name()),
            ("octo-cat", format!("repo-{REPOSITORY_ID}").as_str())
        );
        let [request] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            request.request_line(),
            format!("POST /github/app/installations/{INSTALLATION_ID}/access_tokens HTTP/1.1")
        );
        assert_eq!(request.header("user-agent"), Some(USER_AGENT));
        assert_eq!(
            request.json(),
            serde_json::json!({
                "repository_ids": [REPOSITORY_ID],
                "permissions": { "checks": "write", "pull_requests": "write" },
            })
        );
        let jwt = request
            .header("authorization")
            .and_then(|authorization| authorization.strip_prefix("Bearer "))
            .unwrap();
        assert_eq!(verify(jwt, &public).unwrap().iss, CLIENT_ID);

        let server = Server::start(vec![minted(&minted_repository(OTHER_REPOSITORY_ID))]).await;
        let error = app(&private_key, Some(&server))
            .mint_post(DateTime::TEST, installation(), repository())
            .await
            .unwrap_err();
        assert!(
            matches!(error, GitHubAppError::Repositories { .. }),
            "{error:?}"
        );
        server.received().await;
    }

    // Kills asking any other path or under any other JWT, and reading the page from anywhere but
    // the answer's `html_url`.
    #[tokio::test]
    async fn the_installation_page_is_its_html_url() {
        const PAGE: &str = "https://github.com/organizations/octo-cat/settings/installations/2048";
        let (private_key, public) = key_pair();
        let server = Server::start(vec![(
            200,
            format!(
                r#"{{"id": {INSTALLATION_ID}, "html_url": "{PAGE}", "account": {{"login": "octo-cat", "html_url": "https://github.com/octo-cat"}}}}"#
            ),
        )])
        .await;

        let page = app(&private_key, Some(&server))
            .installation_url(DateTime::TEST, installation())
            .await
            .unwrap();

        assert_eq!(page.as_str(), PAGE);
        let [request] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            request.request_line(),
            format!("GET /github/app/installations/{INSTALLATION_ID} HTTP/1.1")
        );
        let jwt = request
            .header("authorization")
            .and_then(|authorization| authorization.strip_prefix("Bearer "))
            .unwrap();
        assert_eq!(verify(jwt, &public).unwrap().iss, CLIENT_ID);
    }

    // Kills a read mint that asks for any permission but contents read, or for any other or
    // more repositories, sends anywhere else, or reads the expiry, the owner, or the name from
    // anywhere else.
    #[tokio::test]
    async fn the_read_mint_asks_for_one_repository_with_contents_read() {
        let (private_key, public) = key_pair();
        let server = Server::start(vec![minted(&minted_repository(REPOSITORY_ID))]).await;

        let token = app(&private_key, Some(&server))
            .mint_read(DateTime::TEST, installation(), repository())
            .await
            .unwrap();

        assert_eq!(token.token.as_ref(), TOKEN);
        assert_eq!(token.expires_at.timestamp(), 1_720_682_580);
        assert_eq!(u64::from(token.owner_id), OWNER_ID);
        assert_eq!(
            (token.full_name.owner(), token.full_name.name()),
            ("octo-cat", format!("repo-{REPOSITORY_ID}").as_str())
        );
        let [request] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            request.request_line(),
            format!("POST /github/app/installations/{INSTALLATION_ID}/access_tokens HTTP/1.1")
        );
        assert_eq!(
            request.json(),
            serde_json::json!({
                "repository_ids": [REPOSITORY_ID],
                "permissions": { "contents": "read" },
            })
        );
        let jwt = request
            .header("authorization")
            .and_then(|authorization| authorization.strip_prefix("Bearer "))
            .unwrap();
        assert_eq!(verify(jwt, &public).unwrap().iss, CLIENT_ID);

        let server = Server::start(vec![minted(&minted_repository(OTHER_REPOSITORY_ID))]).await;
        let error = app(&private_key, Some(&server))
            .mint_read(DateTime::TEST, installation(), repository())
            .await
            .unwrap_err();
        assert!(
            matches!(error, GitHubAppError::Repositories { .. }),
            "{error:?}"
        );
        server.received().await;
    }

    // Kills a query that asks any other path or repository, under any other token, for a hash
    // under any other alias or in its upper case, and reading a null object, an object that is no
    // commit, or a message from any other alias.
    #[tokio::test]
    async fn one_query_asks_for_every_commit_by_its_alias() {
        let (private_key, _public) = key_pair();
        let server = Server::start(vec![(
            200,
            r#"{"data": {"repository": {"c0": {"message": "First\n\nBody"}, "c1": null, "c2": {}, "c3": {"message": "Fourth"}}}}"#.to_owned(),
        )])
        .await;
        let hashes: Vec<GitHash> = [
            "0000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000003",
            "ABCDEF0000000000000000000000000000000004",
        ]
        .into_iter()
        .map(|hash| hash.parse().unwrap())
        .collect();

        let messages = app(&private_key, Some(&server))
            .commit_messages(
                &TOKEN.parse().unwrap(),
                &"octo-cat/hello.world".parse().unwrap(),
                &hashes,
            )
            .await
            .unwrap();

        let messages: Vec<(&str, Option<&str>)> = messages
            .iter()
            .map(|(hash, message)| (hash.as_ref(), message.as_deref()))
            .collect();
        assert_eq!(
            messages,
            [
                (
                    "0000000000000000000000000000000000000001",
                    Some("First\n\nBody")
                ),
                ("0000000000000000000000000000000000000002", None),
                ("0000000000000000000000000000000000000003", None),
                ("ABCDEF0000000000000000000000000000000004", Some("Fourth")),
            ]
        );
        let [request] = server.received().await.try_into().ok().unwrap();
        assert_eq!(request.request_line(), "POST /github/graphql HTTP/1.1");
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {TOKEN}").as_str())
        );
        let body = request.json();
        assert_eq!(
            body["variables"],
            serde_json::json!({ "owner": "octo-cat", "name": "hello.world" })
        );
        assert_eq!(
            body["query"],
            "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { \
             c0: object(oid: \"0000000000000000000000000000000000000001\") { ... on Commit { message } } \
             c1: object(oid: \"0000000000000000000000000000000000000002\") { ... on Commit { message } } \
             c2: object(oid: \"0000000000000000000000000000000000000003\") { ... on Commit { message } } \
             c3: object(oid: \"abcdef0000000000000000000000000000000004\") { ... on Commit { message } } } }"
        );
    }

    // Kills reading errors, alone or beside an answer, a missing repository, or a missing alias as
    // an answer, which would store a commit as not found, and telling a rate limit apart by
    // anything but its error type, a spent limit, a retry-after, or a secondary limit's message.
    #[tokio::test]
    async fn an_answer_with_errors_is_no_answer() {
        let (private_key, _public) = key_pair();
        let errors = |kind: &str| {
            format!(
                r#"{{"data": {{"repository": null}}, "errors": [{{"type": "{kind}", "message": "No"}}]}}"#
            )
        };
        for (headers, body, limited) in [
            (Vec::new(), errors("RATE_LIMITED"), Some(true)),
            (
                vec![
                    ("x-ratelimit-remaining", "0".to_owned()),
                    ("x-ratelimit-reset", "1720679000".to_owned()),
                ],
                errors("FORBIDDEN"),
                Some(true),
            ),
            (
                vec![("retry-after", "30".to_owned())],
                errors("FORBIDDEN"),
                Some(true),
            ),
            (
                vec![("x-ratelimit-remaining", "10".to_owned())],
                errors("NOT_FOUND"),
                Some(false),
            ),
            (
                Vec::new(),
                r#"{"data": {"repository": null}}"#.to_owned(),
                Some(false),
            ),
            (
                Vec::new(),
                r#"{"data": {"repository": {}}}"#.to_owned(),
                Some(false),
            ),
            (Vec::new(), r#"{"data": null}"#.to_owned(), Some(false)),
            (
                Vec::new(),
                r#"{"data": {"repository": {"c0": {"message": "Found"}}}, "errors": [{"type": "SERVICE_UNAVAILABLE"}]}"#
                    .to_owned(),
                Some(false),
            ),
            (
                Vec::new(),
                format!(r#"{{"data": null, "errors": [{{"message": "{SECONDARY}"}}]}}"#),
                Some(true),
            ),
        ] {
            let server = Server::start_with_headers(vec![(200, headers, body.clone())]).await;

            let error = app(&private_key, Some(&server))
                .commit_messages(
                    &TOKEN.parse().unwrap(),
                    &"octo-cat/repo".parse().unwrap(),
                    &["0000000000000000000000000000000000000001".parse().unwrap()],
                )
                .await
                .unwrap_err();

            match (limited, &error) {
                (Some(true), GitHubCommitsError::RateLimited(_))
                | (Some(false), GitHubCommitsError::Unanswered(_)) => {},
                _ => panic!("{body}: {error:?}"),
            }
            server.received().await;
        }
    }

    // Kills dropping the status of a refused query, which tells a stale token, a rate limit, and
    // an outage apart.
    #[tokio::test]
    async fn a_refused_query_keeps_its_status() {
        let (private_key, _public) = key_pair();
        for status in [401, 403, 429, 500, 502] {
            let server = Server::start_with_headers(vec![(
                status,
                vec![("x-ratelimit-remaining", "0".to_owned())],
                r#"{"message": "No"}"#.to_owned(),
            )])
            .await;

            let error = app(&private_key, Some(&server))
                .commit_messages(
                    &TOKEN.parse().unwrap(),
                    &"octo-cat/repo".parse().unwrap(),
                    &["0000000000000000000000000000000000000001".parse().unwrap()],
                )
                .await
                .unwrap_err();

            let GitHubCommitsError::Api(GitHubApiError::Status(answered, _)) = &error else {
                panic!("{status}: {error:?}");
            };
            assert_eq!(answered.as_u16(), status);
            server.received().await;
        }
    }

    // Kills an install page on any other host or under any other app, and dropping the state.
    #[test]
    fn the_install_url_carries_the_state() {
        let (private_key, _public) = key_pair();
        let state: Jwt = STATE.parse().unwrap();

        let url = app(&private_key, None).install_url(&state);

        assert_eq!(
            url.as_str(),
            format!(
                "https://github.com/apps/{SLUG}/installations/new?state={}",
                state.as_ref()
            )
        );
    }

    // Kills accepting a token for no repository, for another repository, or for more than one.
    #[tokio::test]
    async fn the_mint_refuses_a_token_for_any_other_repository() {
        let (private_key, _public) = key_pair();
        for (repositories, returned) in [
            (Vec::new(), Vec::new()),
            (vec![OTHER_REPOSITORY_ID], vec![OTHER_REPOSITORY_ID]),
            (
                vec![REPOSITORY_ID, OTHER_REPOSITORY_ID],
                vec![REPOSITORY_ID, OTHER_REPOSITORY_ID],
            ),
            (
                vec![OTHER_REPOSITORY_ID, REPOSITORY_ID],
                vec![OTHER_REPOSITORY_ID, REPOSITORY_ID],
            ),
        ] {
            let listed: Vec<String> = repositories.into_iter().map(minted_repository).collect();
            let server = Server::start(vec![minted(&listed.join(", "))]).await;

            let error = app(&private_key, Some(&server))
                .mint_post(DateTime::TEST, installation(), repository())
                .await
                .unwrap_err();

            let GitHubAppError::Repositories {
                requested,
                returned: actual,
            } = &error
            else {
                panic!("{error:?}");
            };
            assert_eq!(*requested, repository());
            let actual: Vec<u64> = actual.iter().copied().map(u64::from).collect();
            assert_eq!(actual, returned);
            let printed = format!("{error} {error:?}");
            assert!(!printed.contains(TOKEN), "{printed}");
            server.received().await;
        }
    }

    // Every request after the mint is built from the minted name, so this kills accepting one that
    // is not two path segments.
    #[tokio::test]
    async fn the_mint_refuses_a_repository_name_that_does_not_parse() {
        let (private_key, _public) = key_pair();
        let server =
            Server::start(vec![minted(&named_minted_repository(REPOSITORY_ID, ".."))]).await;

        let error = app(&private_key, Some(&server))
            .mint_post(DateTime::TEST, installation(), repository())
            .await
            .unwrap_err();

        assert!(
            matches!(error, GitHubAppError::RepositoryName(_)),
            "{error:?}"
        );
        let printed = format!("{error} {error:?}");
        assert!(!printed.contains(TOKEN), "{printed}");
        server.received().await;
    }

    // Kills an app whose requests wait on a GitHub that never answers past the app's timeout, and
    // a request that never answers read as anything but a timeout.
    #[tokio::test]
    async fn a_mint_gives_up_after_the_app_s_timeout() {
        const TIMEOUT: Duration = Duration::from_secs(5);
        /// Shorter than the app's default timeout.
        const GIVEN_UP: Duration = Duration::from_secs(9);
        let (private_key, _public) = key_pair();
        let server =
            Server::start_with_headers(vec![(200, vec![(HOLD, String::new())], String::new())])
                .await;
        let app = app(&private_key, Some(&server))
            .with_timeout(TIMEOUT)
            .unwrap();

        let (minted, ()) = tokio::join!(
            tokio::time::timeout(
                GIVEN_UP,
                app.mint_post(DateTime::TEST, installation(), repository()),
            ),
            async {
                server.until_held().await;
                run_out(TIMEOUT).await;
            }
        );
        let minted = minted.expect("The mint waited on GitHub past the app's timeout");

        let Err(GitHubAppError::Mint(GitHubApiError::Request(error))) = minted else {
            panic!("{minted:?}");
        };
        assert!(error.is_timeout(), "{error}");
    }

    // Kills folding a 404 or either known 422 into any other refusal, which would keep a dead link
    // connected or disconnect a live one, reading a 422 by its status alone or the message of
    // any other status, missing a secondary rate limit by its message, and following a redirect.
    #[tokio::test]
    async fn the_mint_tells_each_refusal_apart() {
        let (private_key, _public) = key_pair();
        let message = |message: &str| format!(r#"{{"message": "{message}", "status": "422"}}"#);
        for (status, body, expected) in [
            (404, message("Not Found"), "NotFound"),
            (
                422,
                message(REPOSITORY_INACCESSIBLE),
                "RepositoryInaccessible",
            ),
            (
                422,
                message(PERMISSIONS_NOT_GRANTED),
                "PermissionsNotGranted",
            ),
            (422, message("Validation Failed"), "422"),
            (422, "Unprocessable".to_owned(), "422"),
            (403, message(REPOSITORY_INACCESSIBLE), "403"),
            (403, message(PERMISSIONS_NOT_GRANTED), "403"),
            (403, message(SECONDARY), "SecondaryRateLimit"),
            (302, String::new(), "302"),
            (401, message("Bad credentials"), "401"),
            (500, message("Server Error"), "500"),
        ] {
            let server = Server::start(vec![(status, body)]).await;

            let error = app(&private_key, Some(&server))
                .mint_post(DateTime::TEST, installation(), repository())
                .await
                .unwrap_err();

            assert_eq!(refusal(error), expected, "{status}");
            assert_eq!(server.received().await.len(), 1, "{status}");
        }
    }

    // Kills asking any other path or under any other JWT, building the path with `Url::join`, and
    // reading the installation from anywhere but the answer's `id`.
    #[tokio::test]
    async fn the_lookup_asks_which_installation_holds_the_repository() {
        let (private_key, public) = key_pair();
        let server = Server::start(vec![(200, installation_body(OTHER_INSTALLATION_ID))]).await;

        let installation = app(&private_key, Some(&server))
            .repository_installation(DateTime::TEST, &"octo-cat/hello.world".parse().unwrap())
            .await
            .unwrap();

        assert_eq!(installation.map(u64::from), Some(OTHER_INSTALLATION_ID));
        let [request] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            request.request_line(),
            "GET /github/repos/octo-cat/hello.world/installation HTTP/1.1"
        );
        assert_eq!(request.header("user-agent"), Some(USER_AGENT));
        let jwt = request
            .header("authorization")
            .and_then(|authorization| authorization.strip_prefix("Bearer "))
            .unwrap();
        assert_eq!(verify(jwt, &public).unwrap().iss, CLIENT_ID);
    }

    // Only a 404 says no installation holds the repository, so this kills folding a moved
    // repository, a refusal, or an outage into none, which would disconnect a live link.
    #[tokio::test]
    async fn only_a_404_finds_no_installation() {
        let (private_key, _public) = key_pair();
        for (status, none) in [(404, true), (301, false), (403, false), (500, false)] {
            let server = Server::start_with_headers(vec![(
                status,
                vec![("location", ELSEWHERE.to_owned())],
                r#"{"message": "Refused"}"#.to_owned(),
            )])
            .await;

            let installation = app(&private_key, Some(&server))
                .repository_installation(DateTime::TEST, &"octo-cat/repo".parse().unwrap())
                .await;

            if none {
                assert!(
                    matches!(installation, Ok(None)),
                    "{status}: {installation:?}"
                );
            } else {
                assert!(
                    matches!(installation, Err(GitHubAppError::Installation(_))),
                    "{status}: {installation:?}"
                );
            }
            assert_eq!(server.received().await.len(), 1, "{status}");
        }
    }

    // The operator's ruling: one redirect, and only to the API's own origin. Kills following none,
    // following a second one, following one to any other host or to the API's host by another
    // scheme or port, and dropping the JWT from the redirected request.
    #[tokio::test]
    async fn the_lookup_follows_one_redirect_on_the_api_origin() {
        const MOVED: &str = "/github/repositories/4096/installation";
        let (private_key, public) = key_pair();
        let moved = |location: &str| (301, vec![("location", location.to_owned())], String::new());
        let server = Server::start_with_headers(vec![
            moved(MOVED),
            (200, Vec::new(), installation_body(OTHER_INSTALLATION_ID)),
        ])
        .await;

        let installation = app(&private_key, Some(&server))
            .repository_installation(DateTime::TEST, &"octo-cat/renamed".parse().unwrap())
            .await
            .unwrap();

        assert_eq!(installation.map(u64::from), Some(OTHER_INSTALLATION_ID));
        let received = server.received().await;
        let lines: Vec<&str> = received.iter().map(Received::request_line).collect();
        assert_eq!(
            lines,
            [
                "GET /github/repos/octo-cat/renamed/installation HTTP/1.1",
                "GET /github/repositories/4096/installation HTTP/1.1",
            ]
        );
        for request in &received {
            let jwt = request
                .header("authorization")
                .and_then(|authorization| authorization.strip_prefix("Bearer "))
                .unwrap();
            assert_eq!(verify(jwt, &public).unwrap().iss, CLIENT_ID);
        }

        for (responses, what) in [
            (vec![moved(ELSEWHERE)], "another host"),
            (
                vec![moved(
                    "https://127.0.0.1/github/repositories/4096/installation",
                )],
                "the API's host by another scheme",
            ),
            (
                vec![moved(
                    "http://127.0.0.1:1/github/repositories/4096/installation",
                )],
                "the API's host on another port",
            ),
            (vec![moved(MOVED), moved(MOVED)], "a second redirect"),
        ] {
            let scripted = responses.len();
            let server = Server::start_with_headers(responses).await;

            let error = app(&private_key, Some(&server))
                .repository_installation(DateTime::TEST, &"octo-cat/renamed".parse().unwrap())
                .await
                .unwrap_err();

            assert!(
                matches!(
                    &error,
                    GitHubAppError::Installation(GitHubApiError::Status(status, _))
                        if status.as_u16() == 301
                ),
                "{what}: {error:?}"
            );
            assert_eq!(server.received().await.len(), scripted, "{what}");
        }
    }

    // Kills dropping the rate-limit headers of a refused mint, which tell the pacer when to try
    // again, and keeping any other header or those of any other refusal.
    #[tokio::test]
    async fn a_rate_limited_mint_keeps_its_rate_limit_headers() {
        let (private_key, _public) = key_pair();
        for (status, kept) in [(403, true), (429, true), (500, false)] {
            let server = Server::start_with_headers(vec![(
                status,
                vec![
                    ("retry-after", "30".to_owned()),
                    ("x-ratelimit-remaining", "0".to_owned()),
                    ("x-ratelimit-reset", "1720679000".to_owned()),
                    ("x-github-request-id", "request-marker".to_owned()),
                ],
                r#"{"message": "Rate limited"}"#.to_owned(),
            )])
            .await;

            let error = app(&private_key, Some(&server))
                .mint_post(DateTime::TEST, installation(), repository())
                .await
                .unwrap_err();

            let GitHubAppError::Mint(GitHubApiError::Status(answered, headers)) = &error else {
                panic!("{status}: {error:?}");
            };
            assert_eq!(answered.as_u16(), status);
            let mut headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
                .collect();
            headers.sort_unstable();
            let expected: &[(&str, &str)] = if kept {
                &[
                    ("retry-after", "30"),
                    ("x-ratelimit-remaining", "0"),
                    ("x-ratelimit-reset", "1720679000"),
                ]
            } else {
                &[]
            };
            assert_eq!(headers, expected, "{status}");
            server.received().await;
        }
    }

    // `Secret` prints itself in a debug build, so this kills a derived `Debug` on any of the types.
    #[test]
    fn debug_hides_the_key_the_webhook_secret_and_the_token() {
        let (private_key, _public) = key_pair();
        let app = app(&private_key, None);
        let token = GitHubInstallationToken {
            token: TOKEN.parse().unwrap(),
            full_name: "octo-cat/repo".parse().unwrap(),
        };
        let read = GitHubReadToken {
            token: TOKEN.parse().unwrap(),
            owner_id: GitHubOwnerId::try_from(OWNER_ID).unwrap(),
            full_name: "octo-cat/repo".parse().unwrap(),
            expires_at: DateTime::TEST,
        };

        let printed = format!("{app:?} {token:?} {read:?}");

        let pem_body = private_key
            .as_ref()
            .lines()
            .nth(1)
            .unwrap()
            .get(..64)
            .unwrap();
        for marker in [pem_body, WEBHOOK_SECRET, TOKEN] {
            assert!(!printed.contains(marker), "{marker} in {printed}");
        }
        assert!(printed.contains(CLIENT_ID), "{printed}");
        assert!(printed.contains("octo-cat"), "{printed}");
    }

    fn installation_body(id: u64) -> String {
        format!(
            r#"{{"id": {id}, "account": {{"login": "octo-cat", "id": 1}}, "repository_selection": "selected", "permissions": {{"contents": "write", "metadata": "read"}}, "suspended_at": null}}"#
        )
    }

    /// The mint's refusal, named as the table names it.
    fn refusal(error: GitHubAppError) -> String {
        let GitHubAppError::Mint(error) = error else {
            panic!("{error:?}");
        };
        match error {
            GitHubApiError::NotFound => "NotFound".to_owned(),
            GitHubApiError::RepositoryInaccessible => "RepositoryInaccessible".to_owned(),
            GitHubApiError::PermissionsNotGranted => "PermissionsNotGranted".to_owned(),
            GitHubApiError::Status(status, _) => status.as_str().to_owned(),
            GitHubApiError::SecondaryRateLimit(_) => "SecondaryRateLimit".to_owned(),
            GitHubApiError::Request(_)
            | GitHubApiError::Json(_)
            | GitHubApiError::RepositoryName(_) => panic!("{error:?}"),
        }
    }

    // Kills a mint, a lookup, a GraphQL query, or an install page that stays on github.com or
    // misses the root's path on GitHub Enterprise Server, and GraphQL sent under the REST API.
    #[tokio::test]
    async fn the_app_on_github_enterprise_server_stays_on_its_root() {
        let (private_key, _public) = key_pair();
        let server = Server::start(vec![
            minted(&minted_repository(REPOSITORY_ID)),
            (200, installation_body(OTHER_INSTALLATION_ID)),
            (
                200,
                r#"{"data": {"repository": {"c0": {"message": "First"}}}}"#.to_owned(),
            ),
        ])
        .await;
        let app = enterprise_app(&private_key, &server);

        let install = app.install_url(&STATE.parse().unwrap());
        app.mint_post(DateTime::TEST, installation(), repository())
            .await
            .unwrap();
        app.repository_installation(DateTime::TEST, &"octo-cat/repo".parse().unwrap())
            .await
            .unwrap();
        app.commit_messages(
            &TOKEN.parse().unwrap(),
            &"octo-cat/repo".parse().unwrap(),
            &["0000000000000000000000000000000000000001".parse().unwrap()],
        )
        .await
        .unwrap();

        assert_eq!(
            install.as_str().split('?').next(),
            Some(format!("{}/github-apps/{SLUG}/installations/new", server.base()).as_str())
        );
        assert!(!app.host().is_github_com());
        let received = server.received().await;
        let lines: Vec<&str> = received.iter().map(Received::request_line).collect();
        assert_eq!(
            lines,
            [
                format!(
                    "POST /github/api/v3/app/installations/{INSTALLATION_ID}/access_tokens HTTP/1.1"
                )
                .as_str(),
                "GET /github/api/v3/repos/octo-cat/repo/installation HTTP/1.1",
                "POST /github/api/graphql HTTP/1.1",
            ]
        );
    }
}
