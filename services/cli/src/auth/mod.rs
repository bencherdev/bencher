//! The CLI's sign-in: the OAuth tokens it keeps for each API host, where it keeps them, and how
//! it renews them.

use std::{
    path::PathBuf,
    process::ExitStatus,
    time::{SystemTime, UNIX_EPOCH},
};

use bencher_json::{
    OAuthAccessToken, OAuthRefreshToken, PROD_BENCHER_API_URL_STR, PROD_BENCHER_URL_STR,
    ProjectResourceId, UserUuid,
};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::{bencher::sub::CI_ACCESS_VERSION, cli_eprintln};

pub mod answer;
pub mod browser;
pub mod github_actions;
pub mod loopback;
pub mod oauth;
pub mod session;
pub mod store;
#[cfg(test)]
pub mod testing;

pub use github_actions::{CiExchange, CiExchangeError};
pub use oauth::{OAuth, OAuthError, Pkce};
pub use session::Kept;
pub use store::{ConfigDir, KEYCHAIN_WAIT, Store, StoreError};

/// The Bencher CLI's OAuth client ID, built into every Bencher Plus server.
pub const CLIENT_ID: &str = "bencher_cli";
/// The scope of an admin sign-in.
pub const ADMIN_SCOPE: &str = "admin";
/// An access token this close to its end is refreshed before it is sent.
const EXPIRY_MARGIN: i64 = 60;

/// One host's sign-in, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignIn {
    pub access_token: OAuthAccessToken,
    pub refresh_token: OAuthRefreshToken,
    /// When the access token ends, in seconds since the Unix epoch by this machine's clock.
    pub expires_at: i64,
    pub scope: String,
    pub user: UserUuid,
}

impl SignIn {
    pub fn is_admin(&self) -> bool {
        self.scope.split(' ').any(|scope| scope == ADMIN_SCOPE)
    }

    fn is_past(&self, now: i64) -> bool {
        now.saturating_add(EXPIRY_MARGIN) >= self.expires_at
    }
}

#[derive(thiserror::Error, Debug)]
pub enum AuthError {
    #[error(
        "The sign-in to {host} has ended. Run `bencher auth login` to sign in again, or use an API key with `--key` or `BENCHER_API_KEY`."
    )]
    Ended { host: String },
    #[error(
        "Somebody else signed in to {host} on this machine while this command ran, so it stopped. Run it again to go on as that person. To go on as yourself, run `bencher auth login` first, or use an API key with `--key` or `BENCHER_API_KEY`."
    )]
    OtherUser { host: String },
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("{0}")]
    OAuth(#[from] OAuthError),
    #[error("{0}")]
    Loopback(#[from] loopback::LoopbackError),
    #[error("Failed to read the code: {0}")]
    Stdin(std::io::Error),
    #[error("That is not a code the sign-in page shows. Run `bencher auth login` again.")]
    BadCode,
    #[error("Failed to find the Bencher Console of {host}: {err}")]
    Console {
        host: String,
        err: bencher_client::ClientError,
    },
    #[error("Failed to read the version of the server at {host}: {err}")]
    Version {
        host: String,
        err: bencher_client::ClientError,
    },
    #[error("The Bencher Console of {host} has an invalid URL: {err}")]
    ConsoleUrl {
        host: String,
        err: bencher_json::ValidError,
    },
    #[error(
        "The server at {host} names {PROD_BENCHER_URL_STR} as its Bencher Console, which is only for Bencher Cloud at {PROD_BENCHER_API_URL_STR}, so the CLI did not sign in. Check `--host` or `BENCHER_HOST`. If the server is yours, set `console.url` in its config to its own Bencher Console."
    )]
    CloudConsole { host: String },
    #[error("Failed to find who signed in to {host}: {err}")]
    User {
        host: String,
        err: bencher_client::ClientError,
    },
    #[error(
        "`bencher auth docker` needs a Bencher API server of v{CI_ACCESS_VERSION} or later with Bencher Plus, and this server is v{0}. Upgrade the server, or run `docker login` with an API key as the password."
    )]
    RegistryNeedsServer(String),
    #[error(
        "`bencher auth docker` signs in to the image registry of Bencher Plus, and this server (v{0}) has no Bencher Plus. Use a server with Bencher Plus."
    )]
    RegistryNeedsPlus(String),
    /// Nothing of the answer is shown, as it may hold the password.
    #[error("Failed to read the registry password for project ({project}) from the server's answer{}", answer::named(*.status))]
    RegistryAnswer {
        project: ProjectResourceId,
        status: Option<StatusCode>,
    },
    #[error(
        "Failed to read Docker's config ({path}): {err}. `docker login` would write a new one over it, without its other sign-ins. Repair the file or its permissions, then run again.", path = path.display()
    )]
    DockerConfigRead { path: PathBuf, err: std::io::Error },
    #[error(
        "Docker cannot read its config: {0}. `docker login` would write a new one over it, without its other sign-ins. Repair the file, then run again."
    )]
    DockerConfig(String),
    #[error(
        "Failed to run `docker`: {0}. Install Docker, and check that `docker` is on your `PATH`."
    )]
    DockerRun(std::io::Error),
    #[error("Failed to give `docker login` the password: {0}")]
    DockerStdin(std::io::Error),
    #[error("`docker login` failed ({status}): {stderr}")]
    DockerLogin { status: ExitStatus, stderr: String },
    /// Nothing that the helper printed is shown, as it may hold the password.
    #[error(
        "`docker login` failed ({status}): Docker could not store the credential{}. Check the credential helper that `credsStore` or `credHelpers` names in Docker's config. What the helper printed is left out, since it can hold the password.", err.as_ref().map_or_default(|err| format!(": {err}"))
    )]
    DockerStore {
        status: ExitStatus,
        err: Option<String>,
    },
}

