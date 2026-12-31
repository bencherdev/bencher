//! What a command that signs in does with the server's answers: find its Console, and keep the
//! sign-in.

use bencher_client::BencherClient;
use bencher_json::{
    BENCHER_API_URL, BENCHER_URL, JsonApiVersion, JsonConsole, JsonUser, OAuthRefreshToken,
    PROD_BENCHER_API_URL, PROD_BENCHER_URL, UserResourceId,
};
use tokio::time::{Duration, Instant, timeout_at};
use url::Url;

use super::{
    AuthError, KEYCHAIN_WAIT, OAuth, OAuthError, SignIn, Store, file_warning, now,
    oauth::{Tokens, host_key},
    store::Found,
};
use crate::cli_eprintln;

/// The Console page that shows the code to paste.
const CODE_PAGE: &str = "/auth/cli";
/// How long the end of a grant can take in a run whose own end has come.
const REVOKE_WAIT: Duration = Duration::from_secs(2);

/// How long the OS keychain can take in a run with no end, whose user may have to unlock it.
pub const UNLOCK_WAIT: Duration = Duration::from_mins(1);
/// The least that the OS keychain gets in a run whose own end has come.
const LEAST_KEYCHAIN_WAIT: Duration = Duration::from_secs(1);

/// A sign-in that is stored, and who it acts as.
pub struct Kept {
    pub user: JsonUser,
    pub sign_in: SignIn,
    /// The sign-ins that this one replaced, which have ended at the server.
    pub previous: Vec<SignIn>,
}

impl Kept {
    /// Find who the new tokens sign in as, and store them in place of the host's sign-in. It fails
    /// if that is not done by `end`.
    pub async fn keep(
        client: &BencherClient,
        oauth: &OAuth,
        tokens: Tokens,
        end: Option<Instant>,
    ) -> Result<Self, AuthError> {
        let warn = |warning| cli_eprintln!("{warning}");
        Self::keep_in(Store::new(KEYCHAIN_WAIT), client, oauth, tokens, end, warn).await
    }

    async fn keep_in<W>(
        store: Store,
        client: &BencherClient,
        oauth: &OAuth,
        tokens: Tokens,
        end: Option<Instant>,
        warn: W,
    ) -> Result<Self, AuthError>
    where
        W: FnMut(String),
    {
        // A sign-in that fails from here would leave its grant live under Connected Apps.
        let new = tokens.refresh_token().cloned();
        let host = oauth.host_key();
        let kept = before(end, Self::store(store, client, host, tokens, end, warn))
            .await
            .unwrap_or_else(|| Err(oauth.no_answer().into()));
        let _ignored = match &kept {
            // The sign-in this one replaces would otherwise stay live under Connected Apps.
            Ok(Self { previous, .. }) => end_each(oauth, tokens_of(previous), end).await,
            Err(_) => end_each(oauth, &new, end).await,
        };
        kept
    }

    async fn store<W>(
        mut store: Store,
        client: &BencherClient,
        host: &str,
        tokens: Tokens,
        end: Option<Instant>,
        mut warn: W,
    ) -> Result<Self, AuthError>
    where
        W: FnMut(String),
    {
        let user = tokens.user()?;
        let sign_in = tokens.into_sign_in(user, now())?;
        let user = user_of(client, &sign_in).await?;
        let _lock = store.lock().await?;
        store.set_wait(keychain_wait(end));
        let Found {
            sign_ins: previous,
            broken,
            unanswered,
        } = store.get_to_replace(host)?;
        for err in broken {
            warn(format!("Warning: {err}. The CLI replaced it."));
        }
        let untaken = store.set(host, &sign_in)?;
        if let Some(err) = unanswered.or(untaken) {
            warn(file_warning(&err));
        }
        Ok(Self {
            user,
            sign_in,
            previous,
        })
    }
}

/// End each grant at the server, also after one that does not end. Its error is the first one.
pub async fn end_each<'t, T>(
    oauth: &OAuth,
    refresh_tokens: T,
    end: Option<Instant>,
) -> Result<(), OAuthError>
where
    T: IntoIterator<Item = &'t OAuthRefreshToken>,
{
    let mut ended = Ok(());
    for refresh_token in refresh_tokens {
        let end = end.map(|end| end.max(Instant::now() + REVOKE_WAIT));
        let revoked = before(end, oauth.revoke(refresh_token)).await;
        ended = ended.and(revoked.unwrap_or_else(|| Err(oauth.no_answer())));
    }
    ended
}

