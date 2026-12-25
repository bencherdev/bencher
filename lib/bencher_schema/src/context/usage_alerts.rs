use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use bencher_json::Clock;
use bencher_token::TokenKey;
use diesel::r2d2::{ConnectionManager, Pool};
use slog::Logger;
use tokio::{sync::Notify, task::JoinHandle, time::Instant};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::{
    Database, DbConnection, Messenger,
    email_task::{Mailer, Sent, read_conn},
    messenger::SendError,
    with_grace,
};
use crate::model::organization::usage_alert::{QueuedEmail, UsageAlertEmail, UsageAlertEmailId};

/// How long the task waits after a pass that left an email before it tries again.
const RETRY: Duration = Duration::from_mins(5);

/// Owns the task that sends each usage alert to the Leaders of its organization.
/// A server without SMTP runs no task and records no usage alert.
#[derive(Clone)]
pub struct UsageAlerts {
    wake: Arc<Notify>,
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl UsageAlerts {
    /// No task, for a server without SMTP.
    pub fn none() -> Self {
        Self {
            wake: Arc::new(Notify::new()),
            task: Arc::new(Mutex::new(None)),
        }
    }

    /// Start the task, which sends the emails still to send at its start, at each wake, and every
    /// [`RETRY`] while some remain, until `shutdown`.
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
            after: None,
            waits: HashMap::new(),
            sent: HashSet::new(),
        };
        Self::start(log, sender, shutdown)
    }

    fn start<M: Mailer + Send + Sync + 'static>(
        log: Logger,
        sender: Sender<M>,
        shutdown: CancellationToken,
    ) -> Self {
        let wake = Arc::new(Notify::new());
        let task = tokio::spawn(run(sender, Arc::clone(&wake), shutdown, log));
        Self {
            wake,
            task: Arc::new(Mutex::new(Some(task))),
        }
    }

    /// Wake the task for an alert that just committed, without waiting on it. Wakes before the task
    /// next waits are 1 wake.
    pub fn wake(&self) {
        self.wake.notify_one();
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
            slog::error!(log, "Usage alert task failed: {e}");
        }
    }
}

async fn run<M: Mailer>(
    mut sender: Sender<M>,
    wake: Arc<Notify>,
    shutdown: CancellationToken,
    log: Logger,
) {
    loop {
        let remain = sender.pass(&log, &shutdown).await;
        let next = async {
            if remain {
                // Whether the wake or the end of the wait came first, a pass is next.
                _ = tokio::time::timeout(RETRY, wake.notified()).await;
            } else {
                wake.notified().await;
            }
        };
        if shutdown.run_until_cancelled(next).await.is_none() {
            return;
        }
    }
}

/// What the task sends the emails with, and what it holds from one pass to the next. An email's id
/// is never given again, so an id held here never names another email.
struct Sender<M> {
    connection: Arc<tokio::sync::Mutex<DbConnection>>,
    reader: Pool<ConnectionManager<DbConnection>>,
    clock: Clock,
    console_url: Url,
    token_key: TokenKey,
    mailer: M,
    /// The email that ended the last pass early. The next pass starts after it and comes to it
    /// last, so an email that always ends the pass never holds the others.
    after: Option<UsageAlertEmailId>,
    /// The emails whose last send broke off, which the passes leave alone for a while.
    waits: HashMap<UsageAlertEmailId, Wait>,
    /// The emails whose send is settled and that could not be deleted, which are not sent again.
    sent: HashSet<UsageAlertEmailId>,
}

/// How long an email waits after a send that broke off, once it had begun. The server may have
/// taken that email and answered too late, so each such send of it waits twice as long as the last.
struct Wait {
    length: Duration,
    until: Instant,
}

impl<M: Mailer> Sender<M> {
    /// Take each email still to send in turn, 1 at a time, and return whether any may remain.
    /// Shutdown stops the pass before the next email and cuts every wait, but a send in progress
    /// has [`SHUTDOWN_GRACE`](super::SHUTDOWN_GRACE) more to finish and delete its
    /// email.
    async fn pass(&mut self, log: &Logger, shutdown: &CancellationToken) -> bool {
        let queued = {
            let Some(mut conn) = shutdown.run_until_cancelled(read_conn(&self.reader)).await else {
                return true;
            };
            QueuedEmail::all(&mut conn)
        };
        let mut queued = match queued {
            Ok(queued) => queued,
            Err(e) => {
                slog::error!(log, "Failed to read the usage alert emails to send"; "error" => %e);
                return true;
            },
        };
        let after = self.after.take();
        let first = queued.partition_point(|email| after.is_some_and(|after| email.id <= after));
        queued.rotate_left(first);

        let mut remain = false;
        for email in queued {
            match self.take(log, shutdown, email).await {
                Some(Sent::Settled) => {},
                Some(Sent::Keep) => remain = true,
                Some(Sent::Stop) => {
                    self.after = Some(email.id);
                    return true;
                },
                None => return true,
            }
        }
        remain
    }

    /// Send the email if its user still gets it, and delete it once it is settled. `None` when
    /// shutdown cut it.
    async fn take(
        &mut self,
        log: &Logger,
        shutdown: &CancellationToken,
        queued: QueuedEmail,
    ) -> Option<Sent> {
        if self.sent.contains(&queued.id) {
            return shutdown.run_until_cancelled(self.delete(log, queued)).await;
        }
        if queued.is_stale(self.clock.now()) {
            let dropped = shutdown.run_until_cancelled(self.delete(log, queued)).await;
            if let Some(Sent::Settled) = dropped {
                slog::error!(log, "Failed to send a usage alert for a day, so it is dropped"; "email" => %queued.id);
            }
            return dropped;
        }
        if let Some(wait) = self.waits.get(&queued.id)
            && Instant::now() < wait.until
        {
            return Some(Sent::Keep);
        }
        let email = {
            let mut conn = shutdown
                .run_until_cancelled(read_conn(&self.reader))
                .await?;
            UsageAlertEmail::read(&mut conn, queued)
        };
        let email = match email {
            Ok(Some(email)) => email,
            Ok(None) => return shutdown.run_until_cancelled(self.delete(log, queued)).await,
            Err(e) => {
                slog::error!(log, "Failed to read a usage alert to send"; "email" => %queued.id, "error" => %e);
                return Some(Sent::Keep);
            },
        };
        let sent = with_grace(shutdown, async {
            let sent = self.send(log, queued, email).await;
            if sent != Sent::Settled {
                return sent;
            }
            self.sent.insert(queued.id);
            self.delete(log, queued).await
        })
        .await;
        if sent.is_none() {
            slog::warn!(log, "Shutdown cut the send of a usage alert or its delete, so it may go out again at the next start"; "email" => %queued.id);
        }
        sent
    }

