use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use bencher_json::{Clock, DateTime};
use bencher_token::TokenKey;
use diesel::r2d2::{ConnectionManager, Pool, PooledConnection};
use slog::Logger;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::{Database, DbConnection, Email, Message, Messenger, with_grace};
use crate::model::user::digest::Digest;

/// Owns the task that sends each user their daily alert digest.
/// A server without SMTP runs no task and sends no digest.
#[derive(Clone)]
pub struct AlertDigests {
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl AlertDigests {
    /// No task, for a server without SMTP.
    pub fn none() -> Self {
        Self {
            task: Arc::new(Mutex::new(None)),
        }
    }

    /// Start the task, which wakes at the top of every UTC hour, until `shutdown`.
    pub fn spawn(
        log: Logger,
        database: &Database,
        shutdown: CancellationToken,
        clock: Clock,
        messenger: &Messenger,
        console_url: Url,
        token_key: TokenKey,
    ) -> Self {
        let Messenger::Email(email) = messenger else {
            return Self::none();
        };
        let sender = Sender {
            connection: Arc::clone(&database.connection),
            reader: database.auth_pool.clone(),
            clock,
            console_url,
            token_key,
            mailer: email.clone(),
        };
        let task = tokio::spawn(run(sender, shutdown, log));
        Self {
            task: Arc::new(Mutex::new(Some(task))),
        }
    }

    /// Wait for the task, which the shutdown signal stops, after at most
    /// [`SHUTDOWN_GRACE`](super::SHUTDOWN_GRACE) for a send in progress.
    pub async fn drain(&self, log: &Logger) {
        let task = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(task) = task
            && let Err(e) = task.await
        {
            slog::error!(log, "Alert digest task failed: {e}");
        }
    }
}

/// How the task sends an email, apart from the task so a test can answer for SMTP.
trait Mailer {
    fn deliver(
        &self,
        log: &Logger,
        message: Message,
    ) -> impl Future<Output = Result<(), mail_send::Error>> + Send;
}

impl Mailer for Email {
    fn deliver(
        &self,
        log: &Logger,
        message: Message,
    ) -> impl Future<Output = Result<(), mail_send::Error>> + Send {
        self.send_and_wait(log, message)
    }
}

/// Wake at the top of every UTC hour and send the digests due then, until `shutdown`.
async fn run<M: Mailer>(sender: Sender<M>, shutdown: CancellationToken, log: Logger) {
    loop {
        let wait = tokio::time::sleep(until_the_hour(sender.clock.now()));
        if shutdown.run_until_cancelled(wait).await.is_none() {
            return;
        }
        sender.wake(&log, &shutdown).await;
    }
}

/// How long from `now` to the next top of a UTC hour.
fn until_the_hour(now: DateTime) -> Duration {
    const HOUR: i64 = 60 * 60 * 1000;
    let left = HOUR - now.timestamp_millis().rem_euclid(HOUR);
    Duration::from_millis(u64::try_from(left).unwrap_or_default())
}

/// What the task sends the digests with.
struct Sender<M> {
    connection: Arc<tokio::sync::Mutex<DbConnection>>,
    reader: Pool<ConnectionManager<DbConnection>>,
    clock: Clock,
    console_url: Url,
    token_key: TokenKey,
    mailer: M,
}

impl<M: Mailer> Sender<M> {
    /// Send each digest due now, one after another, unless its user no longer gets it by their
    /// turn, and move each user's mark past what their digest covered. Shutdown stops the wake
    /// before the next user and cuts every wait, but a send in progress has
    /// [`SHUTDOWN_GRACE`](super::SHUTDOWN_GRACE) more to finish and move its mark, so a restart
    /// does not send it again.
    async fn wake(&self, log: &Logger, shutdown: &CancellationToken) {
        let now = self.clock.now();
        let digests = {
            let Some(mut conn) = shutdown.run_until_cancelled(self.read()).await else {
                return;
            };
            Digest::select(&mut conn, now)
        };
        let digests = match digests {
            Ok(digests) => digests,
            Err(e) => {
                slog::error!(log, "Failed to select the alert digests"; "error" => %e);
                return;
            },
        };
        for digest in digests {
            if shutdown.is_cancelled() {
                return;
            }
            let sent = if digest.projects.is_empty() {
                shutdown
                    .run_until_cancelled(self.mark(log, &digest))
                    .await
                    .map(|()| Sent::Mark)
            } else {
                let wanted = self.is_wanted(log, &digest);
                match shutdown.run_until_cancelled(wanted).await {
                    Some(true) => {},
                    Some(false) => continue,
                    None => return,
                }
                let sent = with_grace(shutdown, async {
                    let sent = self.send(log, &digest, now).await;
                    if let Sent::Mark = sent {
                        self.mark(log, &digest).await;
                    }
                    sent
                })
                .await;
                if sent.is_none() {
                    slog::warn!(log, "Shutdown cut an alert digest send or its mark, so the digest may go out again at the next start"; "user" => %digest.user.uuid);
                }
                sent
            };
            if let None | Some(Sent::Stop) = sent {
                return;
            }
        }
    }

    /// Whether the user still gets the digest. A read that fails leaves the digest to the next
    /// wake.
    async fn is_wanted(&self, log: &Logger, digest: &Digest) -> bool {
        let wanted = digest.is_wanted(&mut *self.read().await);
        wanted.unwrap_or_else(|e| {
            slog::error!(log, "Failed to read whether a user still gets their alert digest, the next wake tries again"; "user" => %digest.user.uuid, "error" => %e);
            false
        })
    }

    /// Send the digest, and say what its result does to the mark and to the rest of the wake.
    async fn send(&self, log: &Logger, digest: &Digest, now: DateTime) -> Sent {
        let user = digest.user.uuid;
        let message = match digest.message(&self.console_url, &self.token_key, now) {
            Ok(message) => message,
            Err(e) => {
                slog::error!(log, "Failed to write an alert digest, the next wake tries again"; "user" => %user, "error" => %e);
                return Sent::Keep;
            },
        };
        let Err(e) = self.mailer.deliver(log, message).await else {
            return Sent::Mark;
        };
        let sent = Sent::from(&e);
        match sent {
            Sent::Mark => {
                slog::error!(log, "An alert digest was refused, so it is not sent again"; "user" => %user, "error" => %e);
            },
            Sent::Keep => {
                slog::warn!(log, "Failed to send an alert digest, the next wake tries again"; "user" => %user, "error" => %e);
            },
            Sent::Stop => {
                slog::error!(log, "Failed to send an alert digest, so the wake stops and the next wake sends this one and the rest"; "user" => %user, "error" => %e);
            },
        }
        sent
    }