pub fn tokens_of(sign_ins: &[SignIn]) -> impl Iterator<Item = &OAuthRefreshToken> {
    sign_ins.iter().map(|sign_in| &sign_in.refresh_token)
}

/// How long the OS keychain gets to take a sign-in. The file takes it after that, since the code is
/// used by then, and without its sign-in the person would have to approve again.
fn keychain_wait(end: Option<Instant>) -> Duration {
    end.map_or(UNLOCK_WAIT, |end| {
        end.saturating_duration_since(Instant::now())
            .clamp(LEAST_KEYCHAIN_WAIT, KEYCHAIN_WAIT)
    })
}

/// What `future` gives, or none if `end` comes first.
pub async fn before<F>(end: Option<Instant>, future: F) -> Option<F::Output>
where
    F: Future,
{
    match end {
        Some(end) => timeout_at(end, future).await.ok(),
        None => Some(future.await),
    }
}

/// The user a new sign-in acts as, read with its access token.
async fn user_of(client: &BencherClient, sign_in: &SignIn) -> Result<JsonUser, AuthError> {
    let client = client
        .clone()
        .into_builder()
        .access_token(sign_in.access_token.clone())
        .log(false)
        .build();
    let user = UserResourceId::Uuid(sign_in.user);
    client
        .send_with(|client| {
            let user = user.clone();
            async move { client.user_get().user(user).send().await }
        })
        .await
        .map_err(|err| AuthError::User {
            host: host_key(&client.host),
            err,
        })
}

/// The host's Bencher Console, whose origin every consent page is on. Bencher Cloud's signs in to
/// Bencher Cloud alone.
pub async fn console(client: &BencherClient) -> Result<Url, AuthError> {
    let console = named_console(client).await?;
    if misnames_cloud(&client.host, &console) {
        return Err(AuthError::CloudConsole {
            host: host_key(&client.host),
        });
    }
    Ok(console)
}

/// Whether `host` is not Bencher Cloud's API, and yet its Console is on the domain of Bencher
/// Cloud's, on any scheme and port.
fn misnames_cloud(host: &Url, console: &Url) -> bool {
    // A domain that ends in a dot is the same one.
    let domain = console.domain().map(|domain| domain.trim_end_matches('.'));
    domain == PROD_BENCHER_URL.domain() && host.origin() != PROD_BENCHER_API_URL.origin()
}

/// The Bencher Console that the host names, which can be another server's.
pub async fn named_console(client: &BencherClient) -> Result<Url, AuthError> {
    if client.host == *BENCHER_API_URL {
        return Ok(BENCHER_URL.clone());
    }
    let mut client = client.clone();
    client.log = false;
    let json_console: JsonConsole = client
        .send_with(|client| async move { client.server_config_console_get().send().await })
        .await
        .map_err(|err| AuthError::Console {
            host: host_key(&client.host),
            err,
        })?;
    json_console
        .url
        .try_into()
        .map_err(|err| AuthError::ConsoleUrl {
            host: host_key(&client.host),
            err,
        })
}

/// The version of Bencher that the host runs.
pub async fn server_version(client: &BencherClient) -> Result<String, AuthError> {
    let mut client = client.clone();
    client.log = false;
    let version: JsonApiVersion = client
        .send_with(|client| async move { client.server_version_get().send().await })
        .await
        .map_err(|err| AuthError::Version {
            host: host_key(&client.host),
            err,
        })?;
    Ok(version.version)
}

