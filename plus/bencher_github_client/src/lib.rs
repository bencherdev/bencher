use std::{borrow::Cow, time::Duration};

use bencher_valid::{
    Email, Jwt, NonEmpty, PkceVerifier, ProviderAccountId, ProviderState, Secret, UserName,
};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, TokenResponse as _, TokenUrl,
    basic::{BasicClient, BasicTokenResponse},
};
use oauth2_reqwest::ReqwestClient;
use octocrab::{Octocrab, service::middleware::retry::RetryConfig};
use serde::Deserialize;
use url::Url;

mod actions;
mod api;
mod app;
mod graphql;
mod host;
#[cfg(any(test, feature = "test-base-url"))]
pub mod test_server;
mod webhook;

pub use actions::{
    GitHubActions, GitHubActionsClaims, GitHubActionsError, GitHubActionsSetupError,
    GitHubKeySetError, GitHubRepositoryRead,
};
#[cfg(any(test, feature = "test-base-url"))]
use api::join_path;
use api::{CONNECT_TIMEOUT, TIMEOUT};
pub use api::{GitHubApi, GitHubApiError, GitHubRepository};
pub use app::{GitHubApp, GitHubAppError, GitHubInstallationToken, GitHubReadToken};
pub use bencher_valid::GitHubInstallationPermission;
pub use graphql::GitHubCommitsError;
pub use host::{GitHubActionsIssuer, GitHubHost};
pub use webhook::{GitHubInstallationChange, GitHubWebhookError};

#[derive(Debug, Clone)]
pub struct GitHubClient {
    oauth2_client:
        BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>,
    api_url: Url,
    host: GitHubHost,
    /// How long each request waits for GitHub's answer.
    timeout: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum GitHubClientError {
    #[error("Failed to create a reqwest client: {0}")]
    Reqwest(reqwest::Error),
    #[error("Failed to exchange code for access token: {0}")]
    Exchange(
        oauth2::RequestTokenError<
            oauth2::HttpClientError<reqwest::Error>,
            oauth2::StandardErrorResponse<oauth2::basic::BasicErrorResponseType>,
        >,
    ),
    #[error("Failed to authenticate using access token: {0}")]
    Auth(octocrab::Error),
    #[error("Failed to get current authenticated user: {0}")]
    User(octocrab::Error),
    #[error("Failed to parse the current authenticated user login name: {0}")]
    BadLogin(bencher_valid::ValidError),
    #[error("Failed to get emails for the current authenticated user: {0}")]
    Emails(octocrab::Error),
    #[error("Failed to get a verified primary email for the current authenticated user")]
    NoPrimaryEmail,
    #[error("Failed to parse the verified primary email for the current authenticated user: {0}")]
    BadEmail(bencher_valid::ValidError),
    #[error("Failed to list the repositories of the current authenticated user: {0}")]
    Repositories(GitHubApiError),
}

impl GitHubClient {
    pub fn new(client_id: NonEmpty, client_secret: Secret) -> Self {
        Self::new_with_host(client_id, client_secret, &GitHubHost::default())
    }

    /// Signs in and reads on `host` in place of github.com.
    pub fn new_with_host(client_id: NonEmpty, client_secret: Secret, host: &GitHubHost) -> Self {
        let client_id = ClientId::new(client_id.into());
        let client_secret = ClientSecret::new(client_secret.into());

        let oauth2_client = BasicClient::new(client_id)
            .set_client_secret(client_secret)
            .set_auth_uri(AuthUrl::from_url(host.authorize()))
            .set_token_uri(TokenUrl::from_url(host.access_token()));

        Self {
            oauth2_client,
            api_url: host.api(),
            host: host.clone(),
            timeout: TIMEOUT,
        }
    }

    /// Sends every code exchange and every API read to `base` instead of GitHub.
    #[cfg(any(test, feature = "test-base-url"))]
    #[must_use]
    pub fn with_base_url(self, base: Url) -> Self {
        let token_url = TokenUrl::from_url(join_path(&base, &["login", "oauth", "access_token"]));
        Self {
            oauth2_client: self.oauth2_client.set_token_uri(token_url),
            api_url: base,
            ..self
        }
    }