    async fn mark(&self, log: &Logger, digest: &Digest) {
        let marked = digest.mark(&mut *self.connection.lock().await);
        if let Err(e) = marked {
            slog::error!(log, "Failed to mark an alert digest sent"; "user" => %digest.user.uuid, "error" => %e);
        }
    }

    async fn read(&self) -> PooledConnection<ConnectionManager<DbConnection>> {
        loop {
            if let Some(conn) = self.reader.try_get() {
                return conn;
            }
            tokio::time::sleep(self.reader.connection_timeout()).await;
        }
    }
}

/// What the result of a send does to the user's mark, and to the rest of the wake.
enum Sent {
    /// Move the mark: the digest went out, or a 5xx reply refused it for good.
    Mark,
    /// Leave the mark, so the next wake sends the digest again.
    Keep,
    /// Leave the mark, and send nothing more this wake: every send would fail the same way.
    Stop,
}

impl From<&mail_send::Error> for Sent {
    fn from(error: &mail_send::Error) -> Self {
        match error {
            mail_send::Error::UnexpectedReply(reply) => {
                if (500..600).contains(&reply.code) {
                    Self::Mark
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

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use bencher_json::{
        AlertDigest, Clock, DateTime, Hour, TimeZone, UsageAlert, UserUuid,
        project::{alert::AlertStatus, boundary::BoundaryLimit},
        system::config::JsonSmtp,
    };
    use bencher_token::{DEFAULT_SECRET_KEY, TokenKey};
    use diesel::{
        Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
        connection::SimpleConnection as _,
        r2d2::{ConnectionManager, Pool},
    };
    use pretty_assertions::assert_eq;
    use slog::Logger;
    use tokio::{task::JoinHandle, time::Instant};
    use tokio_util::sync::CancellationToken;

    use super::{AlertDigests, Mailer, Sender, run};
    use crate::{
        context::{Database, DbConnection, Email, Message, Messenger, SHUTDOWN_GRACE},
        macros::sql::last_insert_rowid,
        model::{
            organization::OrganizationId,
            project::{
                ProjectId,
                benchmark::BenchmarkId,
                branch::{head::HeadId, version::VersionId},
                measure::MeasureId,
                testbed::TestbedId,
                threshold::{
                    ThresholdId, boundary::BoundaryId, changepoint::InsertChangepoint,
                    model::ModelId,
                },
            },
            user::UserId,
        },
        run_migrations, schema, test_db,
        test_util::{
            BranchIds, MEASURED_STEP, create_base_entities, create_benchmark,
            create_branch_with_head, create_changepoint_fixture, create_measure, create_metric,
            create_model, create_report, create_report_benchmark, create_testbed, create_threshold,
            create_version, scanned,
        },
    };

    // A user with no new alert gets no email, and their mark moves past the window all the
    // same, so the next day does not look at it again.
    #[tokio::test(start_paused = true)]
    async fn an_empty_day_moves_the_mark_and_sends_nothing() {
        let harness = Harness::new();
        let (user, _) = harness.user(14);
        let mailbox = Mailbox::new([]);

        harness.wake(&mailbox, wake()).await;
        assert_eq!(mailbox.sent(), Vec::<String>::new());
        assert_eq!(harness.mark(user), end());
    }

    // A digest that goes out goes out once, and moves its user's mark to the window's end.
    #[tokio::test(start_paused = true)]
    async fn a_sent_digest_moves_the_mark() {
        let harness = Harness::new();
        let (user, email) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([]);

        harness.wake(&mailbox, wake()).await;
        assert_eq!(mailbox.sent(), [email]);
        assert_eq!(harness.mark(user), end());
    }

    // A day with a new changepoint and no new alert sends a digest, once, and moves the mark.
    #[tokio::test(start_paused = true)]
    async fn a_day_with_only_a_changepoint_sends_a_digest() {
        let harness = Harness::new();
        let (user, email) = harness.user(14);
        harness.changepoint(at(15, 12, 0));
        let mailbox = Mailbox::new([]);

        harness.wake(&mailbox, wake()).await;
        harness.wake(&mailbox, at(15, 14, 30)).await;
        assert_eq!(mailbox.sent(), [email]);
        assert_eq!(harness.mark(user), end());
    }

    // A 5xx reply is final, so its digest is not sent again: the mark moves.
    #[tokio::test(start_paused = true)]
    async fn a_permanent_failure_moves_the_mark() {
        let harness = Harness::new();
        let (user, email) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([Answer::Fail(reply(550))]);

        harness.wake(&mailbox, wake()).await;
        assert_eq!(mailbox.sent(), std::slice::from_ref(&email));
        assert_eq!(harness.mark(user), end());

        harness.wake(&mailbox, at(15, 15, 0)).await;
        assert_eq!(mailbox.sent(), [email]);
    }

    // A 4xx reply, an I/O error, and a failed authentication leave the mark, so the next wake
    // sends the same digest.
    #[tokio::test(start_paused = true)]
    async fn a_temporary_failure_leaves_the_mark_for_the_next_wake() {
        for failure in [reply(451), io(), authentication()] {
            let name = failure.to_string();
            let harness = Harness::new();
            let (user, email) = harness.user(14);
            harness.alert(at(15, 12, 0));
            let mailbox = Mailbox::new([Answer::Fail(failure)]);

            harness.wake(&mailbox, wake()).await;
            assert_eq!(mailbox.sent(), std::slice::from_ref(&email), "{name}");
            assert_eq!(harness.mark(user), start(), "{name}");

            harness.wake(&mailbox, at(15, 15, 0)).await;
            assert_eq!(mailbox.sent(), [email.clone(), email], "{name}");
            assert_eq!(harness.mark(user), end(), "{name}");
        }
    }

    // A 4xx or 5xx reply is about one message, so the wake goes on to the next user.
    #[tokio::test(start_paused = true)]
    async fn a_reply_goes_on_to_the_next_user() {
        for (code, first_mark) in [(451, start()), (550, end())] {
            let harness = Harness::new();
            let (first, first_email) = harness.user(14);
            let (second, second_email) = harness.user(14);
            harness.alert(at(15, 12, 0));
            let mailbox = Mailbox::new([Answer::Fail(reply(code))]);

            harness.wake(&mailbox, wake()).await;
            assert_eq!(mailbox.sent(), [first_email, second_email], "{code}");
            assert_eq!(harness.mark(first), first_mark, "{code}");
            assert_eq!(harness.mark(second), end(), "{code}");
        }
    }

    // Every send of a wake goes the same way as a transport, authentication, or setup failure, so
    // the wake sends nothing more, and the next wake sends to every user.
    #[tokio::test(start_paused = true)]
    async fn a_shared_failure_stops_the_wake() {
        for failure in [
            io(),
            tls(),
            mail_send::Error::Timeout,
            authentication(),
            mail_send::Error::MissingMailFrom,
        ] {
            let name = failure.to_string();
            let harness = Harness::new();
            let users = [harness.user(14), harness.user(14), harness.user(14)];
            let emails: Vec<String> = users.iter().map(|(_, email)| email.clone()).collect();
            harness.alert(at(15, 12, 0));
            let mailbox = Mailbox::new([Answer::Fail(failure)]);

            harness.wake(&mailbox, wake()).await;
            assert_eq!(mailbox.sent(), emails[..1], "{name}");
            for (user, _) in &users {
                assert_eq!(harness.mark(*user), start(), "{name}");
            }

            harness.wake(&mailbox, at(15, 15, 0)).await;
            assert_eq!(mailbox.sent()[1..], emails, "{name}");
            for (user, _) in &users {
                assert_eq!(harness.mark(*user), end(), "{name}");
            }
        }
    }

    // A digest that cannot be written is not sent, and its mark stays for the next wake.
    #[tokio::test(start_paused = true)]
    async fn a_failed_message_leaves_the_mark() {
        let harness = Harness::new();
        let (user, _) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([]);
        let mut sender = harness.sender(&mailbox, wake());
        sender.token_key.encoding = jsonwebtoken::EncodingKey::from_ed_der(&[]);

        sender.wake(&discard(), &CancellationToken::new()).await;
        assert_eq!(mailbox.sent(), Vec::<String>::new());
        assert_eq!(harness.mark(user), start());
    }

    // A user who turns the digest back on while their digest is sent has their mark moved past
    // the window's end, and keeps it.
    #[tokio::test(start_paused = true)]
    async fn the_mark_never_moves_backwards() {
        let harness = Harness::new();
        let (user, _) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let returned = at(15, 13, 30);
        let path = harness.path.clone();
        let mailbox = Mailbox::new([Answer::During(Box::new(move || {
            let mut conn = DbConnection::establish(&path).unwrap();
            diesel::update(schema::user::table.filter(schema::user::id.eq(user)))
                .set(schema::user::digest_through.eq(returned))
                .execute(&mut conn)
                .unwrap();
        }))]);

        harness.wake(&mailbox, wake()).await;
        assert_eq!(mailbox.sent().len(), 1);
        assert_eq!(harness.mark(user), returned);
    }

    // A user who no longer gets the digest at the address it was selected for, once an earlier
    // digest of the same wake has gone out, gets no email, and their mark stays. The next user gets
    // theirs.
    // Kills a wake that trusts its selection for any of the 4 reasons, and one that such a user
    // stops.
    #[tokio::test(start_paused = true)]
    async fn a_digest_no_longer_wanted_is_not_sent() {
        for change in [
            "email_verified = NULL",
            "email = 'new@example.com'",
            "locked = 1",
            "digest = 1",
        ] {
            let harness = Harness::new();
            let (_, first_email) = harness.user(14);
            let (second, _) = harness.user(14);
            let (third, third_email) = harness.user(14);
            harness.alert(at(15, 12, 0));
            let path = harness.path.clone();
            let mailbox = Mailbox::new([Answer::During(Box::new(move || {
                let mut conn = DbConnection::establish(&path).unwrap();
                diesel::sql_query(format!("UPDATE user SET {change} WHERE id = ?"))
                    .bind::<diesel::sql_types::Integer, _>(second)
                    .execute(&mut conn)
                    .unwrap();
            }))]);

            harness.wake(&mailbox, wake()).await;
            assert_eq!(mailbox.sent(), [first_email, third_email], "{change}");
            assert_eq!(harness.mark(second), start(), "{change}");
            assert_eq!(harness.mark(third), end(), "{change}");
        }
    }

    // A digest whose user cannot be read again before its send is not sent, and its mark stays for
    // the next wake.
    // Kills a failed read that counts as a user who still gets the digest.
    #[tokio::test(start_paused = true)]
    async fn a_failed_read_before_a_send_leaves_the_digest_to_the_next_wake() {
        let harness = Harness::new();
        let (first, first_email) = harness.user(14);
        let (second, second_email) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let path = harness.path.clone();
        // The mark does not use the column, so the first user's still moves.
        let mailbox = Mailbox::new([Answer::During(Box::new(move || {
            DbConnection::establish(&path)
                .unwrap()
                .batch_execute("ALTER TABLE user RENAME COLUMN email TO hidden")
                .unwrap();
        }))]);

        harness.wake(&mailbox, wake()).await;
        assert_eq!(mailbox.sent(), std::slice::from_ref(&first_email));
        assert_eq!(harness.mark(first), end());
        assert_eq!(harness.mark(second), start());

        harness
            .connection
            .try_lock()
            .unwrap()
            .batch_execute("ALTER TABLE user RENAME COLUMN hidden TO email")
            .unwrap();
        harness.wake(&mailbox, at(15, 15, 0)).await;
        assert_eq!(mailbox.sent(), [first_email, second_email]);
        assert_eq!(harness.mark(second), end());
    }

    // A second wake in the same hour, as after a restart, finds the digest sent.
    #[tokio::test(start_paused = true)]
    async fn two_wakes_in_one_hour_send_once() {
        let harness = Harness::new();
        let (_, email) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([]);

        harness.wake(&mailbox, wake()).await;
        harness.wake(&mailbox, at(15, 14, 30)).await;
        assert_eq!(mailbox.sent(), [email]);
    }

    // The task wakes at the top of each UTC hour, and sends to each user in their hour.
    // Kills a task that waits a whole hour from its start, or wakes off the hour.
    #[tokio::test(start_paused = true)]
    async fn the_task_wakes_at_the_top_of_each_hour() {
        let harness = Harness::new();
        let (_, fourteen) = harness.user(14);
        let (_, fifteen) = harness.user(15);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([]);
        let shutdown = CancellationToken::new();
        let started = Instant::now();
        let task = tokio::spawn(run(
            harness.sender(&mailbox, at(15, 13, 20)),
            shutdown.clone(),
            discard(),
        ));

        mailbox.until_sent(2).await;
        let minute = Duration::from_mins(1);
        assert_eq!(
            mailbox.times(started),
            [(fourteen, minute * 40), (fifteen, minute * 100)]
        );

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("The task did not stop")
            .unwrap();
    }

    // A send in progress at shutdown finishes and moves its mark, so a restart does not send it
    // again, and the drain waits for it.
    #[tokio::test(start_paused = true)]
    async fn shutdown_lets_a_send_in_progress_finish() {
        let harness = Harness::new();
        let (user, email) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([Answer::Slow(Duration::from_secs(2))]);
        let shutdown = CancellationToken::new();
        let digests = AlertDigests {
            task: Arc::new(Mutex::new(Some(tokio::spawn(run(
                harness.sender(&mailbox, at(15, 13, 59)),
                shutdown.clone(),
                discard(),
            ))))),
        };
        mailbox.until_sent(1).await;

        shutdown.cancel();
        stop_time(digests.drain(&discard())).await;
        assert_eq!(mailbox.sent(), [email]);
        assert_eq!(harness.mark(user), end());
    }

    // Shutdown cuts a send still in progress at the grace, and its mark stays for the next wake.
    #[tokio::test(start_paused = true)]
    async fn shutdown_cuts_a_long_send_at_the_grace() {
        let harness = Harness::new();
        let (user, _) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([Answer::Slow(Duration::from_secs(30))]);
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(run(
            harness.sender(&mailbox, at(15, 13, 59)),
            shutdown.clone(),
            discard(),
        ));
        mailbox.until_sent(1).await;

        shutdown.cancel();
        assert_eq!(stop_time(joined(task)).await, SHUTDOWN_GRACE);
        assert_eq!(harness.mark(user), start());
    }

    // Shutdown cuts the wait for the next hour at once.
    #[tokio::test(start_paused = true)]
    async fn shutdown_cuts_the_wait_for_the_hour_at_once() {
        let harness = Harness::new();
        harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([]);
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(run(
            harness.sender(&mailbox, at(15, 13, 20)),
            shutdown.clone(),
            discard(),
        ));
        tokio::time::sleep(Duration::from_mins(1)).await;

        shutdown.cancel();
        assert_eq!(stop_time(joined(task)).await, Duration::ZERO);
        assert_eq!(mailbox.sent(), Vec::<String>::new());
    }

    // Shutdown stops the wake before the next user, one with no new alert included, and the send
    // in progress when it came still moves its own mark.
    #[tokio::test(start_paused = true)]
    async fn shutdown_stops_the_wake_before_the_next_user() {
        for quiet_next in [true, false] {
            let harness = Harness::new();
            let (first, first_email) = harness.user(14);
            let (second, _) = harness.user(14);
            let (third, _) = harness.user(14);
            let (quiet, loud) = if quiet_next {
                (second, third)
            } else {
                (third, second)
            };
            harness.alert(at(15, 12, 0));
            let quiet_since = at(15, 12, 30);
            harness.set_mark(quiet, quiet_since);
            let shutdown = CancellationToken::new();
            let during = shutdown.clone();
            let mailbox = Mailbox::new([Answer::During(Box::new(move || during.cancel()))]);

            harness
                .sender(&mailbox, wake())
                .wake(&discard(), &shutdown)
                .await;
            assert_eq!(mailbox.sent(), [first_email], "{quiet_next}");
            assert_eq!(harness.mark(first), end(), "{quiet_next}");
            assert_eq!(harness.mark(quiet), quiet_since, "{quiet_next}");
            assert_eq!(harness.mark(loud), start(), "{quiet_next}");
        }
    }

    // Shutdown cuts the wait for a read connection at once.
    #[tokio::test(start_paused = true)]
    async fn shutdown_cuts_the_wait_for_a_read() {
        let harness = Harness::new();
        harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([]);
        let held = [harness.reader.get().unwrap(), harness.reader.get().unwrap()];
        let shutdown = CancellationToken::new();
        let task = harness.spawn_wake(&mailbox, &shutdown);
        tokio::time::sleep(Duration::from_mins(1)).await;

        shutdown.cancel();
        assert_eq!(stop_time(joined(task)).await, Duration::ZERO);
        drop(held);
        assert_eq!(mailbox.sent(), Vec::<String>::new());
    }

    // With no digest sent, shutdown cuts the wait for the writer lock at once.
    #[tokio::test(start_paused = true)]
    async fn shutdown_cuts_the_wait_for_the_writer_lock() {
        let harness = Harness::new();
        let (user, _) = harness.user(14);
        let mailbox = Mailbox::new([]);
        let held = harness.connection.lock().await;
        let shutdown = CancellationToken::new();
        let task = harness.spawn_wake(&mailbox, &shutdown);
        tokio::time::sleep(Duration::from_secs(1)).await;

        shutdown.cancel();
        assert_eq!(stop_time(joined(task)).await, Duration::ZERO);
        drop(held);
        assert_eq!(harness.mark(user), start());
    }

    // A digest that went out waits for the writer lock to move its mark, for at most the grace
    // after shutdown.
    #[tokio::test(start_paused = true)]
    async fn a_sent_digest_waits_for_the_writer_lock_until_the_grace() {
        let harness = Harness::new();
        let (user, email) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([]);
        let held = harness.connection.lock().await;
        let shutdown = CancellationToken::new();
        let task = harness.spawn_wake(&mailbox, &shutdown);
        mailbox.until_sent(1).await;

        shutdown.cancel();
        assert_eq!(stop_time(joined(task)).await, SHUTDOWN_GRACE);
        drop(held);
        assert_eq!(mailbox.sent(), [email]);
        assert_eq!(harness.mark(user), start());
    }

    // A send and its mark share one grace: a long send leaves the mark less than the grace to
    // wait for the writer lock.
    #[tokio::test(start_paused = true)]
    async fn a_send_and_its_mark_share_one_grace() {
        let harness = Harness::new();
        let (user, email) = harness.user(14);
        harness.alert(at(15, 12, 0));
        let mailbox = Mailbox::new([Answer::Slow(SHUTDOWN_GRACE * 2 / 3)]);
        let held = harness.connection.lock().await;
        let shutdown = CancellationToken::new();
        let task = harness.spawn_wake(&mailbox, &shutdown);
        mailbox.until_sent(1).await;

        shutdown.cancel();
        assert_eq!(stop_time(joined(task)).await, SHUTDOWN_GRACE);
        drop(held);
        assert_eq!(mailbox.sent(), [email]);
        assert_eq!(harness.mark(user), start());
    }

    // A digest written to stdout is noise, so only a server with SMTP starts the task.
    #[tokio::test]
    async fn only_smtp_starts_the_task() {
        let harness = Harness::new();
        let database = harness.database();
        let shutdown = CancellationToken::new();
        let start = |messenger: &Messenger| {
            AlertDigests::spawn(
                discard(),
                &database,
                shutdown.clone(),
                Clock::System,
                messenger,
                console_url(),
                token_key(),
            )
        };

        let stdout = start(&Messenger::StdOut);
        assert!(stdout.task.lock().unwrap().is_none());
        let smtp = start(&Messenger::Email(Email::from(JsonSmtp {
            hostname: "127.0.0.1".parse().unwrap(),
            port: None,
            insecure_host: None,
            starttls: None,
            username: "bencher".parse().unwrap(),
            secret: "an-smtp-secret".parse().unwrap(),
            from_name: "Bencher".parse().unwrap(),
            from_email: "bencher@example.com".parse().unwrap(),
        })));
        assert!(smtp.task.lock().unwrap().is_some());

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(5), smtp.drain(&discard()))
            .await
            .expect("The task did not stop");
    }

    // A kill before the selection leaves nothing, and a new task sends every digest at the next
    // top of the hour. Kills a new task that wakes at its start or a whole hour after it.
    #[tokio::test(start_paused = true)]
    async fn a_kill_before_the_selection_sends_each_digest_at_the_next_hour() {
        assert_eq!(
            kill_at(KillAt::Selection).await,
            Killed {
                taken: vec![],
                marks: [start(), quiet(), start()],
                sent: vec![("A", until_the_next_hour()), ("B", until_the_next_hour())],
            }
        );
    }

    // A kill in a send before the relay takes the digest loses nothing. Kills a mark written
    // before the send, which loses the digest.
    #[tokio::test(start_paused = true)]
    async fn a_kill_before_the_relay_takes_a_digest_sends_it_at_the_next_hour() {
        assert_eq!(
            kill_at(KillAt::Send(0)).await,
            Killed {
                taken: vec![],
                marks: [start(), quiet(), start()],
                sent: vec![("A", until_the_next_hour()), ("B", until_the_next_hour())],
            }
        );
    }

    // A kill after the relay takes a digest and before its reply sends that digest again, as the
    // job sends at least once. Kills a mark written before the send.
    #[tokio::test(start_paused = true)]
    async fn a_kill_after_the_relay_takes_a_digest_and_before_its_mark_sends_it_again() {
        assert_eq!(
            kill_at(KillAt::Taken(0)).await,
            Killed {
                taken: vec!["A"],
                marks: [start(), quiet(), start()],
                sent: vec![("A", until_the_next_hour()), ("B", until_the_next_hour())],
            }
        );
    }

    // A kill after the relay accepts a digest, while its mark waits for the writer, sends that
    // digest again. Kills a mark written before the send.
    #[tokio::test(start_paused = true)]
    async fn a_kill_after_the_relay_accepts_a_digest_and_before_its_mark_sends_it_again() {
        assert_eq!(
            kill_at(KillAt::Mark).await,
            Killed {
                taken: vec!["A"],
                marks: [start(), quiet(), start()],
                sent: vec![("A", until_the_next_hour()), ("B", until_the_next_hour())],
            }
        );
    }

    // A kill after the relay takes a digest of only a changepoint and before its mark sends it
    // again, as with an alert. Kills a mark written before the send.
    #[tokio::test(start_paused = true)]
    async fn a_kill_after_the_relay_takes_a_changepoint_digest_and_before_its_mark_sends_it_again()
    {
        assert_eq!(
            kill_with(KillAt::Taken(0), News::Changepoint).await,
            Killed {
                taken: vec!["A"],
                marks: [start(), quiet(), start()],
                sent: vec![("A", until_the_next_hour()), ("B", until_the_next_hour())],
            }
        );
    }

    // A kill after a mark and before the next send sends only the digests not marked. Kills a mark
    // written before the send, a mark that moves the next user's mark too, and marks written at
    // the end of the wake.
    #[tokio::test(start_paused = true)]
    async fn a_kill_after_a_mark_and_before_the_next_send_sends_only_the_next_digest() {
        assert_eq!(
            kill_at(KillAt::Send(1)).await,
            Killed {
                taken: vec!["A"],
                marks: [end(), end(), start()],
                sent: vec![("B", until_the_next_hour())],
            }
        );
    }

    // A kill after a whole wake sends nothing again. Kills a mark that is not written.
    #[tokio::test(start_paused = true)]
    async fn a_kill_after_a_whole_wake_sends_nothing_again() {
        assert_eq!(
            kill_at(KillAt::Waiting).await,
            Killed {
                taken: vec!["A", "B"],
                marks: [end(), end(), end()],
                sent: vec![],
            }
        );
    }

    /// Where a test stops the task as a killed process stops, with no shutdown and no drain.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum KillAt {
        /// While the wake at 14:00 UTC waits for its read of the digests due.
        Selection,
        /// In the send that follows this many sends, before the relay takes the digest.
        Send(usize),
        /// In the send that follows this many sends, once the relay took the digest and before
        /// its reply.
        Taken(usize),
        /// While the first digest the relay accepted waits for the writer to write its mark.
        Mark,
        /// In the wait for the next hour, after a whole wake.
        Waiting,
    }

    /// What a kill leaves, and what a new task on the same database sends.
    #[derive(Debug, PartialEq, Eq)]
    struct Killed {
        /// What the relay took before the kill.
        taken: Vec<&'static str>,
        /// The marks of users A, Q, and B after the kill.
        marks: [DateTime; 3],
        /// What the new task sends, and how long after its start.
        sent: Vec<(&'static str, Duration)>,
    }

    /// What the digests of a kill test list.
    #[derive(Debug, Clone, Copy)]
    enum News {
        Alert,
        Changepoint,
    }

    async fn kill_at(kill: KillAt) -> Killed {
        kill_with(kill, News::Alert).await
    }

    /// Kill a task at `kill` in the wake at 14:00 UTC of users A, Q, and B, due then in that order,
    /// where Q has no new alert or changepoint and A and B have `news`. Then start a new task on
    /// the same database with a new writer and new readers, as a restarted server does, and let it
    /// run past the next top of the hour.
    async fn kill_with(kill: KillAt, news: News) -> Killed {
        let harness = Harness::new();
        let (a, a_email) = harness.user(14);
        let (q, _) = harness.user(14);
        let (b, b_email) = harness.user(14);
        match news {
            News::Alert => harness.alert(at(15, 12, 0)),
            News::Changepoint => harness.changepoint(at(15, 12, 0)),
        }
        harness.set_mark(q, quiet());
        let label = |email: &str| {
            if email == a_email {
                "A"
            } else if email == b_email {
                "B"
            } else {
                panic!("{email}")
            }
        };

        let relay = Arc::new(Relay {
            kill,
            taken: Mutex::new(Vec::new()),
            reached: AtomicBool::new(false),
        });
        let readers = (kill == KillAt::Selection)
            .then(|| [harness.reader.get().unwrap(), harness.reader.get().unwrap()]);
        let writer = if kill == KillAt::Mark {
            Some(harness.connection.lock().await)
        } else {
            None
        };
        let task = tokio::spawn(run(
            harness.sender_with(Arc::clone(&relay), at(15, 13, 59)),
            CancellationToken::new(),
            discard(),
        ));
        tokio::time::sleep(Duration::from_mins(2)).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "{kill:?}");
        drop(readers);
        drop(writer);
        assert_eq!(
            relay.reached.load(Ordering::SeqCst),
            matches!(kill, KillAt::Send(_) | KillAt::Taken(_)),
            "{kill:?}"
        );
        let taken = relay
            .taken
            .lock()
            .unwrap()
            .iter()
            .map(|email| label(email))
            .collect();
        let marks = [harness.mark(a), harness.mark(q), harness.mark(b)];

        let mailbox = Mailbox::new([]);
        let shutdown = CancellationToken::new();
        let restarted = Instant::now();
        let task = tokio::spawn(run(
            harness.restarted(&mailbox, at(15, 14, 1)),
            shutdown.clone(),
            discard(),
        ));
        tokio::time::sleep(Duration::from_hours(1)).await;
        shutdown.cancel();
        task.await.unwrap();
        for user in [a, q, b] {
            assert_eq!(harness.mark(user), end(), "{kill:?}");
        }
        let sent = mailbox
            .times(restarted)
            .into_iter()
            .map(|(email, after)| (label(&email), after))
            .collect();
        Killed { taken, marks, sent }
    }

    /// The mark of user Q, after their only alert.
    fn quiet() -> DateTime {
        at(15, 12, 30)
    }

    /// How long a task started a minute after 14:00 UTC waits for its wake.
    fn until_the_next_hour() -> Duration {
        Duration::from_mins(59)
    }

    /// A relay that keeps the recipient of each mail it takes, and stops for good at its kill.
    struct Relay {
        kill: KillAt,
        taken: Mutex<Vec<String>>,
        reached: AtomicBool,
    }

    impl Relay {
        async fn stop(&self) {
            self.reached.store(true, Ordering::SeqCst);
            std::future::pending::<()>().await;
        }
    }

    impl Mailer for Arc<Relay> {
        async fn deliver(&self, _log: &Logger, message: Message) -> Result<(), mail_send::Error> {
            let sends = self.taken.lock().unwrap().len();
            if self.kill == KillAt::Send(sends) {
                self.stop().await;
            }
            self.taken.lock().unwrap().push(message.to_email);
            if self.kill == KillAt::Taken(sends) {
                self.stop().await;
            }
            Ok(())
        }
    }

    /// How a [`Mailbox`] answers a send.
    enum Answer {
        Fail(mail_send::Error),
        /// Succeed after this long.
        Slow(Duration),
        /// Run this, then succeed.
        During(Box<dyn FnOnce() + Send>),
    }

    /// Keeps each recipient a send was asked for, and when, and answers each send with the next
    /// of its answers, or success once they run out.
    struct Mailbox {
        sent: Mutex<Vec<(String, Instant)>>,
        answers: Mutex<VecDeque<Answer>>,
    }

    impl Mailbox {
        fn new<const N: usize>(answers: [Answer; N]) -> Arc<Self> {
            Arc::new(Self {
                sent: Mutex::new(Vec::new()),
                answers: Mutex::new(answers.into()),
            })
        }

        fn sent(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|(email, _)| email.clone())
                .collect()
        }

        /// Wait until `count` sends have begun, for at most a few hours of the paused clock.
        async fn until_sent(&self, count: usize) {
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
        fn times(&self, started: Instant) -> Vec<(String, Duration)> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|(email, at)| (email.clone(), *at - started))
                .collect()
        }
    }