/// The Console's page that shows the code to paste, for a browser that cannot reach the CLI.
pub fn code_page(console: &Url) -> String {
    format!("{}{CODE_PAGE}", console.as_str().trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        DEV_BENCHER_API_URL_STR, DEVEL_BENCHER_URL_STR, LOCALHOST_BENCHER_API_URL_STR,
        LOCALHOST_BENCHER_URL_STR, PROD_BENCHER_API_URL_STR, PROD_BENCHER_URL_STR,
    };
    use tokio::time::{Duration, Instant};
    use url::Url;

    use super::{Kept, end_each, keychain_wait, misnames_cloud, tokens_of};
    use crate::auth::{
        OAuth,
        testing::{Machine, Server, refresh_token},
    };

    // Kills an end that stops at a server error, and an error that nobody hears.
    #[tokio::test]
    async fn each_old_sign_in_ends() {
        let server = Server::start(1).await;
        let oauth = OAuth::new(server.client()).unwrap();
        let old = [server.sign_in(1), server.sign_in(2)];
        let ended = end_each(&oauth, tokens_of(&old), None).await;
        assert!(ended.is_err(), "the server failed once");
        assert_eq!(server.live(), [1]);
        assert_eq!(server.asked(), 2);
    }

    // The keychain has one old sign-in and the file another. Kills a login that leaves one of them live
    // at the server, one that is lost with a keychain that refuses, one that gives the keychain no time,
    // and one that says nothing of what the keychain can still have, or says more.
    #[tokio::test]
    async fn a_login_ends_each_old_sign_in() {
        for refuses in [false, true] {
            let server = Server::start(0).await;
            let oauth = OAuth::new(server.client()).unwrap();
            let machine = Machine::with_two_sign_ins(&server, oauth.host_key());
            machine.refuse(refuses);
            // A login with no end gives the keychain a minute, whatever it had before
            let mut store = machine.store();
            store.set_wait(Duration::ZERO);
            let mut warnings = Vec::new();
            let warn = |warning| warnings.push(warning);
            let kept = Kept::keep_in(store, server.client(), &oauth, server.tokens(3), None, warn);
            let kept = kept.await.unwrap();
            assert_eq!(kept.previous.len(), 2);
            assert_eq!(server.live(), [3]);
            let stored = machine.store().get(oauth.host_key()).unwrap().unwrap();
            assert_eq!(stored.refresh_token.as_ref(), refresh_token(3));
            let warning = "Warning: Failed to remove the old sign-in from the keychain: Couldn't access platform storage: refused. The CLI keeps the sign-in in a file. The keychain can still have an older one.";
            let expected = refuses.then(|| warning.to_owned());
            assert_eq!(warnings, Vec::from_iter(expected));
        }
    }

    #[test]
    fn only_bencher_cloud_has_its_console() {
        let misnames = |host: &str, console: &str| {
            let url = |url: &str| url.parse::<Url>().expect("Invalid URL");
            misnames_cloud(&url(host), &url(console))
        };
        for (host, console) in [
            (PROD_BENCHER_API_URL_STR, PROD_BENCHER_URL_STR),
            (DEV_BENCHER_API_URL_STR, DEVEL_BENCHER_URL_STR),
            (LOCALHOST_BENCHER_API_URL_STR, LOCALHOST_BENCHER_URL_STR),
            ("http://127.0.0.1:6611", "http://127.0.0.1:3001"),
            ("http://[::1]:6610", "http://[::1]:3000"),
            ("https://api.example.com", "https://bencher.example.com"),
            ("https://example.com/api", "https://bencher.dev.example.com"),
        ] {
            assert!(!misnames(host, console), "{host} {console}");
        }
        for (host, console) in [
            ("https://api.example.com", PROD_BENCHER_URL_STR),
            ("https://api.example.com", "http://bencher.dev"),
            ("https://api.example.com", "https://bencher.dev."),
            (
                "https://api.example.com",
                "https://bencher.dev:8443/console",
            ),
            (LOCALHOST_BENCHER_API_URL_STR, PROD_BENCHER_URL_STR),
            // Without TLS, any server can answer for the name.
            ("http://api.bencher.dev", PROD_BENCHER_URL_STR),
        ] {
            assert!(misnames(host, console), "{host} {console}");
        }
    }

    // Kills a run with an end that a keychain holds past it, and a person who has too little time to
    // unlock theirs.
    #[tokio::test(start_paused = true)]
    async fn a_keychain_gets_what_the_run_has_left() {
        assert_eq!(keychain_wait(None), Duration::from_mins(1));
        for (left, wait) in [(60, 5), (5, 5), (3, 3), (0, 1)] {
            let end = Instant::now() + Duration::from_secs(left);
            assert_eq!(keychain_wait(Some(end)), Duration::from_secs(wait));
        }
    }
}
