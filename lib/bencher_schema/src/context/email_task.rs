//! What the tasks that send emails on their own share, apart from what each sends and when.

use diesel::r2d2::{ConnectionManager, Pool, PooledConnection};
use slog::Logger;

use super::{DbConnection, Email, Message, messenger::SendError};

/// How a task sends an email, apart from the task so a test can answer for SMTP.
pub(super) trait Mailer {
    fn deliver(
        &self,
        log: &Logger,
        message: Message,
    ) -> impl Future<Output = Result<(), SendError>> + Send;
}

impl Mailer for Email {
    fn deliver(
        &self,
        log: &Logger,
        message: Message,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        self.attempt(log, message)
    }
}

/// What the result of a send means for the email, and for the rest of the task's pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sent {
    /// Never send the email again: it went out, or a 5xx reply refused it for good.
    Settled,
    /// Keep the email for the next pass.
    Keep,
    /// Keep the email, and send nothing more this pass: every send would fail the same way.
    Stop,
}

impl From<&SendError> for Sent {
    fn from(failure: &SendError) -> Self {
        match &failure.error {
            mail_send::Error::UnexpectedReply(reply) => {
                if (500..600).contains(&reply.code) {
                    Self::Settled
                } else {
                    Self::Keep
                }
            },
            mail_send::Error::Io(_)
            | mail_send::Error::Tls(_)
            | mail_send::Error::UnparseableReply
            | mail_send::Error::InvalidTLSName
            | mail_send::Error::Timeout
            | mail_send::Error::MissingStartTls
            | mail_send::Error::Auth(_)
            | mail_send::Error::AuthenticationFailed(_)
            | mail_send::Error::MissingCredentials
            | mail_send::Error::UnsupportedAuthMechanism
            | mail_send::Error::MissingMailFrom => Self::Stop,
            mail_send::Error::Base64(_) | mail_send::Error::MissingRcptTo => Self::Keep,
        }
    }
}

/// A read connection, however long the pool has none free.
pub(super) async fn read_conn(
    reader: &Pool<ConnectionManager<DbConnection>>,
) -> PooledConnection<ConnectionManager<DbConnection>> {
    loop {
        if let Some(conn) = reader.try_get() {
            return conn;
        }
        tokio::time::sleep(reader.connection_timeout()).await;
    }
}

/// What the tests of the tasks share: a mailbox that answers for SMTP, and a clock that moves with
/// tokio's.
#[cfg(test)]
pub(super) mod test {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use bencher_json::{Clock, DateTime};
    use bencher_token::{DEFAULT_SECRET_KEY, TokenKey};
    use slog::Logger;
    use tokio::{task::JoinHandle, time::Instant};

    use super::Mailer;
    use crate::context::{Message, messenger::SendError};

    /// How a [`Mailbox`] answers a send.
    pub(in crate::context) enum Answer {
        /// Fail before the send begins, or with a reply.
        Fail(mail_send::Error),
        /// Fail once the send has begun.
        Break(mail_send::Error),
        /// Succeed after this long.
        Slow(Duration),
        /// Run this, then succeed.
        During(Box<dyn FnOnce() + Send>),
    }

    /// Keeps each recipient a send was asked for, and when, and answers each send with the next
    /// of its answers, or success once they run out.
    pub(in crate::context) struct Mailbox {
        sent: Mutex<Vec<(String, Instant)>>,
        answers: Mutex<VecDeque<Answer>>,
    }

    impl Mailbox {
        pub(in crate::context) fn new<const N: usize>(answers: [Answer; N]) -> Arc<Self> {
            Arc::new(Self {
                sent: Mutex::new(Vec::new()),
                answers: Mutex::new(answers.into()),
            })
        }

        pub(in crate::context) fn sent(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|(email, _)| email.clone())
                .collect()
        }

        /// Wait until `count` sends have begun, for at most a few hours of the paused clock.
        pub(in crate::context) async fn until_sent(&self, count: usize) {
            let sent = async {
                while self.sent.lock().unwrap().len() < count {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            };
            tokio::time::timeout(Duration::from_hours(3), sent)
                .await
                .expect("Too few sends");
        }

        /// Each recipient, with how long after `started` its send began.
        pub(in crate::context) fn times(&self, started: Instant) -> Vec<(String, Duration)> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|(email, at)| (email.clone(), *at - started))
                .collect()
        }
    }

    impl Mailer for Arc<Mailbox> {
        async fn deliver(&self, _log: &Logger, message: Message) -> Result<(), SendError> {
            self.sent
                .lock()
                .unwrap()
                .push((message.to_email, Instant::now()));
            let answer = self.answers.lock().unwrap().pop_front();
            match answer {
                None => Ok(()),
                Some(Answer::Fail(error)) => Err(SendError {
                    error,
                    began: false,
                }),
                Some(Answer::Break(error)) => Err(SendError { error, began: true }),
                Some(Answer::Slow(slow)) => {
                    tokio::time::sleep(slow).await;
                    Ok(())
                },
                Some(Answer::During(during)) => {
                    during();
                    Ok(())
                },
            }
        }
    }

    /// How long `stopping` takes to finish, for at most a minute of the paused clock.
    pub(in crate::context) async fn stop_time(stopping: impl Future<Output = ()>) -> Duration {
        let started = Instant::now();
        tokio::time::timeout(Duration::from_mins(1), stopping)
            .await
            .expect("The task did not stop");
        started.elapsed()
    }

    pub(in crate::context) async fn joined(task: JoinHandle<()>) {
        task.await.unwrap();
    }

    /// A clock that reads `start` when made and moves with tokio's clock, paused or not.
    pub(in crate::context) fn clock(start: DateTime) -> Clock {
        let made = Instant::now();
        Clock::Custom(Arc::new(move || {
            let elapsed = i64::try_from(made.elapsed().as_secs()).unwrap();
            DateTime::try_from(start.timestamp() + elapsed).unwrap()
        }))
    }

    pub(in crate::context) fn reply(code: u16) -> mail_send::Error {
        mail_send::Error::UnexpectedReply(smtp_proto::Response {
            code,
            esc: [0, 0, 0],
            message: format!("{code} reply"),
        })
    }

    pub(in crate::context) fn io() -> mail_send::Error {
        mail_send::Error::Io(std::io::ErrorKind::ConnectionReset.into())
    }

    pub(in crate::context) fn tls() -> mail_send::Error {
        mail_send::Error::Tls(Box::new(tokio_rustls::rustls::Error::General(
            "handshake failed".to_owned(),
        )))
    }

    pub(in crate::context) fn authentication() -> mail_send::Error {
        mail_send::Error::AuthenticationFailed(smtp_proto::Response {
            code: 535,
            esc: [5, 7, 8],
            message: "Authentication credentials invalid".to_owned(),
        })
    }

    pub(in crate::context) fn console_url() -> url::Url {
        "https://bencher.example".parse().unwrap()
    }

    pub(in crate::context) fn token_key() -> TokenKey {
        TokenKey::new("https://bencher.example/".to_owned(), &DEFAULT_SECRET_KEY).unwrap()
    }

    pub(in crate::context) fn discard() -> Logger {
        Logger::root(slog::Discard, slog::o!())
    }
}