impl AuthError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::Ended { .. } | Self::OtherUser { .. } => {
                CliCode::Cli(CliErrorCode::CliSignInEnded)
            },
            Self::Store(err) => err.code(),
            Self::OAuth(err) => err.code(),
            Self::Loopback(err) => err.code(),
            Self::Stdin(..) | Self::BadCode => CliCode::Cli(CliErrorCode::SignInCodeInvalid),
            Self::Console { err, .. } | Self::Version { err, .. } | Self::User { err, .. } => {
                crate::code::client_code(err)
            },
            Self::ConsoleUrl { .. } => CliCode::Cli(CliErrorCode::ConsoleUrlInvalid),
            Self::CloudConsole { .. } => CliCode::Cli(CliErrorCode::ServerAnswerInvalid),
            Self::RegistryNeedsServer(..) | Self::RegistryNeedsPlus(..) => {
                CliCode::Cli(CliErrorCode::RegistryLoginNeedsNewerServer)
            },
            Self::RegistryAnswer { .. } => CliCode::Cli(CliErrorCode::ApiResponseInvalid),
            Self::DockerConfigRead { .. }
            | Self::DockerConfig(..)
            | Self::DockerRun(..)
            | Self::DockerStdin(..)
            | Self::DockerLogin { .. }
            | Self::DockerStore { .. } => CliCode::Cli(CliErrorCode::DockerLoginFailed),
        }
    }
}

/// The stored sign-in for one host, in use by a command.
#[derive(Debug)]
pub struct HostSignIn {
    host: String,
    store: Store,
    oauth: OAuth,
    current: Mutex<SignIn>,
}

impl HostSignIn {
    /// The sign-in stored for the host `oauth` reaches, if there is one.
    pub fn load(oauth: OAuth) -> Result<Option<Self>, AuthError> {
        let sign_in = Store::new(KEYCHAIN_WAIT).get(oauth.host_key())?;
        Ok(sign_in.map(|sign_in| Self::new(oauth, sign_in)))
    }

    /// The sign-in that is stored for the host `oauth` reaches.
    pub fn new(oauth: OAuth, sign_in: SignIn) -> Self {
        Self {
            host: oauth.host_key().to_owned(),
            store: Store::new(KEYCHAIN_WAIT),
            oauth,
            current: Mutex::new(sign_in),
        }
    }

    pub async fn current(&self) -> SignIn {
        self.current.lock().await.clone()
    }

    /// The access token to send, refreshed first if it is past its time.
    pub async fn access_token(&self) -> Result<OAuthAccessToken, AuthError> {
        let access_token = {
            let current = self.current.lock().await;
            if !current.is_past(now()) {
                return Ok(current.access_token.clone());
            }
            current.access_token.clone()
        };
        self.refresh(&access_token).await
    }

    /// Replace `used`, the access token the server refused or that is past its time.
    ///
    /// The refresh holds a lock across processes and reads the stored sign-in again inside it, so
    /// a sign-in another run already refreshed is taken as it is, and no refresh token is ever
    /// presented twice, which would revoke the grant. A new sign-in of the same user is taken too, and
    /// one of another user never is.
    pub async fn refresh(&self, used: &OAuthAccessToken) -> Result<OAuthAccessToken, AuthError> {
        let mut current = self.current.lock().await;
        if current.access_token != *used {
            return Ok(current.access_token.clone());
        }
        let _lock = self.store.lock().await?;
        let Some(stored) = self.store.get(&self.host)? else {
            return Err(self.ended());
        };
        if stored.user != current.user {
            return Err(AuthError::OtherUser {
                host: self.host.clone(),
            });
        }
        if stored.access_token != *used {
            let access_token = stored.access_token.clone();
            *current = stored;
            return Ok(access_token);
        }
        let tokens = match self.oauth.refresh(&stored.refresh_token).await {
            Ok(tokens) => tokens,
            Err(OAuthError::Refused { .. }) => {
                // It has ended, also if the keychain does not forget it
                let _ignored = self.store.delete(&self.host);
                return Err(self.ended());
            },
            Err(err) => return Err(err.into()),
        };
        let refreshed = tokens.into_sign_in(stored.user, now())?;
        if let Some(err) = self.store.set(&self.host, &refreshed)? {
            cli_eprintln!("{}", file_warning(&err));
        }
        let access_token = refreshed.access_token.clone();
        *current = refreshed;
        Ok(access_token)
    }

    fn ended(&self) -> AuthError {
        AuthError::Ended {
            host: self.host.clone(),
        }
    }
}

/// What the CLI says when a keychain which does not answer, or which refuses, leaves the sign-in to the
/// file.
fn file_warning(err: &StoreError) -> String {
    format!(
        "Warning: {err}. The CLI keeps the sign-in in a file. The keychain can still have an older one."
    )
}

/// Seconds since the Unix epoch by this machine's clock.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}
