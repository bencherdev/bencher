use std::{fmt, io};

use bencher_json::{CliErrorCode, ErrorCode, ProjectResourceId};
use url::Url;

use super::{CheckoutError, credential::CannotRun};
use crate::{
    auth::{AuthError, OAuthError, StoreError, loopback::LoopbackError},
    bencher::BackendError,
    code::CliCode,
};

#[derive(thiserror::Error, Debug)]
pub enum InitError {
    #[error("Failed to find the current directory: {0}")]
    CurrentDir(io::Error),
    #[error("{0}")]
    Checkout(#[from] CheckoutError),
    #[error(
        "The server at {host} cannot set up a repository. Upgrade it, or run `bencher auth login` and name a project with `--project`."
    )]
    OlderServer { host: String },
    #[error(
        "Bencher Cloud is about to get the release that sets a repository up. Run `bencher init` again in some minutes."
    )]
    OlderCloud,
    #[error(
        "No setup of this directory waits for a code. Run `bencher init` to start one, or run this command where you started it."
    )]
    NoRequest,
    #[error("The setup was not approved in time. Run `bencher init` to start again.")]
    Ended,
    #[error("The setup was denied in the browser.")]
    Denied,
    #[error(
        "The code was not accepted: it is mistyped, expired, replaced by a newer one, or used. Take a new code from the approval page:\n\n    {approve_url}\n{others}"
    )]
    Code {
        approve_url: Box<Url>,
        others: Others,
    },
    #[error("{err} Choose again on the approval page:\n\n    {approve_url}\n")]
    Refused {
        err: OAuthError,
        approve_url: Box<Url>,
    },
    #[error("The server at {host} took the request, and did not say that it is open")]
    NotOpen { host: String },
    #[error(
        "The server at {host} finished 2 setups, and the CLI got no sign-in from either. Run `bencher init` to try again."
    )]
    LostAgain { host: String },
    #[error("The server at {host} did not say which project it set up")]
    NoProject { host: String },
    #[error(
        "The setup is done, but the CLI failed to read it: {err}\nRun `{command}` to try again."
    )]
    Unread { err: Box<Self>, command: String },
    #[error("{why}, and run `{command}` again.")]
    CannotRun { why: CannotRun, command: String },
    #[error("{0}")]
    Auth(#[from] AuthError),
    #[error("{0}")]
    Backend(#[from] BackendError),
    #[error("Failed to serialize the setup: {0}")]
    Serialize(serde_json::Error),
    #[error(
        "Failed to print the setup on standard output: {0}. Run the same command again, which prints it."
    )]
    Print(io::Error),
}

/// The projects of the other setups that wait, which are the ones that their commands named.
#[derive(Debug, Default)]
pub struct Others(pub Vec<Option<ProjectResourceId>>);

impl fmt::Display for Others {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(others) = self;
        if others.is_empty() {
            return Ok(());
        }
        f.write_str(
            "\nOther setups of this repository wait too. For another one, take a new code from its page",
        )?;
        let named = others.iter().flatten();
        let named = named.map(|project| format!("`--project {project}`"));
        let named = named.collect::<Vec<_>>().join(" or ");
        if !named.is_empty() {
            write!(f, ", or run this command with {named}")?;
        }
        f.write_str(".\n")
    }
}

impl InitError {
    /// The stable code of the error.
    pub fn code(&self) -> CliCode {
        match self {
            Self::CurrentDir(..) | Self::Serialize(..) | Self::Print(..) => {
                CliCode::Cli(CliErrorCode::CliInternalError)
            },
            Self::Checkout(CheckoutError::Git(..)) => CliCode::Cli(CliErrorCode::RepositoryMissing),
            Self::Checkout(CheckoutError::Name(..)) => CliCode::Cli(CliErrorCode::NameInvalid),
            Self::OlderServer { .. } | Self::OlderCloud => {
                CliCode::Cli(CliErrorCode::SetupNeedsNewerServer)
            },
            Self::NoRequest => CliCode::Cli(CliErrorCode::SetupRequestMissing),
            Self::Ended => CliCode::Cli(CliErrorCode::SetupRequestEnded),
            Self::Denied => CliCode::Cli(CliErrorCode::SignInDenied),
            Self::Code { .. } => CliCode::Cli(CliErrorCode::SetupCodeRefused),
            Self::Refused { .. } => CliCode::Cli(CliErrorCode::Api(ErrorCode::SetupRefused)),
            Self::NotOpen { .. } | Self::LostAgain { .. } | Self::NoProject { .. } => {
                CliCode::Cli(CliErrorCode::ServerAnswerInvalid)
            },
            Self::Unread { err, .. } => err.code(),
            Self::CannotRun { .. } => CliCode::Cli(CliErrorCode::CredentialCannotRun),
            Self::Auth(err) => err.code(),
            Self::Backend(err) => err.code(),
        }
    }
}

impl From<OAuthError> for InitError {
    fn from(err: OAuthError) -> Self {
        Self::Auth(err.into())
    }
}

impl From<StoreError> for InitError {
    fn from(err: StoreError) -> Self {
        Self::Auth(err.into())
    }
}

impl From<LoopbackError> for InitError {
    fn from(err: LoopbackError) -> Self {
        Self::Auth(err.into())
    }
}