    /// Send the email, and say what its result does to it and to the rest of the pass.
    async fn send(&mut self, log: &Logger, queued: QueuedEmail, email: UsageAlertEmail) -> Sent {
        let user = email.user.uuid;
        let message = match email.message(&self.console_url, &self.token_key, self.clock.now()) {
            Ok(message) => message,
            Err(e) => {
                slog::error!(log, "Failed to write a usage alert, the next pass tries again"; "email" => %queued.id, "user" => %user, "error" => %e);
                return Sent::Keep;
            },
        };
        let Err(e) = self.mailer.deliver(log, message).await else {
            return Sent::Settled;
        };
        if broke_off(&e) {
            self.wait(queued);
        }
        let sent = Sent::from(&e);
        match sent {
            Sent::Settled => {
                slog::error!(log, "A usage alert was refused, so it is not sent again"; "email" => %queued.id, "user" => %user, "error" => %e);
            },
            Sent::Keep => {
                slog::warn!(log, "Failed to send a usage alert, the next pass tries again"; "email" => %queued.id, "user" => %user, "error" => %e);
            },
            Sent::Stop => {
                slog::error!(log, "Failed to send a usage alert, so the pass stops and the next one starts after it"; "email" => %queued.id, "user" => %user, "error" => %e);
            },
        }
        sent
    }

    /// Leave the email alone for [`RETRY`], or for twice its last wait.
    fn wait(&mut self, queued: QueuedEmail) {
        let length = self
            .waits
            .get(&queued.id)
            .map_or(RETRY, |wait| wait.length.saturating_mul(2));
        let until = Instant::now() + length;
        self.waits.insert(queued.id, Wait { length, until });
    }

    /// Delete an email that is not to be sent again. One that cannot be deleted stays for the next
    /// pass.
    async fn delete(&mut self, log: &Logger, queued: QueuedEmail) -> Sent {
        let deleted = queued.delete(&mut *self.connection.lock().await);
        if let Err(e) = deleted {
            slog::error!(log, "Failed to delete a usage alert email"; "email" => %queued.id, "error" => %e);
            return Sent::Keep;
        }
        self.sent.remove(&queued.id);
        self.waits.remove(&queued.id);
        Sent::Settled
    }
}