    /// Each request waits `timeout` for GitHub's answer.
    #[must_use]
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    /// The GitHub instance that users sign in on.
    pub fn host(&self) -> &GitHubHost {
        &self.host
    }

    /// The authorize URL, with GitHub told to send the user back to `redirect_url`.
    pub fn auth_url_with_redirect(&self, state: Jwt, redirect_url: Url) -> Url {
        let state_fn = || CsrfToken::new(state.into());
        let (auth_url, _csrf_token) = self
            .oauth2_client
            .authorize_url(state_fn)
            .set_redirect_uri(Cow::Owned(RedirectUrl::from_url(redirect_url)))
            .url();
        auth_url
    }

    /// The authorize URL that starts a sign-in, with GitHub told to send the user back to
    /// `redirect_url`, and the `S256` challenge of `verifier`.
    pub fn sign_in_url(
        &self,
        state: &ProviderState,
        verifier: &PkceVerifier,
        redirect_url: Url,
    ) -> Url {
        let state_fn = || CsrfToken::new(state.as_ref().to_owned());
        let (auth_url, _csrf_token) = self
            .oauth2_client
            .authorize_url(state_fn)
            .set_redirect_uri(Cow::Owned(RedirectUrl::from_url(redirect_url)))
            .set_pkce_challenge(PkceCodeChallenge::from_code_verifier_sha256(
                &pkce_verifier(verifier),
            ))
            .url();
        auth_url
    }

    /// The user a sign-in's `code` names, from an exchange that proves `verifier` and repeats the
    /// `redirect_url` the authorize URL named.
    pub async fn sign_in_user(
        &self,
        code: Secret,
        verifier: &PkceVerifier,
        redirect_url: Url,
    ) -> Result<GitHubSignIn, GitHubClientError> {
        let token = self
            .exchange(code, Some(redirect_url), Some(verifier))
            .await?;

        let oauth = octocrab::auth::OAuth {
            access_token: token.access_token().secret().clone().into(),
            token_type: token.token_type().as_ref().to_owned(),
            scope: token
                .scopes()
                .map_or_default(|s| s.iter().map(AsRef::as_ref).map(ToOwned::to_owned).collect()),
            expires_in: None,
            refresh_token: None,
            refresh_token_expires_in: None,
        };
        // No retries: a read that times out ends the sign-in, which the reader can start again.
        let github_client = Octocrab::builder()
            .add_retry_config(RetryConfig::None)
            .set_connect_timeout(Some(CONNECT_TIMEOUT))
            .set_read_timeout(Some(self.timeout))
            .base_uri(self.api_url.as_str())
            .and_then(|builder| builder.oauth(oauth).build())
            .map_err(GitHubClientError::Auth)?;

        let GitHubUser { id, login, name } = github_client
            .get::<GitHubUser, _, &str>("/user", None)
            .await
            .map_err(GitHubClientError::User)?;

        let email = github_client
            .get::<Vec<GitHubUserEmail>, _, &str>("/user/emails", None)
            .await
            .map_err(GitHubClientError::Emails)?
            .into_iter()
            .find_map(|email| (email.primary && email.verified).then_some(email.email))
            .ok_or(GitHubClientError::NoPrimaryEmail)
            .and_then(|email| email.parse().map_err(GitHubClientError::BadEmail))?;

        Ok(GitHubSignIn {
            id: ProviderAccountId::from(id),
            login: login.parse().map_err(GitHubClientError::BadLogin)?,
            name: name.and_then(|name| name.parse().ok()),
            email,
        })
    }

