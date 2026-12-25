mod body;
mod email;
mod message;

use bencher_json::system::config::JsonSmtp;
#[cfg(all(test, feature = "plus"))]
pub(crate) use body::FmtBody;
#[cfg(feature = "plus")]
pub use body::{
    AlertDigestBody, RunnerStatusBody, ServerStatsBody, UsageAlertBody, list_unsubscribe_url,
};
pub use body::{Body, Button, ButtonBody, Clipboard, NewUserBody, SignInBody};
pub use email::Email;
#[cfg(feature = "plus")]
pub(super) use email::SendError;
#[cfg(all(test, feature = "plus"))]
pub(super) use email::tests::{Lines, Seen, SmtpServer};
pub use message::Message;
use slog::{Logger, info};

#[derive(Debug, Clone, Default)]
pub enum Messenger {
    #[default]
    StdOut,
    Email(Email),
}

impl From<Option<JsonSmtp>> for Messenger {
    fn from(smtp: Option<JsonSmtp>) -> Self {
        smtp.map(Into::into).map_or_default(Self::Email)
    }
}

impl Messenger {
    /// Whether the server sends its messages by email, and not only to its log.
    #[cfg(feature = "plus")]
    pub fn sends_email(&self) -> bool {
        matches!(self, Self::Email(_))
    }

    pub fn send(&self, log: &Logger, message: Message) {
        slog::debug!(log, "Sending message: {message:?}");
        match self {
            Self::StdOut => info!(log, "{message}"),
            Self::Email(email) => email.send(log, message),
        }
    }

    /// Send a message and wait until it is sent.
    /// With no SMTP server, the message is logged in its place, as every message is.
    /// With one, unlike [`Self::send`], no log line carries the message's body.
    pub async fn send_and_wait(
        &self,
        log: &Logger,
        message: Message,
    ) -> Result<(), mail_send::Error> {
        match self {
            Self::StdOut => {
                info!(log, "{message}");
                Ok(())
            },
            Self::Email(email) => email.send_and_wait(log, message).await,
        }
    }
}