/// Whether the reply came too late or the connection broke, once the send had begun.
fn broke_off(failure: &SendError) -> bool {
    failure.began
        && matches!(
            failure.error,
            mail_send::Error::Timeout
                | mail_send::Error::Io(_)
                | mail_send::Error::Tls(_)
                // A connection that the server closes reads as this too.
                | mail_send::Error::UnparseableReply
        )
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{HashMap, HashSet},
        sync::Arc,
        time::Duration,
    };

    use bencher_json::{
        Clock, DateTime, OrganizationUuid, PlanLevel, UsageAlert, UserUuid,
        system::config::JsonSmtp,
    };
    use diesel::{
        Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
        connection::SimpleConnection as _,
        r2d2::{ConnectionManager, Pool},
    };
    use futures_concurrency::future::{Join as _, Race as _};
    use pretty_assertions::assert_eq;
    use slog::Logger;
    use tokio::{task::JoinHandle, time::Instant};
    use tokio_util::sync::CancellationToken;

    use super::{Mailer, RETRY, Sender, UsageAlerts};
    use crate::{
        context::{
            Database, DbConnection, Email, Message, Messenger, SHUTDOWN_GRACE,
            email_task::test::{
                Answer, Mailbox, authentication, clock, console_url, discard, io, joined, reply,
                stop_time, tls, token_key,
            },
            messenger::{Lines, Seen, SendError, SmtpServer},
        },
        macros::sql::last_insert_rowid,
        model::{
            organization::{
                OrganizationId,
                usage_alert::{BareMetalFacts, UsageAlertFacts, UsageAlertId, UsageFacts},
            },
            user::UserId,
        },
        run_migrations, schema, test_db,
    };

    // The task sends what a server left at its last stop, then each new alert at its wake, each
    // email once, to every Leader.
    // Kills: a task that waits for a wake or a retry at its start, one that finds a new alert only
    // at a retry, one that reads an empty queue every few minutes, and a settled email that stays.
    #[tokio::test(start_paused = true)]
    async fn the_start_and_each_wake_send_every_email_once() {
        let harness = Harness::new();
        let [(ada, _), (grace, _)] = harness.leaders();
        harness.alert(now());
        let mailbox = Mailbox::new([]);
        let shutdown = CancellationToken::new();
        let started = Instant::now();
        let alerts = harness.start(&mailbox, &shutdown);

        // With nothing left to send, the task waits for a wake alone.
        tokio::time::sleep(Duration::from_secs(1)).await;
        harness.alert(now());
        tokio::time::sleep(RETRY * 3 / 2).await;
        alerts.wake();
        mailbox.until_sent(4).await;
        tokio::time::sleep(RETRY * 2).await;
        let woken = Duration::from_secs(1) + RETRY * 3 / 2;
        assert_eq!(
            mailbox.times(started),
            [
                (ada.clone(), Duration::ZERO),
                (grace.clone(), Duration::ZERO),
                (ada, woken),
                (grace, woken),
            ]
        );
        assert_eq!(harness.emails(), 0);

        shutdown.cancel();
        assert_eq!(stop_time(alerts.drain(&discard())).await, Duration::ZERO);
    }

    // An alert that commits while a pass runs is not in that pass, and its wake starts the next.
    // Kills: a wake that is lost while the task does not wait for one.
    #[tokio::test(start_paused = true)]
    async fn an_alert_during_a_pass_goes_out_after_it() {
        let harness = Harness::new();
        let [(ada, _)] = harness.leaders();
        harness.alert(now());
        let mailbox = Mailbox::new([Answer::Slow(Duration::from_secs(2))]);
        let shutdown = CancellationToken::new();
        let started = Instant::now();
        let alerts = harness.start(&mailbox, &shutdown);
        mailbox.until_sent(1).await;
        harness.alert(now());
        alerts.wake();

        tokio::time::sleep(RETRY / 2).await;
        assert_eq!(
            mailbox.times(started),
            [(ada.clone(), Duration::ZERO), (ada, Duration::from_secs(2))]
        );
        assert_eq!(harness.emails(), 0);
        shutdown.cancel();
        alerts.drain(&discard()).await;
    }

    // A reply is about 1 person's email, so the pass goes on. A 5xx is final, and a 4xx is tried
    // again at the retry.
    // Kills: a pass that a reply ends, a refused email that is sent again, and one that is lost.
    #[tokio::test(start_paused = true)]
    async fn a_reply_touches_only_its_own_email() {
        for (code, again) in [(550, false), (451, true)] {
            let harness = Harness::new();
            let [(ada, _), (grace, _), (mary, _)] = harness.leaders();
            harness.alert(now());
            let mailbox =
                Mailbox::new([Answer::During(Box::new(|| {})), Answer::Fail(reply(code))]);
            let shutdown = CancellationToken::new();
            let started = Instant::now();
            let alerts = harness.start(&mailbox, &shutdown);

            tokio::time::sleep(RETRY / 2).await;
            assert_eq!(harness.emails(), i64::from(again), "{code}");
            tokio::time::sleep(RETRY * 2).await;
            let mut sent = vec![
                (ada, Duration::ZERO),
                (grace.clone(), Duration::ZERO),
                (mary, Duration::ZERO),
            ];
            sent.extend(again.then_some((grace, RETRY)));
            assert_eq!(mailbox.times(started), sent, "{code}");
            assert_eq!(harness.emails(), 0, "{code}");
            shutdown.cancel();
            alerts.drain(&discard()).await;
        }
    }

    // While the mail server is down, each pass ends at its first send, and once it returns, every
    // email goes out.
    // Kills: a pass that tries every email against a dead server, a failure that deletes its email,
    // and a wait that grows or ends.
    #[tokio::test(start_paused = true)]
    async fn a_dead_mail_server_loses_nothing() {
        let harness = Harness::new();
        let [(ada, _), (grace, _), (mary, _)] = harness.leaders();
        harness.alert(now());
        let failures = [io(), tls(), mail_send::Error::Timeout, authentication()];
        let mailbox = Mailbox::new(failures.map(Answer::Fail));
        let shutdown = CancellationToken::new();
        let started = Instant::now();
        let alerts = harness.start(&mailbox, &shutdown);

        tokio::time::sleep(RETRY * 7 / 2).await;
        assert_eq!(harness.emails(), 3);
        tokio::time::sleep(RETRY * 2).await;
        assert_eq!(
            mailbox.times(started),
            [
                (ada.clone(), Duration::ZERO),
                (grace.clone(), RETRY),
                (mary.clone(), RETRY * 2),
                (ada.clone(), RETRY * 3),
                (grace, RETRY * 4),
                (mary, RETRY * 4),
                (ada, RETRY * 4),
            ]
        );
        assert_eq!(harness.emails(), 0);
        shutdown.cancel();
        alerts.drain(&discard()).await;
    }

    // Wherever the address that always times out is in the queue, the others have their email of
    // each alert by the pass after the first.
    // Kills: a pass that starts at the same email each time, and one that starts after it and
    // leaves out the emails before it.
    #[tokio::test(start_paused = true)]
    async fn an_address_that_always_times_out_holds_no_other() {
        for stuck in 0..3 {
            let harness = Harness::new();
            let leaders: [(String, UserId); 3] = harness.leaders();
            harness.alert(now());
            let (address, _) = leaders[stuck].clone();
            let mailbox = Arc::new(Stuck {
                address: address.clone(),
                mailbox: Mailbox::new([]),
            });
            let shutdown = CancellationToken::new();
            let alerts = UsageAlerts::start(
                discard(),
                harness.sender(Arc::clone(&mailbox)),
                shutdown.clone(),
            );
            let others = |alerts: usize| {
                let mut others = leaders
                    .iter()
                    .map(|(email, _)| email.clone())
                    .filter(|email| *email != address)
                    .flat_map(|email| std::iter::repeat_n(email, alerts))
                    .collect::<Vec<_>>();
                others.sort();
                others
            };
            let received = || {
                let mut received = mailbox.mailbox.sent();
                received.sort();
                received
            };

            tokio::time::sleep(RETRY * 3 / 2).await;
            assert_eq!(received(), others(1), "{stuck}");
            // The task has tried it again, and waits for the next retry.
            tokio::time::sleep(RETRY * 2).await;
            assert_eq!(harness.emails(), 1, "{stuck}");

            harness.alert(now());
            alerts.wake();
            tokio::time::sleep(RETRY * 3 / 2).await;
            assert_eq!(received(), others(2), "{stuck}");
            shutdown.cancel();
            alerts.drain(&discard()).await;
        }
    }

    // An email whose send always breaks off waits twice as long each time, so a server that takes
    // it and answers too late has few copies of it in the day until it is dropped.
    // Kills: a wait that stays the same, starts at another length, or outlives the day.
    #[tokio::test(start_paused = true)]
    async fn a_send_that_breaks_off_doubles_its_wait() {
        for failure in [
            || mail_send::Error::Timeout,
            || io(),
            || mail_send::Error::UnparseableReply,
        ] {
            let harness = Harness::new();
            let [(ada, _)] = harness.leaders();
            harness.alert(now());
            let mailbox = Mailbox::new([(); 20].map(|()| Answer::Break(failure())));
            let shutdown = CancellationToken::new();
            let started = Instant::now();
            let alerts = harness.start(&mailbox, &shutdown);
            tokio::time::sleep(Duration::from_hours(24)).await;
            assert_eq!(harness.emails(), 1);
            tokio::time::sleep(Duration::from_hours(1)).await;
            assert_eq!(harness.emails(), 0);

            let sends = [0, 5, 15, 35, 75, 155, 315, 635, 1_275]
                .map(|minutes| (ada.clone(), Duration::from_mins(minutes)));
            assert_eq!(mailbox.times(started), sends, "{}", failure());
            shutdown.cancel();
            alerts.drain(&discard()).await;
        }
    }

    // While 1 email waits longer, every other keeps its retry of 5 minutes and is sent at each
    // wake, and shutdown does not wait for it.
    // Kills: a wait of 1 email that every email takes, one that a wake ends, and one that holds the
    // task.
    #[tokio::test(start_paused = true)]
    async fn an_email_that_waits_holds_nothing_else() {
        let harness = Harness::new();
        let [(ada, _), (grace, _)] = harness.leaders();
        harness.alert(now());
        let mailbox = Mailbox::new([
            Answer::Break(mail_send::Error::Timeout),
            Answer::Fail(reply(451)),
            Answer::Break(mail_send::Error::Timeout),
            Answer::Fail(reply(451)),
        ]);
        let shutdown = CancellationToken::new();
        let started = Instant::now();
        let alerts = harness.start(&mailbox, &shutdown);
        // Ada's email waits from the retry at 5 minutes to the one at 15.
        tokio::time::sleep(RETRY * 5 / 2).await;
        assert_eq!(
            mailbox.times(started),
            [
                (ada.clone(), Duration::ZERO),
                (grace.clone(), RETRY),
                (ada.clone(), RETRY),
                (grace.clone(), RETRY * 2),
            ]
        );
        harness.alert(now());
        alerts.wake();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let woken = RETRY * 5 / 2;
        assert_eq!(
            mailbox.times(started)[4..],
            [(grace.clone(), woken), (ada.clone(), woken), (grace, woken),]
        );
        assert_eq!(harness.emails(), 1);

        shutdown.cancel();
        assert_eq!(stop_time(alerts.drain(&discard())).await, Duration::ZERO);
        assert_eq!(mailbox.sent().len(), 7);
    }

    // A pass skips each email that waits and goes on to the rest.
    // Kills: an email that waits and ends the pass.
    #[tokio::test(start_paused = true)]
    async fn a_new_alert_goes_out_past_2_emails_that_wait() {
        let harness = Harness::new();
        let [(ada, _), (grace, _)] = harness.leaders();
        harness.alert(now());
        let mailbox = Mailbox::new([(); 6].map(|()| Answer::Break(mail_send::Error::Timeout)));
        let shutdown = CancellationToken::new();
        let started = Instant::now();
        let alerts = harness.start(&mailbox, &shutdown);
        // The third send of each has it wait until 40 minutes and until 45.
        let woken = RETRY * 13 / 2;
        tokio::time::sleep(woken).await;
        harness.alert(now());
        alerts.wake();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(
            mailbox.times(started),
            [
                (ada.clone(), Duration::ZERO),
                (grace.clone(), RETRY),
                (ada.clone(), RETRY * 2),
                (grace.clone(), RETRY * 3),
                (ada.clone(), RETRY * 4),
                (grace.clone(), RETRY * 5),
                (ada, woken),
                (grace, woken),
            ]
        );
        assert_eq!(harness.emails(), 2);
        shutdown.cancel();
        alerts.drain(&discard()).await;
    }

    // While no send begins, as when the mail server is down, the same email is tried every 5
    // minutes.
    // Kills: a wait that grows with a failure that sent nothing.
    #[tokio::test(start_paused = true)]
    async fn a_send_that_never_begins_keeps_the_retry() {
        for failure in [|| mail_send::Error::Timeout, || io(), || tls()] {
            let harness = Harness::new();
            let [(ada, _)] = harness.leaders();
            harness.alert(now());
            let mailbox = Mailbox::new([(); 4].map(|()| Answer::Fail(failure())));
            let shutdown = CancellationToken::new();
            let started = Instant::now();
            let alerts = harness.start(&mailbox, &shutdown);
            tokio::time::sleep(RETRY * 9 / 2).await;
            let sends = [0, 1, 2, 3, 4].map(|retries| (ada.clone(), RETRY * retries));
            assert_eq!(mailbox.times(started), sends, "{}", failure());
            assert_eq!(harness.emails(), 0);
            shutdown.cancel();
            alerts.drain(&discard()).await;
        }
    }

    // A Leader who turns usage alerts off, loses the role, is locked, or has their email no longer
    // verified, and the Leaders of an organization that is deleted, get nothing, even when that
    // happens during the send before theirs.
    // Kills: an email sent on the word of its row, and one asked about only at the start of a pass.
    #[tokio::test(start_paused = true)]
    async fn a_leader_who_no_longer_gets_alerts_gets_no_email() {
        for change in [
            "UPDATE user SET usage_alert = 1 WHERE id = {user}",
            "UPDATE user SET locked = 1 WHERE id = {user}",
            "UPDATE user SET email_verified = NULL WHERE id = {user}",
            "DELETE FROM organization_role WHERE user_id = {user}",
            "UPDATE organization SET deleted = 1 WHERE id = {organization}",
            "DELETE FROM organization WHERE id = {organization}",
            "DELETE FROM usage_alert_email WHERE user_id = {user}",
        ] {
            let harness = Harness::new();
            let [(ada, _), (_, grace)] = harness.leaders();
            harness.alert(now());
            let sql = change
                .replace("{user}", &grace.to_string())
                .replace("{organization}", &harness.organization.to_string());
            let path = harness.path.clone();
            let mailbox = Mailbox::new([Answer::During(Box::new(move || {
                let mut conn = DbConnection::establish(&path).unwrap();
                conn.batch_execute("PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON;")
                    .unwrap();
                conn.batch_execute(&sql).unwrap();
            }))]);

            assert!(!harness.pass(&mailbox).await, "{change}");
            assert_eq!(mailbox.sent(), [ada], "{change}");
            assert_eq!(harness.emails(), 0, "{change}");
        }
    }

    // An email goes out until its alert is a day old, and is then dropped with an error in the log.
    // Kills: an email that is tried for good, one dropped in silence, and one dropped at the day.
    #[tokio::test(start_paused = true)]
    async fn an_email_is_dropped_after_a_day() {
        const DAY: i64 = 24 * 60 * 60;
        for (age, sends) in [(DAY, true), (DAY + 1, false)] {
            let harness = Harness::new();
            let [(ada, _)] = harness.leaders();
            harness.alert(DateTime::try_from(now().timestamp() - age).unwrap());
            let mailbox = Mailbox::new([]);
            let lines = Lines::default();

            let mut sender = harness.sender(Arc::clone(&mailbox));
            let remain = sender
                .pass(&logger(&lines), &CancellationToken::new())
                .await;
            assert!(!remain, "{age}");
            assert_eq!(mailbox.sent(), sends.then_some(ada).as_slice(), "{age}");
            assert_eq!(harness.emails(), 0, "{age}");
            let dropped = lines
                .logged()
                .iter()
                .filter(|line| line.contains("so it is dropped"))
                .count();
            assert_eq!(dropped, usize::from(!sends), "{age}");
        }
    }

    // An email whose facts cannot be read holds no other, and is dropped after a day too.
    // Kills: an age that is read with the facts, and a pass that such an email ends.
    #[tokio::test(start_paused = true)]
    async fn an_unreadable_alert_holds_no_other() {
        let harness = Harness::new();
        let [(ada, _)] = harness.leaders();
        let unreadable = harness.alert(now());
        harness.alert(now());
        diesel::update(schema::usage_alert::table.filter(schema::usage_alert::id.eq(unreadable)))
            .set(schema::usage_alert::facts.eq(format!("{{\"level\": {USED}}}")))
            .execute(&mut *harness.connection.try_lock().unwrap())
            .unwrap();
        let mailbox = Mailbox::new([]);
        let lines = Lines::default();
        let mut sender = harness.sender(Arc::clone(&mailbox));

        let shutdown = CancellationToken::new();
        assert!(sender.pass(&logger(&lines), &shutdown).await);
        assert_eq!(mailbox.sent(), std::slice::from_ref(&ada));
        assert_eq!(harness.emails(), 1);
        tokio::time::advance(Duration::from_hours(25)).await;
        assert!(!sender.pass(&logger(&lines), &shutdown).await);
        assert_eq!(mailbox.sent(), [ada]);
        assert_eq!(harness.emails(), 0);
        assert_no_figure(&lines);
    }

    // An email that went out and could not be deleted is not sent again by the same server, which
    // deletes it once it can.
    // Kills: a send every few minutes for as long as the database refuses the delete.
    #[tokio::test(start_paused = true)]
    async fn an_email_that_cannot_be_deleted_is_not_sent_again() {
        let harness = Harness::new();
        let [(ada, _)] = harness.leaders();
        harness.alert(now());
        harness.sql(
            "CREATE TRIGGER fail BEFORE DELETE ON usage_alert_email
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END",
        );
        let mailbox = Mailbox::new([]);
        let mut sender = harness.sender(Arc::clone(&mailbox));
        let shutdown = CancellationToken::new();
        for _ in 0..3 {
            assert!(sender.pass(&discard(), &shutdown).await);
        }
        harness.sql("DROP TRIGGER fail");
        assert!(!sender.pass(&discard(), &shutdown).await);
        assert_eq!(mailbox.sent(), [ada]);
        assert_eq!(harness.emails(), 0);
    }

    // An email that cannot be written is not sent, and stays for the next pass.
    #[tokio::test(start_paused = true)]
    async fn a_failed_message_keeps_its_email() {
        let harness = Harness::new();
        let [_] = harness.leaders();
        harness.alert(now());
        let mailbox = Mailbox::new([]);
        let mut sender = harness.sender(Arc::clone(&mailbox));
        sender.token_key.encoding = jsonwebtoken::EncodingKey::from_ed_der(&[]);

        assert!(sender.pass(&discard(), &CancellationToken::new()).await);
        assert_eq!(mailbox.sent(), Vec::<String>::new());
        assert_eq!(harness.emails(), 1);
    }

    // Kills: a read connection or the writer held during a send.
    #[tokio::test(start_paused = true)]
    async fn a_send_holds_no_database_connection() {
        let harness = Harness::new();
        let [(ada, _)] = harness.leaders();
        harness.alert(now());
        let reader = harness.reader.clone();
        let writer = Arc::clone(&harness.connection);
        let mailbox = Mailbox::new([Answer::During(Box::new(move || {
            let pool = reader.state();
            assert_eq!(pool.idle_connections, pool.connections);
            drop(writer.try_lock().unwrap());
        }))]);
        harness.pass(&mailbox).await;
        assert_eq!(mailbox.sent(), [ada]);
    }

    // A sign-in code asked for during a pass waits for the send in progress alone, and goes out
    // before the rest of the pass, on the mail connection they share.
    // Kills: a pass that holds the mail connection from its first send to its last.
    #[tokio::test]
    async fn a_code_goes_out_between_2_sends_of_a_pass() {
        const CODE: &str = "code@example.com";
        let harness = Harness::new();
        let [(ada, _), (grace, _), (mary, _)] = harness.leaders();
        harness.alert(now());
        let (server, mut seen) = SmtpServer::bind().await;
        let email = server.email();
        let mut sender = harness.sender(email.clone());
        let log = discard();
        let shutdown = CancellationToken::new();
        let sends = async {
            let code = Box::pin(email.send_and_wait(
                &log,
                Message {
                    to_name: None,
                    to_email: CODE.to_owned(),
                    subject: None,
                    list_unsubscribe: None,
                    body: None,
                },
            ));
            // The pass is in its first send when the code asks for the connection.
            let pass = Box::pin(sender.pass(&log, &shutdown));
            let (remain, code) = (pass, code).join().await;
            assert!(!remain);
            code.unwrap();
        };
        (server.serve(), sends).race().await;
        drop(server);

        for to in [ada, CODE.to_owned(), grace, mary] {
            assert_eq!(seen.recv().await, Some(Seen::Delivered(to)));
        }
        assert_eq!(seen.recv().await, None);
    }

    // No log line of a pass holds a figure of the usage or a price, however its sends end.
    #[tokio::test(start_paused = true)]
    async fn the_log_holds_no_figure() {
        let harness = Harness::new();
        let [(ada, _), _, _, _] = harness.leaders();
        harness.alert(now());
        let lines = Lines::default();
        let log = logger(&lines);
        // A real sender, whose every send fails, then each way that a reply or a connection fails.
        let mut sender = harness.sender(smtp());
        assert!(sender.pass(&log, &CancellationToken::new()).await);
        let mailbox = Mailbox::new([
            Answer::Fail(reply(550)),
            Answer::Fail(reply(451)),
            Answer::Fail(io()),
        ]);
        let mut sender = harness.sender(Arc::clone(&mailbox));
        assert!(sender.pass(&log, &CancellationToken::new()).await);

        let logged = lines.logged();
        assert!(logged.iter().any(|line| line.contains(&ada)), "{logged:?}");
        for message in ["was refused", "tries again", "the pass stops"] {
            assert!(
                logged.iter().any(|line| line.contains(message)),
                "{message} {logged:?}"
            );
        }
        assert_no_figure(&lines);
    }

    // A kill before the relay takes an email loses nothing: a new task sends it at its start.
    // Kills: an email deleted before its send.
    #[tokio::test(start_paused = true)]
    async fn a_kill_before_a_send_sends_every_email_at_the_start() {
        assert_eq!(
            kill_at(KillAt::Read).await,
            Killed {
                taken: vec![],
                left: 2,
                sent: vec!["A", "B"],
            }
        );
    }

    // A kill after the relay takes an email and before its delete sends that email again, and only
    // that one. Kills: an email deleted before its send ends, and every email deleted after the
    // pass.
    #[tokio::test(start_paused = true)]
    async fn a_kill_after_a_send_and_before_its_delete_sends_it_again() {
        for (kill, taken, left, sent) in [
            (KillAt::Send(0), vec!["A"], 2, vec!["A", "B"]),
            (KillAt::Delete, vec!["A"], 2, vec!["A", "B"]),
            (KillAt::Send(1), vec!["A", "B"], 1, vec!["B"]),
        ] {
            assert_eq!(
                kill_at(kill).await,
                Killed { taken, left, sent },
                "{kill:?}"
            );
        }
    }

    // A kill after the deletes sends nothing again.
    #[tokio::test(start_paused = true)]
    async fn a_kill_after_a_whole_pass_sends_nothing_again() {
        assert_eq!(
            kill_at(KillAt::Waiting).await,
            Killed {
                taken: vec!["A", "B"],
                left: 0,
                sent: vec![],
            }
        );
    }

    // A send in progress at shutdown finishes and deletes its email, the drain waits for it, and
    // the next email stays for the next start.
    #[tokio::test(start_paused = true)]
    async fn shutdown_lets_a_send_in_progress_finish() {
        let harness = Harness::new();
        let [(ada, _), _] = harness.leaders();
        harness.alert(now());
        let mailbox = Mailbox::new([Answer::Slow(Duration::from_secs(2))]);
        let shutdown = CancellationToken::new();
        let alerts = harness.start(&mailbox, &shutdown);
        mailbox.until_sent(1).await;

        shutdown.cancel();
        stop_time(alerts.drain(&discard())).await;
        assert_eq!(mailbox.sent(), [ada]);
        assert_eq!(harness.emails(), 1);
    }

    // Shutdown cuts a send, and the wait of its delete for the writer, at 1 grace for both, and the
    // email stays for the next start.
    #[tokio::test(start_paused = true)]
    async fn shutdown_cuts_a_send_and_its_delete_at_the_grace() {
        for (slow, held) in [
            (Duration::from_secs(30), false),
            (SHUTDOWN_GRACE * 2 / 3, true),
        ] {
            let harness = Harness::new();
            let [_] = harness.leaders();
            harness.alert(now());
            let mailbox = Mailbox::new([Answer::Slow(slow)]);
            let writer = if held {
                Some(harness.connection.lock().await)
            } else {
                None
            };
            let shutdown = CancellationToken::new();
            let task = harness.spawn_pass(&mailbox, &shutdown);
            tokio::task::yield_now().await;
            assert_eq!(mailbox.sent().len(), 1, "{held}");

            shutdown.cancel();
            assert_eq!(stop_time(joined(task)).await, SHUTDOWN_GRACE, "{held}");
            drop(writer);
            assert_eq!(harness.emails(), 1, "{held}");
        }
    }

    // With no send in progress, shutdown cuts each wait of the task at once: for the retry, for a
    // read connection, and for the writer to delete an email that is not to be sent.
    #[tokio::test(start_paused = true)]
    async fn shutdown_cuts_every_other_wait_at_once() {
        let harness = Harness::new();
        let [_] = harness.leaders();
        harness.alert(now());
        let mailbox = Mailbox::new([Answer::Fail(io())]);
        let shutdown = CancellationToken::new();
        let alerts = harness.start(&mailbox, &shutdown);
        tokio::time::sleep(RETRY / 2).await;
        shutdown.cancel();
        assert_eq!(stop_time(alerts.drain(&discard())).await, Duration::ZERO);
        assert_eq!(mailbox.sent().len(), 1);

        let readers = [harness.reader.get().unwrap(), harness.reader.get().unwrap()];
        let shutdown = CancellationToken::new();
        let task = harness.spawn_pass(&mailbox, &shutdown);
        tokio::time::sleep(Duration::from_secs(1)).await;
        shutdown.cancel();
        assert_eq!(stop_time(joined(task)).await, Duration::ZERO);
        drop(readers);

        harness.sql("UPDATE user SET locked = 1");
        let writer = harness.connection.lock().await;
        let shutdown = CancellationToken::new();
        let task = harness.spawn_pass(&mailbox, &shutdown);
        tokio::time::sleep(Duration::from_secs(1)).await;
        shutdown.cancel();
        assert_eq!(stop_time(joined(task)).await, Duration::ZERO);
        drop(writer);
        assert_eq!(mailbox.sent().len(), 1);
        assert_eq!(harness.emails(), 1);
    }

    #[tokio::test]
    async fn only_smtp_starts_the_task() {
        let harness = Harness::new();
        let database = Database::new(
            harness.path.clone().into(),
            5000,
            harness.reader.clone(),
            harness.reader.clone(),
            Arc::clone(&harness.connection),
        );
        let shutdown = CancellationToken::new();
        let start = |messenger: &Messenger| {
            UsageAlerts::spawn(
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
        let smtp = start(&Messenger::Email(smtp()));
        assert!(smtp.task.lock().unwrap().is_some());

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(5), smtp.drain(&discard()))
            .await
            .expect("The task did not stop");
    }

    /// Where a test stops the task as a killed process stops, with no shutdown and no drain.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum KillAt {
        /// While the first pass waits for its read of the queue.
        Read,
        /// In the send that follows this many sends, once the relay took the email and before its
        /// reply.
        Send(usize),
        /// While the first email that the relay accepted waits for the writer to delete it.
        Delete,
        /// In the wait for a wake, after a whole pass.
        Waiting,
    }

    /// What a kill leaves, and what a new task on the same database sends at its start.
    #[derive(Debug, PartialEq, Eq)]
    struct Killed {
        /// What the relay took before the kill.
        taken: Vec<&'static str>,
        /// The emails still to send after the kill.
        left: i64,
        sent: Vec<&'static str>,
    }

    /// Kill a task at `kill` in its first pass, over the emails of Leaders A and B. Then start a
    /// new task on the same database with a new writer and new readers, as a restarted server does.
    async fn kill_at(kill: KillAt) -> Killed {
        let harness = Harness::new();
        let [(a, _), (b, _)] = harness.leaders();
        harness.alert(now());
        let labels = |mailbox: &Mailbox| {
            mailbox
                .sent()
                .iter()
                .map(|email| {
                    if *email == a {
                        "A"
                    } else {
                        assert_eq!(*email, b);
                        "B"
                    }
                })
                .collect::<Vec<_>>()
        };

        let hang = || Answer::Slow(Duration::MAX);
        let mailbox = match kill {
            KillAt::Send(0) => Mailbox::new([hang()]),
            KillAt::Send(_) => Mailbox::new([Answer::During(Box::new(|| {})), hang()]),
            KillAt::Read | KillAt::Delete | KillAt::Waiting => Mailbox::new([]),
        };
        let readers = (kill == KillAt::Read)
            .then(|| [harness.reader.get().unwrap(), harness.reader.get().unwrap()]);
        let writer = if kill == KillAt::Delete {
            Some(harness.connection.lock().await)
        } else {
            None
        };
        let alerts = harness.start(&mailbox, &CancellationToken::new());
        tokio::time::sleep(Duration::from_secs(1)).await;
        let task = alerts.task.lock().unwrap().take().unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "{kill:?}");
        drop(readers);
        drop(writer);
        let taken = labels(&mailbox);
        let left = harness.emails();

        let mailbox = Mailbox::new([]);
        let shutdown = CancellationToken::new();
        let alerts = UsageAlerts::start(discard(), harness.restarted(&mailbox), shutdown.clone());
        tokio::time::sleep(Duration::from_secs(1)).await;
        shutdown.cancel();
        alerts.drain(&discard()).await;
        assert_eq!(harness.emails(), 0, "{kill:?}");
        Killed {
            taken,
            left,
            sent: labels(&mailbox),
        }
    }

    /// A relay that never answers for 1 address until the send gives up, and takes every other.
    struct Stuck {
        address: String,
        mailbox: Arc<Mailbox>,
    }

    impl Mailer for Arc<Stuck> {
        async fn deliver(&self, log: &Logger, message: Message) -> Result<(), SendError> {
            if message.to_email == self.address {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return Err(SendError {
                    error: mail_send::Error::Timeout,
                    began: true,
                });
            }
            self.mailbox.deliver(log, message).await
        }
    }

    /// A database in a file, so the task's read pool sees what the writer commits, with 1
    /// organization.
    struct Harness {
        /// Holds the database, so removing it removes the WAL files too, whatever closes last.
        _dir: tempfile::TempDir,
        path: String,
        connection: Arc<tokio::sync::Mutex<DbConnection>>,
        reader: Pool<ConnectionManager<DbConnection>>,
        organization: OrganizationId,
    }

    impl Harness {
        fn new() -> Self {
            let dir = tempfile::TempDir::new().unwrap();
            let path = dir.path().join("alerts.db").to_str().unwrap().to_owned();
            test_db::copy_template_to(&path).unwrap();
            let mut conn = writer(&path);
            conn.batch_execute("PRAGMA journal_mode = WAL").unwrap();
            run_migrations(&mut conn).unwrap();
            diesel::insert_into(schema::organization::table)
                .values((
                    schema::organization::uuid.eq(OrganizationUuid::new()),
                    schema::organization::name.eq("Acme"),
                    schema::organization::slug.eq("acme"),
                    schema::organization::created.eq(DateTime::TEST),
                    schema::organization::modified.eq(DateTime::TEST),
                ))
                .execute(&mut conn)
                .unwrap();
            let organization = diesel::select(last_insert_rowid())
                .get_result(&mut conn)
                .unwrap();
            Self {
                reader: readers(&path),
                _dir: dir,
                path,
                connection: Arc::new(tokio::sync::Mutex::new(conn)),
                organization,
            }
        }

        fn sender<M>(&self, mailer: M) -> Sender<M> {
            Sender {
                connection: Arc::clone(&self.connection),
                reader: self.reader.clone(),
                clock: clock(now()),
                console_url: console_url(),
                token_key: token_key(),
                mailer,
                after: None,
                waits: HashMap::new(),
                sent: HashSet::new(),
            }
        }

        /// A sender with a writer and readers of its own on the same database, as a restarted
        /// server has.
        fn restarted(&self, mailbox: &Arc<Mailbox>) -> Sender<Arc<Mailbox>> {
            Sender {
                connection: Arc::new(tokio::sync::Mutex::new(writer(&self.path))),
                reader: readers(&self.path),
                ..self.sender(Arc::clone(mailbox))
            }
        }

        fn start(&self, mailbox: &Arc<Mailbox>, shutdown: &CancellationToken) -> UsageAlerts {
            let sender = self.sender(Arc::clone(mailbox));
            UsageAlerts::start(discard(), sender, shutdown.clone())
        }

        /// Make 1 pass, and return whether any email may remain.
        async fn pass(&self, mailbox: &Arc<Mailbox>) -> bool {
            self.sender(Arc::clone(mailbox))
                .pass(&discard(), &CancellationToken::new())
                .await
        }

        fn spawn_pass(
            &self,
            mailbox: &Arc<Mailbox>,
            shutdown: &CancellationToken,
        ) -> JoinHandle<()> {
            let mut sender = self.sender(Arc::clone(mailbox));
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                sender.pass(&discard(), &shutdown).await;
            })
        }

        /// New Leaders of the organization with usage alerts on and a verified email, with the
        /// address of each.
        fn leaders<const N: usize>(&self) -> [(String, UserId); N] {
            std::array::from_fn(|_| {
                let uuid = UserUuid::new();
                let email = format!("{uuid}@example.com");
                let mut conn = self.connection.try_lock().unwrap();
                diesel::insert_into(schema::user::table)
                    .values((
                        schema::user::uuid.eq(uuid),
                        schema::user::name.eq("Leader"),
                        schema::user::slug.eq(uuid.to_string()),
                        schema::user::email.eq(&email),
                        schema::user::email_verified.eq(DateTime::TEST),
                        schema::user::time_zone.eq("UTC"),
                        schema::user::digest.eq(0),
                        schema::user::digest_hour.eq(9),
                        schema::user::digest_through.eq(DateTime::TEST),
                        schema::user::usage_alert.eq(UsageAlert::Immediate),
                        schema::user::admin.eq(false),
                        schema::user::locked.eq(false),
                        schema::user::created.eq(DateTime::TEST),
                        schema::user::modified.eq(DateTime::TEST),
                    ))
                    .execute(&mut *conn)
                    .unwrap();
                let user: UserId = diesel::select(last_insert_rowid())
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
                (email, user)
            })
        }

        /// A usage alert recorded at `created`, in a billing period of its own, with an email to
        /// each Leader.
        fn alert(&self, created: DateTime) -> UsageAlertId {
            let mut conn = self.connection.try_lock().unwrap();
            let period: i64 = schema::usage_alert::table
                .count()
                .get_result(&mut *conn)
                .unwrap();
            diesel::insert_into(schema::usage_alert::table)
                .values((
                    schema::usage_alert::organization_id.eq(self.organization),
                    schema::usage_alert::kind.eq(1),
                    schema::usage_alert::period_start.eq(period),
                    schema::usage_alert::period_end.eq(period + 1),
                    schema::usage_alert::mark.eq(10_000),
                    schema::usage_alert::facts.eq(UsageAlertFacts {
                        level: PlanLevel::Pro,
                        trial: false,
                        cancel_at_period_end: false,
                        usage: UsageFacts::BareMetal(BareMetalFacts {
                            used: USED,
                            amount: AMOUNT,
                        }),
                    }),
                    schema::usage_alert::created.eq(created),
                ))
                .execute(&mut *conn)
                .unwrap();
            let alert = diesel::select(last_insert_rowid())
                .get_result(&mut *conn)
                .unwrap();
            for user in schema::user::table
                .order(schema::user::id)
                .select(schema::user::id)
                .load::<UserId>(&mut *conn)
                .unwrap()
            {
                diesel::insert_into(schema::usage_alert_email::table)
                    .values((
                        schema::usage_alert_email::usage_alert_id.eq(alert),
                        schema::usage_alert_email::user_id.eq(user),
                    ))
                    .execute(&mut *conn)
                    .unwrap();
            }
            alert
        }

        /// How many emails are still to send.
        fn emails(&self) -> i64 {
            schema::usage_alert_email::table
                .count()
                .get_result(&mut *self.connection.try_lock().unwrap())
                .unwrap()
        }

        fn sql(&self, sql: &str) {
            self.connection
                .try_lock()
                .unwrap()
                .batch_execute(sql)
                .unwrap();
        }
    }

    /// The figures of every alert, in cents, which no log line may hold.
    const USED: u64 = 987_654_321;
    const AMOUNT: u64 = 876_543_219;

    /// The whole dollars of each figure, which its cents start with too, are in no line, with or
    /// without commas.
    fn assert_no_figure(lines: &Lines) {
        for line in lines.logged() {
            let digits = line.replace(',', "");
            for dollars in ["9876543", "8765432"] {
                assert!(!digits.contains(dollars), "{line}");
            }
        }
    }

    fn writer(path: &str) -> DbConnection {
        let mut conn = DbConnection::establish(path).unwrap();
        conn.batch_execute(
            "PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA synchronous = OFF;",
        )
        .unwrap();
        conn
    }

    fn readers(path: &str) -> Pool<ConnectionManager<DbConnection>> {
        Pool::builder()
            .max_size(2)
            .build(ConnectionManager::new(path))
            .unwrap()
    }

    /// A mail server that no send reaches.
    fn smtp() -> Email {
        Email::from(JsonSmtp {
            hostname: "127.0.0.1".parse().unwrap(),
            port: Some(1),
            insecure_host: None,
            starttls: None,
            username: "bencher".parse().unwrap(),
            secret: "an-smtp-secret".parse().unwrap(),
            from_name: "Bencher".parse().unwrap(),
            from_email: "bencher@example.com".parse().unwrap(),
        })
    }

    fn logger(lines: &Lines) -> Logger {
        Logger::root(lines.clone(), slog::o!())
    }

    fn now() -> DateTime {
        DateTime::TEST
    }
}