    /// Every repository the user can push to, in every installation of the GitHub App the user
    /// can see that is not suspended. `redirect_url` is the one the authorize URL named. The
    /// user's token is dropped before this returns.
    pub async fn oauth_repositories(
        &self,
        code: Secret,
        redirect_url: Url,
    ) -> Result<Vec<GitHubRepository>, GitHubClientError> {
        let token = self.exchange(code, Some(redirect_url), None).await?;
        GitHubApi::new(self.api_url.clone(), self.timeout)
            .map_err(GitHubClientError::Reqwest)?
            .user_repositories(token.access_token())
            .await
            .map_err(GitHubClientError::Repositories)
    }

    async fn exchange(
        &self,
        code: Secret,
        redirect_url: Option<Url>,
        verifier: Option<&PkceVerifier>,
    ) -> Result<BasicTokenResponse, GitHubClientError> {
        let code = AuthorizationCode::new(code.into());
        let http_client = ReqwestClient::from(
            reqwest::ClientBuilder::new()
                // Following redirects opens the client up to SSRF vulnerabilities.
                .redirect(reqwest::redirect::Policy::none())
                .timeout(self.timeout)
                .build()
                .map_err(GitHubClientError::Reqwest)?,
        );
        let request = self.oauth2_client.exchange_code(code);
        // RFC 6749 requires the exchange to repeat the redirect that the authorize request named.
        let request = if let Some(redirect_url) = redirect_url {
            request.set_redirect_uri(Cow::Owned(RedirectUrl::from_url(redirect_url)))
        } else {
            request
        };
        let request = if let Some(verifier) = verifier {
            request.set_pkce_verifier(pkce_verifier(verifier))
        } else {
            request
        };
        request
            .request_async(&http_client)
            .await
            .map_err(GitHubClientError::Exchange)
    }
}

/// Who signed in with GitHub: the account's ID, its login, its name if it gives one Bencher can
/// keep, and its primary verified email.
#[derive(Debug, Clone)]
pub struct GitHubSignIn {
    pub id: ProviderAccountId,
    pub login: NonEmpty,
    pub name: Option<UserName>,
    pub email: Email,
}

fn pkce_verifier(verifier: &PkceVerifier) -> PkceCodeVerifier {
    PkceCodeVerifier::new(verifier.as_ref().to_owned())
}

#[derive(Debug, Deserialize)]
struct GitHubUser {
    id: u64,
    login: String,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubUserEmail {
    email: String,
    primary: bool,
    verified: bool,
    #[expect(dead_code, reason = "deserialized from GitHub API response")]
    visibility: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use aws_lc_rs::digest::{SHA256, digest};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use bencher_valid::{GitHubInstallationId, GitHubRepositoryId, PkceVerifier};
    use url::Url;

    use super::{
        GitHubClient, GitHubClientError, GitHubHost, GitHubInstallationPermission, GitHubRepository,
    };
    use crate::test_server::{HOLD, Server};

    const REDIRECT_URL: &str = "https://console.example/github/return";
    const SIGN_IN_URL: &str = "https://console.example/auth/github";
    const CODE: &str = "code-marker";
    const USER_TOKEN: &str = "user-token-marker";
    const STATE: &str = "c3RhdGUtc3RhdGUtc3RhdGUtc3RhdGUtc3RhdGUtc3Q";
    const VERIFIER: &str = "dmVyaWZpZXItdmVyaWZpZXItdmVyaWZpZXItdmVyaWY";

    fn client() -> GitHubClient {
        GitHubClient::new(
            "Iv1.0123456789abcdef".parse().unwrap(),
            "client-secret".parse().unwrap(),
        )
    }

    /// A client on a GitHub Enterprise Server whose root is the fake GitHub's base.
    fn enterprise_client(server: &Server) -> GitHubClient {
        GitHubClient::new_with_host(
            "Iv1.0123456789abcdef".parse().unwrap(),
            "client-secret".parse().unwrap(),
            &GitHubHost::new(server.base()),
        )
    }

    fn exchanged() -> (u16, String) {
        (
            200,
            format!(r#"{{"access_token": "{USER_TOKEN}", "token_type": "bearer", "scope": ""}}"#),
        )
    }

    fn user() -> (u16, String) {
        let profile = "https://github.example/octo-cat";
        (
            200,
            format!(
                r#"{{"login": "octo-cat", "id": 1, "name": "Octo Cat", "node_id": "U_1", "avatar_url": "{profile}", "gravatar_id": "", "url": "{profile}", "html_url": "{profile}", "followers_url": "{profile}", "following_url": "{profile}", "gists_url": "{profile}", "starred_url": "{profile}", "subscriptions_url": "{profile}", "organizations_url": "{profile}", "repos_url": "{profile}", "events_url": "{profile}", "received_events_url": "{profile}", "type": "User", "site_admin": false}}"#
            ),
        )
    }

    fn query(url: &Url, key: &str) -> Option<String> {
        url.query_pairs()
            .find_map(|(k, v)| (k == key).then(|| v.into_owned()))
    }

    fn signed_in_user(login: &str) -> (u16, String) {
        let profile = format!("https://github.example/{login}");
        (
            200,
            format!(
                r#"{{"login": "{login}", "id": 1, "node_id": "U_1", "avatar_url": "{profile}", "gravatar_id": "", "url": "{profile}", "html_url": "{profile}", "followers_url": "{profile}", "following_url": "{profile}", "gists_url": "{profile}", "starred_url": "{profile}", "subscriptions_url": "{profile}", "organizations_url": "{profile}", "repos_url": "{profile}", "events_url": "{profile}", "received_events_url": "{profile}", "type": "User", "site_admin": false}}"#
            ),
        )
    }

    fn primary_email(email: &str) -> (u16, String) {
        (
            200,
            format!(
                r#"[{{"email": "{email}", "primary": true, "verified": true, "visibility": null}}]"#
            ),
        )
    }

    // Kills a sign-in URL without the S256 challenge of its own verifier, its state, or its
    // redirect, one that asks for a scope, and a challenge on the repositories' URL, whose exchange
    // proves no verifier.
    #[test]
    fn only_the_sign_in_url_carries_the_challenge_of_its_verifier() {
        let client = client();
        let verifier: PkceVerifier = VERIFIER.parse().unwrap();

        let sign_in = client.sign_in_url(
            &STATE.parse().unwrap(),
            &verifier,
            SIGN_IN_URL.parse().unwrap(),
        );
        let repositories = client.auth_url_with_redirect(
            "aGVhZGVy.cGF5bG9hZA.c2lnbmF0dXJl".parse().unwrap(),
            REDIRECT_URL.parse().unwrap(),
        );

        assert_eq!(
            query(&sign_in, "code_challenge"),
            Some(URL_SAFE_NO_PAD.encode(digest(&SHA256, VERIFIER.as_bytes())))
        );
        assert_eq!(
            query(&sign_in, "code_challenge_method").as_deref(),
            Some("S256")
        );
        assert_eq!(query(&sign_in, "state").as_deref(), Some(STATE));
        assert_eq!(
            query(&sign_in, "redirect_uri").as_deref(),
            Some(SIGN_IN_URL)
        );
        assert_eq!(query(&sign_in, "scope"), None);
        assert_eq!(
            query(&repositories, "redirect_uri").as_deref(),
            Some(REDIRECT_URL)
        );
        assert_eq!(query(&repositories, "code_challenge"), None);
    }

    // Kills an exchange that proves no verifier, or another, or drops the redirect; and sending
    // sign-in's user or email read anywhere but the base, or under any token but the one the
    // exchange returned.
    #[tokio::test]
    async fn sign_in_proves_its_verifier_and_reads_the_user_from_the_base() {
        let server = Server::start(vec![
            exchanged(),
            user(),
            primary_email("octo-cat@example.com"),
        ])
        .await;
        let client = client().with_base_url(server.base());

        let signed_in = client
            .sign_in_user(
                CODE.parse().unwrap(),
                &VERIFIER.parse().unwrap(),
                SIGN_IN_URL.parse().unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            (
                signed_in.id.as_ref(),
                signed_in.login.as_ref(),
                signed_in.name.as_ref().map(AsRef::as_ref),
                signed_in.email.as_ref()
            ),
            ("1", "octo-cat", Some("Octo Cat"), "octo-cat@example.com")
        );
        let [exchange, user, emails] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            exchange.request_line(),
            "POST /github/login/oauth/access_token HTTP/1.1"
        );
        let form = exchange.form();
        assert_eq!(form.get("code").map(String::as_str), Some(CODE));
        assert_eq!(
            form.get("code_verifier").map(String::as_str),
            Some(VERIFIER)
        );
        assert_eq!(
            form.get("redirect_uri").map(String::as_str),
            Some(SIGN_IN_URL)
        );
        assert_eq!(user.request_line(), "GET /github/user HTTP/1.1");
        assert_eq!(emails.request_line(), "GET /github/user/emails HTTP/1.1");
        for request in [&user, &emails] {
            assert_eq!(
                request.header("authorization"),
                Some(format!("bearer {USER_TOKEN}").as_str())
            );
        }
    }

    // Kills a sign-in that refuses a login an account provider issues, such as the
    // `handle_shortcode` login of a GitHub Enterprise Managed User, which holds an underscore.
    #[tokio::test]
    async fn sign_in_takes_a_login_with_an_underscore() {
        let server = Server::start(vec![
            exchanged(),
            signed_in_user("muriel_bagge"),
            primary_email("muriel_bagge@example.com"),
        ])
        .await;
        let client = client().with_base_url(server.base());

        let signed_in = client
            .sign_in_user(
                CODE.parse().unwrap(),
                &VERIFIER.parse().unwrap(),
                SIGN_IN_URL.parse().unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            (
                signed_in.login.as_ref(),
                signed_in.name.as_ref().map(AsRef::as_ref),
                signed_in.email.as_ref()
            ),
            ("muriel_bagge", None, "muriel_bagge@example.com")
        );
    }

    // Kills a sign-in whose user or email read waits on a GitHub that never answers, or tries it
    // again: each gives up after one read's timeout, well before a second read's could end. The
    // clock starts as the read arrives, so no setup or answered request spends it.
    #[tokio::test]
    async fn sign_in_gives_up_on_reads_that_never_answer() {
        const READ_TIMEOUT: Duration = Duration::from_millis(750);
        /// Shorter than the client's default timeout.
        const GIVEN_UP: Duration = Duration::from_secs(8);
        let held = || (200, vec![(HOLD, String::new())], String::new());
        let answered = |(status, body): (u16, String)| (status, Vec::new(), body);
        let user_held = Server::start_with_headers(vec![answered(exchanged()), held()]).await;
        let emails_held =
            Server::start_with_headers(vec![answered(exchanged()), answered(user()), held()]).await;
        let given_up = async |server: &Server| {
            let client = client()
                .with_base_url(server.base())
                .with_timeout(READ_TIMEOUT);
            let verifier = VERIFIER.parse().unwrap();
            let sign_in = client.sign_in_user(
                CODE.parse().unwrap(),
                &verifier,
                SIGN_IN_URL.parse().unwrap(),
            );
            let arrival = async {
                server.until_held().await;
                Instant::now()
            };
            let (read, arrived) =
                tokio::time::timeout(GIVEN_UP, async { tokio::join!(sign_in, arrival) })
                    .await
                    .expect("A read waited on GitHub past its timeout");
            let waited = arrived.elapsed();
            assert!(waited < READ_TIMEOUT * 7 / 4, "{waited:?}");
            read
        };

        let (user_read, emails_read) = tokio::join!(given_up(&user_held), given_up(&emails_held));
        assert!(matches!(user_read, Err(GitHubClientError::User(_))));
        assert!(matches!(emails_read, Err(GitHubClientError::Emails(_))));
    }

    // Kills dropping the redirect from the exchange, moving the exchange or the listing anywhere
    // but the base, and listing under any token but the one the exchange returned.
    #[tokio::test]
    async fn the_repositories_exchange_repeats_the_redirect() {
        let server = Server::start(vec![
            exchanged(),
            (
                200,
                r#"{"total_count": 1, "installations": [{"id": 11, "html_url": "https://github.com/settings/installations/11", "suspended_at": null, "permissions": {"checks": "write", "contents": "read", "pull_requests": "write"}}]}"#
                    .to_owned(),
            ),
            (
                200,
                r#"{"total_count": 1, "repositories": [{"id": 1, "name": "repo", "owner": {"login": "octo-cat", "id": 1}, "permissions": {"push": true}}]}"#
                    .to_owned(),
            ),
        ])
        .await;
        let client = client().with_base_url(server.base());

        let repositories = client
            .oauth_repositories(CODE.parse().unwrap(), REDIRECT_URL.parse().unwrap())
            .await
            .unwrap();

        assert_eq!(
            repositories,
            [GitHubRepository {
                installation: GitHubInstallationId::try_from(11).unwrap(),
                installation_url: "https://github.com/settings/installations/11"
                    .parse()
                    .unwrap(),
                permission: GitHubInstallationPermission::Granted,
                id: GitHubRepositoryId::try_from(1).unwrap(),
                full_name: "octo-cat/repo".parse().unwrap(),
            }]
        );
        let [exchange, installations, listed] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            exchange.request_line(),
            "POST /github/login/oauth/access_token HTTP/1.1"
        );
        let form = exchange.form();
        assert_eq!(form.get("code").map(String::as_str), Some(CODE));
        assert_eq!(
            form.get("redirect_uri").map(String::as_str),
            Some(REDIRECT_URL)
        );
        assert_eq!(form.get("code_verifier"), None);
        for request in [&installations, &listed] {
            assert_eq!(
                request.header("authorization"),
                Some(format!("Bearer {USER_TOKEN}").as_str())
            );
        }
    }