    impl Mailer for Arc<Mailbox> {
        async fn deliver(&self, _log: &Logger, message: Message) -> Result<(), mail_send::Error> {
            self.sent
                .lock()
                .unwrap()
                .push((message.to_email, Instant::now()));
            let answer = self.answers.lock().unwrap().pop_front();
            match answer {
                None => Ok(()),
                Some(Answer::Fail(failure)) => Err(failure),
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

    /// A database in a file, so the task's read pool sees what the writer commits, with one
    /// project whose alerts every user sees.
    struct Harness {
        /// Holds the database, so removing it removes the WAL files too, whatever closes last.
        _dir: tempfile::TempDir,
        path: String,
        connection: Arc<tokio::sync::Mutex<DbConnection>>,
        reader: Pool<ConnectionManager<DbConnection>>,
        organization: OrganizationId,
        dims: Dims,
    }

    struct Dims {
        project: ProjectId,
        branch: BranchIds,
        head: HeadId,
        version: VersionId,
        testbed: TestbedId,
        measure: MeasureId,
        benchmark: BenchmarkId,
        threshold: ThresholdId,
        model: ModelId,
    }

    impl Harness {
        fn new() -> Self {
            let dir = tempfile::TempDir::new().unwrap();
            let path = dir.path().join("digests.db").to_str().unwrap().to_owned();
            test_db::copy_template_to(&path).unwrap();
            let mut conn = DbConnection::establish(&path).unwrap();
            conn.batch_execute("PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON;")
                .unwrap();
            conn.batch_execute("PRAGMA journal_mode = WAL").unwrap();
            test_db::no_sync(&mut conn).unwrap();
            run_migrations(&mut conn).unwrap();
            let base = create_base_entities(&mut conn);
            let project = base.project_id;
            let branch =
                create_branch_with_head(&mut conn, project, &uuid(), "main", "main", &uuid());
            let testbed = create_testbed(&mut conn, project, &uuid(), "localhost", "localhost");
            let measure = create_measure(&mut conn, project, &uuid(), "Latency", "latency");
            let threshold = create_threshold(
                &mut conn,
                project,
                branch.branch_id,
                testbed,
                measure,
                &uuid(),
            );
            let dims = Dims {
                project,
                branch,
                head: branch.head_id,
                version: create_version(&mut conn, project, &uuid(), 0, None),
                testbed,
                measure,
                benchmark: create_benchmark(&mut conn, project, &uuid(), "bench", "bench"),
                threshold,
                model: create_model(&mut conn, threshold, &uuid(), 0),
            };
            let reader = Pool::builder()
                .max_size(2)
                .build(ConnectionManager::new(&path))
                .unwrap();
            Self {
                _dir: dir,
                path,
                connection: Arc::new(tokio::sync::Mutex::new(conn)),
                reader,
                organization: base.organization_id,
                dims,
            }
        }

        fn database(&self) -> Database {
            Database::new(
                self.path.clone().into(),
                5000,
                self.reader.clone(),
                self.reader.clone(),
                Arc::clone(&self.connection),
            )
        }

        fn sender(&self, mailbox: &Arc<Mailbox>, start: DateTime) -> Sender<Arc<Mailbox>> {
            self.sender_with(Arc::clone(mailbox), start)
        }

        fn sender_with<M>(&self, mailer: M, start: DateTime) -> Sender<M> {
            Sender {
                connection: Arc::clone(&self.connection),
                reader: self.reader.clone(),
                clock: clock(start),
                console_url: console_url(),
                token_key: token_key(),
                mailer,
            }
        }

        /// A sender with a writer and readers of its own on the same database, as a restarted
        /// server has.
        fn restarted(&self, mailbox: &Arc<Mailbox>, start: DateTime) -> Sender<Arc<Mailbox>> {
            let mut conn = DbConnection::establish(&self.path).unwrap();
            conn.batch_execute(
                "PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA synchronous = OFF;",
            )
            .unwrap();
            Sender {
                connection: Arc::new(tokio::sync::Mutex::new(conn)),
                reader: Pool::builder()
                    .max_size(2)
                    .build(ConnectionManager::new(&self.path))
                    .unwrap(),
                ..self.sender(mailbox, start)
            }
        }

        /// Wake once, at `now`.
        async fn wake(&self, mailbox: &Arc<Mailbox>, now: DateTime) {
            self.sender(mailbox, now)
                .wake(&discard(), &CancellationToken::new())
                .await;
        }

        /// Wake once, at the wake of a user due at 14:00 UTC, in a task of its own.
        fn spawn_wake(
            &self,
            mailbox: &Arc<Mailbox>,
            shutdown: &CancellationToken,
        ) -> JoinHandle<()> {
            let sender = self.sender(mailbox, wake());
            let shutdown = shutdown.clone();
            tokio::spawn(async move { sender.wake(&discard(), &shutdown).await })
        }

        /// A member of the project's organization with a verified email who gets the digest at
        /// `hour` UTC, last sent the day before, and their email.
        fn user(&self, hour: u8) -> (UserId, String) {
            let uuid = UserUuid::new();
            let email = format!("{uuid}@example.com");
            let mut conn = self.connection.try_lock().unwrap();
            diesel::insert_into(schema::user::table)
                .values((
                    schema::user::uuid.eq(uuid),
                    schema::user::name.eq("User"),
                    schema::user::slug.eq(uuid.to_string()),
                    schema::user::email.eq(&email),
                    schema::user::email_verified.eq(DateTime::TEST),
                    schema::user::time_zone.eq("UTC".parse::<TimeZone>().unwrap()),
                    schema::user::digest.eq(AlertDigest::Daily),
                    schema::user::digest_hour.eq(Hour::try_from(hour).unwrap()),
                    schema::user::digest_through.eq(at(14, u32::from(hour) - 1, 0)),
                    schema::user::usage_alert.eq(UsageAlert::Immediate),
                    schema::user::admin.eq(false),
                    schema::user::locked.eq(false),
                    schema::user::created.eq(DateTime::TEST),
                    schema::user::modified.eq(DateTime::TEST),
                ))
                .execute(&mut *conn)
                .unwrap();
            let user = diesel::select(last_insert_rowid())
                .get_result(&mut *conn)
                .unwrap();
            diesel::insert_into(schema::organization_role::table)
                .values((
                    schema::organization_role::user_id.eq(user),
                    schema::organization_role::organization_id.eq(self.organization),
                    schema::organization_role::role.eq("leader"),
                    schema::organization_role::created.eq(DateTime::TEST),
                    schema::organization_role::modified.eq(DateTime::TEST),
                ))
                .execute(&mut *conn)
                .unwrap();
            (user, email)
        }

        /// An active alert created at `created`, in a report of its own.
        fn alert(&self, created: DateTime) {
            let mut conn = self.connection.try_lock().unwrap();
            let conn = &mut *conn;
            let Dims {
                project,
                head,
                version,
                branch: _,
                testbed,
                measure,
                benchmark,
                threshold,
                model,
            } = self.dims;
            let report = create_report(conn, &uuid(), project, head, version, testbed);
            let report_benchmark = create_report_benchmark(conn, &uuid(), report, 0, benchmark);
            let metric = create_metric(conn, &uuid(), report_benchmark, measure, 30.0);
            diesel::insert_into(schema::boundary::table)
                .values((
                    schema::boundary::uuid.eq(uuid()),
                    schema::boundary::metric_id.eq(metric),
                    schema::boundary::threshold_id.eq(threshold),
                    schema::boundary::model_id.eq(model),
                    schema::boundary::upper_limit.eq(Some(10.0)),
                ))
                .execute(conn)
                .unwrap();
            let boundary: BoundaryId = diesel::select(last_insert_rowid())
                .get_result(conn)
                .unwrap();
            diesel::insert_into(schema::alert::table)
                .values((
                    schema::alert::uuid.eq(uuid()),
                    schema::alert::project_id.eq(project),
                    schema::alert::report_id.eq(report),
                    schema::alert::threshold_id.eq(threshold),
                    schema::alert::boundary_id.eq(boundary),
                    schema::alert::boundary_limit.eq(BoundaryLimit::Upper),
                    schema::alert::status.eq(AlertStatus::Active),
                    schema::alert::created.eq(created),
                    schema::alert::modified.eq(created),
                ))
                .execute(conn)
                .unwrap();
        }

        /// A changepoint that a scan at `confirmed` confirms, at a version of its own.
        fn changepoint(&self, confirmed: DateTime) {
            let mut conn = self.connection.try_lock().unwrap();
            let conn = &mut *conn;
            let fixture = create_changepoint_fixture(conn, self.dims.project, self.dims.branch, 1);
            InsertChangepoint::confirmed(
                conn,
                fixture.line,
                fixture.version_id,
                fixture.threshold_id,
                fixture.model_id,
                scanned(&MEASURED_STEP),
                confirmed,
            )
            .unwrap();
        }

        fn mark(&self, user: UserId) -> DateTime {
            schema::user::table
                .filter(schema::user::id.eq(user))
                .select(schema::user::digest_through)
                .first(&mut *self.connection.try_lock().unwrap())
                .unwrap()
        }

        fn set_mark(&self, user: UserId, mark: DateTime) {
            diesel::update(schema::user::table.filter(schema::user::id.eq(user)))
                .set(schema::user::digest_through.eq(mark))
                .execute(&mut *self.connection.try_lock().unwrap())
                .unwrap();
        }
    }

    /// How long `stopping` takes to finish, for at most a minute of the paused clock.
    async fn stop_time(stopping: impl Future<Output = ()>) -> Duration {
        let started = Instant::now();
        tokio::time::timeout(Duration::from_mins(1), stopping)
            .await
            .expect("The task did not stop");
        started.elapsed()
    }

    async fn joined(task: JoinHandle<()>) {
        task.await.unwrap();
    }

    /// A clock that reads `start` when made and moves with tokio's clock, paused or not.
    fn clock(start: DateTime) -> Clock {
        let made = Instant::now();
        Clock::Custom(Arc::new(move || {
            let elapsed = i64::try_from(made.elapsed().as_secs()).unwrap();
            DateTime::try_from(start.timestamp() + elapsed).unwrap()
        }))
    }

    /// The wake of a user due at 14:00 UTC.
    fn wake() -> DateTime {
        at(15, 14, 0)
    }

    /// The start of that user's window: the end of the day before's.
    fn start() -> DateTime {
        at(14, 13, 0)
    }

    fn end() -> DateTime {
        at(15, 13, 0)
    }

    fn at(day: u32, hour: u32, minute: u32) -> DateTime {
        chrono::NaiveDate::from_ymd_opt(2027, 1, day)
            .and_then(|date| date.and_hms_opt(hour, minute, 0))
            .unwrap()
            .and_utc()
            .into()
    }

    fn reply(code: u16) -> mail_send::Error {
        mail_send::Error::UnexpectedReply(smtp_proto::Response {
            code,
            esc: [0, 0, 0],
            message: format!("{code} reply"),
        })
    }

    fn io() -> mail_send::Error {
        mail_send::Error::Io(std::io::ErrorKind::ConnectionReset.into())
    }

    fn tls() -> mail_send::Error {
        mail_send::Error::Tls(Box::new(tokio_rustls::rustls::Error::General(
            "handshake failed".to_owned(),
        )))
    }

    fn authentication() -> mail_send::Error {
        mail_send::Error::AuthenticationFailed(smtp_proto::Response {
            code: 535,
            esc: [5, 7, 8],
            message: "Authentication credentials invalid".to_owned(),
        })
    }

    fn console_url() -> url::Url {
        "https://bencher.example".parse().unwrap()
    }

    fn token_key() -> TokenKey {
        TokenKey::new("https://bencher.example/".to_owned(), &DEFAULT_SECRET_KEY).unwrap()
    }

    fn uuid() -> String {
        UserUuid::new().to_string()
    }

    fn discard() -> Logger {
        Logger::root(slog::Discard, slog::o!())
    }
}
