//! A sign of life on the channel while the runner does work of its own between 2 Jobs.
//!
//! The server closes the channel of a runner it has not heard from within its heartbeat timeout,
//! between Jobs as during one. Any WebSocket frame is a sign of life to a server that waits for
//! `Ready`, so the runner sends pings: a ping says neither that the runner is ready nor that it
//! runs a Job, and every server answers one.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use slog::{Logger, warn};

use super::websocket::JobChannel;

/// How often the runner pings, as often as it sends a Job's heartbeat.
pub(super) const PING_INTERVAL: Duration = Duration::from_secs(1);

/// Runs `work` while a thread on `cores` pings the server, at once and then at each `interval`.
///
/// The thread ends as soon as `work` does, however it ends, and before this returns. A channel that
/// fails ends it too, and never `work`: the runner's next message fails as well, and reconnects.
pub(super) fn keep_alive<W, T>(
    log: &Logger,
    channel: &Mutex<JobChannel>,
    cores: &[usize],
    interval: Duration,
    work: W,
) -> T
where
    W: FnOnce() -> T,
{
    let (working, done) = mpsc::sync_channel::<()>(0);
    std::thread::scope(|scope| {
        // Dropped when the work returns or panics, which ends the thread.
        let _working = working;
        scope.spawn(move || {
            if let Err(e) = crate::cpu::pin_current_thread(cores) {
                warn!(log, "Thread not pinned to housekeeping cores"; "thread" => "keep alive", "error" => %e);
            }
            ping_until_done(log, channel, interval, &done);
        });
        work()
    })
}

fn ping_until_done(
    log: &Logger,
    channel: &Mutex<JobChannel>,
    interval: Duration,
    done: &Receiver<()>,
) {
    loop {
        let pinged = channel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ping();
        if let Err(e) = pinged {
            warn!(log, "Channel ping failed"; "error" => bencher_logger::capped(&e));
            return;
        }
        if done.recv_timeout(interval) != Err(RecvTimeoutError::Timeout) {
            return;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::ErrorKind;
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bencher_json::runner::RunnerMessage;
    use tungstenite::{Error, Message, WebSocket};
    use url::Url;

    use super::keep_alive;
    use crate::log::{Messages, discard};
    use crate::up::websocket::JobChannel;

    /// How long the server waits for a sign of life, which only a silent runner reaches.
    const LIMIT: Duration = Duration::from_secs(30);
    /// Far longer than any test takes.
    const NEVER: Duration = Duration::from_hours(1);

    /// What the server made of a frame, or of none within its limit.
    #[derive(Debug, PartialEq, Eq)]
    pub(in crate::up) enum Heard {
        Ping,
        Text(String),
        Silence,
    }

    /// Reads as the server does while it waits for `Ready`: a frame starts the limit again, and
    /// silence for the whole limit closes the channel.
    fn hear(mut ws: WebSocket<TcpStream>, heard: &SyncSender<Heard>) {
        ws.get_mut().set_read_timeout(Some(LIMIT)).unwrap();
        loop {
            let (frame, last) = match ws.read() {
                Ok(Message::Ping(_)) => (Heard::Ping, false),
                Ok(Message::Text(text)) => (Heard::Text(text.to_string()), true),
                // The process was stopped, and goes on.
                Err(Error::Io(e)) if e.kind() == ErrorKind::Interrupted => continue,
                Ok(_) | Err(_) => (Heard::Silence, true),
            };
            if heard.send(frame).is_err() || last {
                return;
            }
        }
    }

    /// Runs `test` with a channel to a server and what the server hears.
    pub(in crate::up) fn with_server<F>(test: F)
    where
        F: FnOnce(&Arc<Mutex<JobChannel>>, &Receiver<Heard>),
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("ws://{}/", listener.local_addr().unwrap())).unwrap();
        let (sender, heard) = sync_channel(1_000);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                hear(tungstenite::accept(stream).unwrap(), &sender);
            });
            let channel = Arc::new(Mutex::new(JobChannel::connect(&url, "key").unwrap()));
            test(&channel, &heard);
        });
    }

    // Kills a runner that says nothing while it works, or nothing after its first ping, which the
    // server drops, one that says anything but a ping, which reads as busy or ready, and one that
    // leaves the channel unusable for the message that follows.
    #[test]
    fn the_pings_go_on_with_the_work_and_keep_the_channel() {
        const PINGS: usize = 10;
        with_server(|channel, heard| {
            let frames: Vec<Heard> =
                keep_alive(&discard(), channel, &[], Duration::from_millis(10), || {
                    heard.iter().take(PINGS).collect()
                });

            assert!(
                frames.len() == PINGS && frames.iter().all(|frame| *frame == Heard::Ping),
                "the server heard {frames:?}"
            );
            channel
                .lock()
                .unwrap()
                .send_message(&RunnerMessage::Running)
                .unwrap();
            let last = heard.iter().find(|frame| *frame != Heard::Ping);
            assert_eq!(last, Some(Heard::Text(r#"{"event":"running"}"#.to_owned())));
        });
    }

    // Kills a thread that sleeps out its interval once the work ends, which holds up the runner's
    // stop, one that outlives work that panics, and a first ping that waits for the interval,
    // which drops a runner with many short pieces of work.
    #[test]
    fn the_pings_end_with_the_work() {
        with_server(|channel, heard| {
            for panics in [false, true] {
                let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    keep_alive(&discard(), channel, &[], NEVER, || {
                        assert_eq!(heard.recv(), Ok(Heard::Ping), "a ping at once");
                        assert!(!panics, "the work failed");
                    });
                }));
                assert_eq!(ended.is_err(), panics);
                assert_eq!(heard.try_recv().ok(), None);
            }
        });
    }

    // Kills a dead channel that ends the work, and a runner that pings one for as long as the work
    // takes.
    #[test]
    fn a_dead_channel_ends_the_pings_and_not_the_work() {
        with_server(|channel, _heard| {
            channel.lock().unwrap().close();
            let messages = Messages::default();
            let failed = || messages.count("Channel ping failed");

            keep_alive(
                &messages.logger(),
                channel,
                &[],
                Duration::from_millis(1),
                || {
                    while failed() == 0 {
                        std::thread::yield_now();
                    }
                    std::thread::sleep(Duration::from_millis(20));
                },
            );

            assert_eq!(failed(), 1);
        });
    }
}