    // Kills an authorize page, a code exchange, or a user read that stays on github.com, or that
    // misses the root's own path, on GitHub Enterprise Server.
    #[tokio::test]
    async fn sign_in_on_github_enterprise_server_stays_on_its_root() {
        let server = Server::start(vec![
            exchanged(),
            user(),
            primary_email("octo-cat@example.com"),
        ])
        .await;
        let client = enterprise_client(&server);
        let verifier: PkceVerifier = VERIFIER.parse().unwrap();

        let authorize = client.sign_in_url(
            &STATE.parse().unwrap(),
            &verifier,
            SIGN_IN_URL.parse().unwrap(),
        );
        let signed_in = client
            .sign_in_user(
                CODE.parse().unwrap(),
                &verifier,
                SIGN_IN_URL.parse().unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            authorize.as_str().split('?').next(),
            Some(format!("{}/login/oauth/authorize", server.base()).as_str())
        );
        assert_eq!(signed_in.login.as_ref(), "octo-cat");
        let [exchange, user, emails] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            exchange.request_line(),
            "POST /github/login/oauth/access_token HTTP/1.1"
        );
        assert_eq!(user.request_line(), "GET /github/api/v3/user HTTP/1.1");
        assert_eq!(
            emails.request_line(),
            "GET /github/api/v3/user/emails HTTP/1.1"
        );
    }

    // Kills a repository listing that reads anywhere but the GitHub Enterprise Server's REST API.
    #[tokio::test]
    async fn the_repositories_of_github_enterprise_server_come_from_its_api() {
        let server = Server::start(vec![
            exchanged(),
            (200, r#"{"total_count": 0, "installations": []}"#.to_owned()),
        ])
        .await;
        let client = enterprise_client(&server);

        let repositories = client
            .oauth_repositories(CODE.parse().unwrap(), REDIRECT_URL.parse().unwrap())
            .await
            .unwrap();

        assert_eq!(repositories, []);
        let [exchange, installations] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            exchange.request_line(),
            "POST /github/login/oauth/access_token HTTP/1.1"
        );
        assert_eq!(
            installations.request_line(),
            "GET /github/api/v3/user/installations?per_page=100&page=1 HTTP/1.1"
        );
    }
}
