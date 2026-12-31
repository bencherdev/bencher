use std::net::TcpStream;
use std::time::Duration;

use bencher_json::JsonClaimedJob;
use bencher_json::runner::{RunnerMessage, ServerMessage};
use tungstenite::handshake::client::generate_key;
use tungstenite::http::Request;
use tungstenite::protocol::CloseFrame;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};
use url::Url;

use super::error::WebSocketError;

pub enum WaitResult {
    Job(Box<JsonClaimedJob>),
    NoJob,
    Update(ServerMessage),
}

pub struct JobChannel {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
    answers: Answers,
}

impl JobChannel {
    pub fn connect(ws_url: &Url, key: &str) -> Result<Self, WebSocketError> {
        let request = Request::builder()
            .uri(ws_url.as_str())
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(key),
            )
            .header("Sec-WebSocket-Version", "13")
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Key", generate_key())
            .header("Host", host_header(ws_url))
            .body(())
            .map_err(WebSocketError::ConnectionHttp)?;

        let (ws, _response) =
            tungstenite::connect(request).map_err(WebSocketError::ConnectionWebSocket)?;

        Ok(Self {
            ws,
            answers: Answers::default(),
        })
    }

    pub fn send_message(&mut self, msg: &RunnerMessage) -> Result<(), WebSocketError> {
        let json = serde_json::to_string(msg).map_err(WebSocketError::Serialize)?;
        self.ws
            .send(Message::Text(json.into()))
            .map_err(WebSocketError::SendWebSocket)?;
        self.answers.sent(msg);
        Ok(())
    }

    /// Send a WebSocket ping, whose answer a later read passes over.
    pub fn ping(&mut self) -> Result<(), WebSocketError> {
        self.ws
            .send(Message::Ping(tungstenite::Bytes::new()))
            .map_err(WebSocketError::SendWebSocket)
    }

    /// Block-read until the server sends `Job`, `NoJob`, or `Update`.
    ///
    /// Uses an `Instant`-based deadline so that Ping frames (which reset the OS
    /// read timeout) cannot extend the wait beyond the original `timeout`.
    ///
    /// A signal ends the wait only if the runner is then `stopped`.
    pub fn wait_for_job<S>(
        &mut self,
        timeout: Duration,
        stopped: S,
    ) -> Result<WaitResult, WebSocketError>
    where
        S: Fn() -> bool,
    {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(WebSocketError::ReceiveTimeout);
            }

            let stream = self.ws.get_mut();
            set_read_timeout(stream, Some(remaining))?;
            let result = self.ws.read();
            let stream = self.ws.get_mut();
            set_read_timeout(stream, None)?;
            if is_interrupted(&result) && !stopped() {
                continue;
            }

            match result.map_err(WebSocketError::ReceiveWebSocket)? {
                Message::Text(text) => {
                    let Some(server_msg) = self.received(&text)? else {
                        continue;
                    };
                    match server_msg {
                        ServerMessage::Job(job) => return Ok(WaitResult::Job(job)),
                        ServerMessage::NoJob => return Ok(WaitResult::NoJob),
                        ServerMessage::Update { .. } => return Ok(WaitResult::Update(server_msg)),
                        ServerMessage::Ack { .. } => {
                            // The second answer to a result that went out twice on this channel.
                        },
                        ServerMessage::Cancel => {
                            return Err(WebSocketError::UnexpectedServerMessage(format!(
                                "{server_msg:?}"
                            )));
                        },
                    }
                },
                Message::Ping(data) => {
                    self.ws
                        .send(Message::Pong(data))
                        .map_err(WebSocketError::SendWebSocket)?;
                },
                Message::Close(frame) => {
                    return Self::handle_close_frame(frame).map(|_| WaitResult::NoJob);
                },
                Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {},
            }
        }
    }

    /// Send a WebSocket close frame (best-effort).
    pub fn close(&mut self) {
        drop(self.ws.close(None));
    }

    pub fn try_read_message(&mut self) -> Result<Option<ServerMessage>, WebSocketError> {
        // Set socket to non-blocking for a quick check
        let stream = self.ws.get_mut();
        set_nonblocking(stream, true)?;
        let result = self.ws.read();
        // Always restore blocking mode, even if read failed
        let restore_result = set_nonblocking(self.ws.get_mut(), false);

        // Process read result first (more informative error than restore failure)
        let msg = match result {
            Ok(Message::Text(text)) => self.received(&text),
            Ok(Message::Ping(data)) => {
                self.ws
                    .send(Message::Pong(data))
                    .map_err(WebSocketError::SendWebSocket)?;
                Ok(None)
            },
            Ok(Message::Close(frame)) => Self::handle_close_frame(frame),
            Ok(_) => Ok(None),
            // Whatever came in part is there for the next check.
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            },
            Err(e) => Err(WebSocketError::ReceiveWebSocket(e)),
        };

        // Then check restore (read errors take priority over restore errors)
        restore_result?;
        msg
    }

    pub fn read_message_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<ServerMessage>, WebSocketError> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }

            let stream = self.ws.get_mut();
            set_read_timeout(stream, Some(remaining))?;
            let result = self.ws.read();
            let stream = self.ws.get_mut();
            set_read_timeout(stream, None)?;
            if is_interrupted(&result) {
                continue;
            }

            match result {
                Ok(Message::Text(text)) => {
                    if let Some(msg) = self.received(&text)? {
                        return Ok(Some(msg));
                    }
                },
                Ok(Message::Ping(data)) => {
                    self.ws
                        .send(Message::Pong(data))
                        .map_err(WebSocketError::SendWebSocket)?;
                    // Continue looping with reduced remaining time
                },
                Ok(Message::Close(frame)) => return Self::handle_close_frame(frame),
                Ok(_) => {
                    // Continue looping past non-text frames
                },
                Err(tungstenite::Error::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return Ok(None);
                },
                Err(e) => return Err(WebSocketError::ReceiveWebSocket(e)),
            }
        }
    }

    fn received(&mut self, text: &str) -> Result<Option<ServerMessage>, WebSocketError> {
        let msg = serde_json::from_str(text).map_err(WebSocketError::Deserialize)?;
        Ok(self.answers.received(msg))
    }

    fn handle_close_frame(
        frame: Option<CloseFrame>,
    ) -> Result<Option<ServerMessage>, WebSocketError> {
        let reason = frame.and_then(|f| {
            serde_json::from_str::<bencher_json::runner::CloseReason>(&f.reason).ok()
        });
        Err(WebSocketError::ServerClosed(reason))
    }
}

/// Tells the answer to a job's result from the answers that the server still owes to the messages
/// before it.
///
/// The server answers each message of a job once and in order, all with the same `Ack`, so the
/// result has its own answer only once those are in.
#[derive(Default)]
struct Answers {
    owed: usize,
}

impl Answers {
    fn sent(&mut self, msg: &RunnerMessage) {
        if matches!(msg, RunnerMessage::Running | RunnerMessage::Heartbeat) {
            self.owed += 1;
        }
    }

    /// The message, unless it is an `Ack` for what went out before the result.
    fn received(&mut self, msg: ServerMessage) -> Option<ServerMessage> {
        match msg {
            ServerMessage::Ack { .. } => {
                if let Some(owed) = self.owed.checked_sub(1) {
                    self.owed = owed;
                    return None;
                }
            },
            // The server is done with the job, and passes over what is left of it but its result.
            ServerMessage::Cancel => self.owed = 0,
            ServerMessage::Job(_) | ServerMessage::NoJob | ServerMessage::Update { .. } => {},
        }
        Some(msg)
    }
}

/// Whether a signal ended the read, which loses nothing: a frame that has come in part stays in the
/// WebSocket's buffer for the next read.
fn is_interrupted(read: &Result<Message, tungstenite::Error>) -> bool {
    matches!(read, Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::Interrupted)
}

fn host_header(ws_url: &Url) -> String {
    let host = ws_url.host_str().unwrap_or("localhost");
    match ws_url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

fn get_tcp_stream(stream: &MaybeTlsStream<TcpStream>) -> Result<&TcpStream, WebSocketError> {
    match stream {
        MaybeTlsStream::Plain(s) => Ok(s),
        MaybeTlsStream::Rustls(s) => Ok(s.get_ref()),
        _ => Err(WebSocketError::UnsupportedTlsStream),
    }
}

fn set_nonblocking(
    stream: &MaybeTlsStream<TcpStream>,
    nonblocking: bool,
) -> Result<(), WebSocketError> {
    get_tcp_stream(stream)?
        .set_nonblocking(nonblocking)
        .map_err(WebSocketError::ConnectionIo)
}

fn set_read_timeout(
    stream: &MaybeTlsStream<TcpStream>,
    timeout: Option<Duration>,
) -> Result<(), WebSocketError> {
    get_tcp_stream(stream)?
        .set_read_timeout(timeout)
        .map_err(WebSocketError::ConnectionIo)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::mpsc::sync_channel;

    use hegel::TestCase;
    use hegel::generators as gs;

    use super::*;
    use crate::log::discard;
    use crate::up::state_machine::{
        ChannelStateMachine, Effect, Input, JobFinishResult, Probe, test_claimed_job,
    };
    use crate::up::{EffectResult, drive};

    /// A server that answers what it reads as `plus/api_runners/src/channel.rs` does, on 1 channel
    /// after the other.
    struct Server {
        cancels_at: Option<usize>,
        has_result: bool,
        sent: VecDeque<RunnerMessage>,
        answers: VecDeque<ServerMessage>,
        /// The messages of the job that it answered, while it still counts the job as running.
        executing: Option<usize>,
        is_gone: bool,
    }

    impl Server {
        fn new(cancels_at: Option<usize>) -> Self {
            Self {
                cancels_at,
                has_result: false,
                sent: VecDeque::new(),
                answers: VecDeque::new(),
                executing: None,
                is_gone: false,
            }
        }

        fn accept(&mut self) {
            *self = Self {
                has_result: self.has_result,
                ..Self::new(self.cancels_at)
            };
        }

        /// Reads this many of the messages that are there, and then goes away if it `leaves`.
        fn read(&mut self, (messages, leaves): (usize, bool)) {
            let messages = if self.is_gone { 0 } else { messages };
            for msg in self.sent.drain(..messages.min(self.sent.len())) {
                if matches!(
                    msg,
                    RunnerMessage::Completed { .. } | RunnerMessage::Canceled { .. }
                ) {
                    self.has_result = true;
                    self.executing = None;
                } else if let Some(answered) = &mut self.executing {
                    if self.cancels_at == Some(*answered) {
                        self.executing = None;
                        self.answers.push_back(ServerMessage::Cancel);
                        continue;
                    }
                    *answered += 1;
                } else {
                    continue;
                }
                self.answers.push_back(ServerMessage::Ack {
                    job: Some(test_claimed_job().uuid),
                });
            }
            self.is_gone |= leaves;
        }
    }

    // Kills a runner that takes the answer to `Running` or to a heartbeat for the one to its result,
    // one that waits for an answer that a cancel took away, or for one that it passed over, and one
    // that sends a result for ever.
    #[hegel::test]
    #[hegel::explicit_test_case(heartbeats = 0_usize, cancels_at = None::<usize>, turns = vec![(1_usize, true)])]
    #[hegel::explicit_test_case(heartbeats = 1_usize, cancels_at = None::<usize>, turns = vec![(1_usize, false), (1, true)])]
    #[hegel::explicit_test_case(heartbeats = 3_usize, cancels_at = Some(1_usize), turns = vec![(0_usize, false); 3])]
    #[hegel::explicit_test_case(heartbeats = 0_usize, cancels_at = None::<usize>, turns = vec![(0_usize, false); 9])]
    fn property_a_result_is_kept_until_the_server_has_answered_it(tc: TestCase) {
        const RESENDS: usize = 5;
        let count = |max| gs::integers::<usize>().min_value(0).max_value(max);
        let heartbeats = tc.draw(count(5));
        let cancels_at = tc.draw(gs::optional(count(6)));
        // How many messages the server reads after each heartbeat and in each wait for an answer, and
        // whether it then goes away. After these it reads them all and stays.
        let turns = tc.draw(gs::vecs(gs::tuples!(count(3), gs::booleans())).max_size(12));

        let mut turns = turns
            .into_iter()
            .chain(std::iter::repeat((usize::MAX, false)));
        let mut server = Server::new(cancels_at);
        let mut answers = Answers::default();
        let mut job = Some(test_claimed_job());
        let mut results = 0;
        let execute = |effect| {
            if let Effect::Send(msg) = effect {
                answers.sent(&msg);
                results += usize::from(matches!(
                    msg,
                    RunnerMessage::Completed { .. } | RunnerMessage::Canceled { .. }
                ));
                server.sent.push_back(msg);
            } else if matches!(effect, Effect::Connect) {
                server.accept();
                answers = Answers::default();
                return EffectResult::Input(Input::Connected);
            } else if matches!(effect, Effect::Probe) {
                return EffectResult::Input(Input::Probed(Probe {
                    reasons: Vec::new(),
                    health: None,
                    now: bencher_json::DateTime::now(),
                }));
            } else if matches!(effect, Effect::WaitForJob(_)) {
                // The second time, the runner has given its result up.
                let Some(job) = job.take() else {
                    return EffectResult::Exit;
                };
                server.accept();
                server.executing = Some(0);
                return EffectResult::Input(Input::Message(ServerMessage::Job(job)));
            } else if matches!(effect, Effect::ExecuteJob(_)) {
                for _ in 0..heartbeats {
                    answers.sent(&RunnerMessage::Heartbeat);
                    server.sent.push_back(RunnerMessage::Heartbeat);
                    server.read(turns.next().unwrap());
                    let answer = server.answers.pop_front();
                    if let Some(ServerMessage::Cancel) =
                        answer.and_then(|answer| answers.received(answer))
                    {
                        return EffectResult::Input(Input::JobFinished(JobFinishResult::Canceled));
                    }
                }
                return EffectResult::Input(Input::JobFinished(JobFinishResult::Completed {
                    exit_code: 0,
                    results: Vec::new(),
                }));
            } else if matches!(effect, Effect::Receive(_)) {
                server.read(turns.next().unwrap());
                while let Some(answer) = server.answers.pop_front() {
                    if let Some(answer) = answers.received(answer) {
                        return EffectResult::Input(Input::Message(answer));
                    }
                }
                if server.is_gone {
                    return EffectResult::Input(Input::ConnectionFailed);
                }
                assert!(
                    !server.sent.is_empty(),
                    "the runner waits, and the server has answered it all"
                );
                return EffectResult::Input(Input::ReceiveTimeout);
            }
            EffectResult::Continue
        };
        drive(
            &discard(),
            &mut ChannelStateMachine::new(30, None),
            || false,
            execute,
        )
        .unwrap();

        assert!(
            results == 1 + RESENDS || (server.has_result && results <= RESENDS),
            "the runner sent its result {results} times, and the server has it: {}",
            server.has_result
        );
    }

    // Kills a heartbeat that reads an answer and leaves it owed, after which the runner passes over the
    // answer to its result, waits for another, and sends its result again.
    #[test]
    fn an_answer_that_a_heartbeat_read_is_owed_no_more() {
        let job = test_claimed_job().uuid;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let (answered, answers) = sync_channel(1);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
                for _ in 0..2 {
                    ws.read().unwrap();
                    let ack =
                        serde_json::to_string(&ServerMessage::Ack { job: Some(job) }).unwrap();
                    ws.send(Message::Text(ack.into())).unwrap();
                    answered.send(()).unwrap();
                }
            });
            let mut channel = JobChannel::connect(&url.parse().unwrap(), "key").unwrap();

            channel.send_message(&RunnerMessage::Running).unwrap();
            answers.recv().unwrap();
            assert!(matches!(channel.try_read_message(), Ok(None)));
            channel
                .send_message(&RunnerMessage::Canceled { job })
                .unwrap();
            let answer = channel.read_message_timeout(Duration::from_mins(1));

            assert!(
                matches!(answer, Ok(Some(ServerMessage::Ack { .. }))),
                "{answer:?}"
            );
        });
    }

    // Kills a wait that ends at an answer it passes over, after which the runner sends its result again.
    #[test]
    fn the_wait_goes_on_past_an_answer_that_is_owed() {
        let job = Some(test_claimed_job().uuid);
        let answer =
            wait_behind_running(&[ServerMessage::Ack { job: None }, ServerMessage::Ack { job }]);
        assert!(
            matches!(answer, Some(ServerMessage::Ack { job: Some(_) })),
            "{answer:?}"
        );
    }

    // Kills a count that keeps a cancel to itself, after which the runner never stops the job.
    #[test]
    fn a_cancel_is_never_passed_over() {
        let job = Some(test_claimed_job().uuid);
        let answer = wait_behind_running(&[ServerMessage::Cancel, ServerMessage::Ack { job }]);
        assert!(matches!(answer, Some(ServerMessage::Cancel)), "{answer:?}");
    }

    /// What the runner gets for a result that it sent right after `Running`, from a server that says
    /// all its `answers` once it has read both.
    fn wait_behind_running(answers: &[ServerMessage]) -> Option<ServerMessage> {
        let job = test_claimed_job().uuid;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        std::thread::scope(|scope| {
            let server = scope.spawn(move || {
                let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
                for _ in 0..2 {
                    ws.read().unwrap();
                }
                for answer in answers {
                    let text = serde_json::to_string(answer).unwrap();
                    ws.send(Message::Text(text.into())).unwrap();
                }
                ws
            });
            let mut channel = JobChannel::connect(&url.parse().unwrap(), "key").unwrap();
            channel.send_message(&RunnerMessage::Running).unwrap();
            channel
                .send_message(&RunnerMessage::Canceled { job })
                .unwrap();
            let _ws = server.join().unwrap();
            channel
                .read_message_timeout(Duration::from_mins(1))
                .unwrap()
        })
    }

    #[test]
    fn unknown_event_fails() {
        serde_json::from_str::<ServerMessage>(r#"{"event":"unknown"}"#).unwrap_err();
    }

    #[test]
    fn host_header_has_the_port_only_when_the_url_does() {
        for (url, host) in [
            ("ws://localhost:8080/channel", "localhost:8080"),
            ("ws://example.com/channel", "example.com"),
        ] {
            assert_eq!(host_header(&url.parse().unwrap()), host);
        }
    }

    // Kills a wait that takes a signal for a lost channel, as when the process is suspended and
    // goes on, one that loses the part of a message that came before the signal, and a stop of the
    // runner that waits until the server has an answer.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_signal_ends_no_wait_but_that_of_a_stopped_runner() {
        use crate::up::{Host, tests::execute_on};

        let wait_for_job = |channel, stopped| {
            let wait = Effect::WaitForJob(LIMIT);
            execute_on(Some(channel), wait, &mut Host::default(), || stopped)
        };
        interrupt_each_wait(3, |mut channel| {
            let message = channel.read_message_timeout(LIMIT);
            assert!(matches!(message, Ok(Some(ServerMessage::NoJob))));
        });
        interrupt_each_wait(3, |channel| {
            let waited = wait_for_job(channel, false);
            assert!(matches!(
                waited,
                EffectResult::Input(Input::Message(ServerMessage::NoJob))
            ));
        });
        interrupt_each_wait(1, |channel| {
            let waited = wait_for_job(channel, true);
            assert!(matches!(
                waited,
                EffectResult::Input(Input::ConnectionFailed)
            ));
        });
    }

    /// Far longer than any wait here takes.
    #[cfg(target_os = "linux")]
    const LIMIT: Duration = Duration::from_mins(1);

    /// Runs `wait` with a channel on which the first bytes of a message have come. Each time that it
    /// sleeps, a signal wakes it, `signals` times, and then the rest of the message comes.
    #[cfg(target_os = "linux")]
    fn interrupt_each_wait<W>(signals: usize, wait: W)
    where
        W: FnOnce(JobChannel),
    {
        use std::io::Write as _;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

        /// No other test and no part of the runner has a handler for it.
        const SIGNAL: Signal = Signal::SIGUSR2;
        const MESSAGE: &[u8] = b"\x81\x12{\"event\":\"no_job\"}";
        static HANDLED: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn handle(_signal: libc::c_int) {
            HANDLED.fetch_add(1, Ordering::SeqCst);
        }

        // Without `SA_RESTART`, as the runner's own handlers are.
        let action = SigAction::new(
            SigHandler::Handler(handle),
            SaFlags::empty(),
            SigSet::empty(),
        );
        #[expect(unsafe_code, reason = "sigaction requires unsafe FFI")]
        // SAFETY: `handle` only adds to an atomic, which is async-signal-safe.
        unsafe { sigaction(SIGNAL, &action) }.unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let server =
            std::thread::spawn(move || tungstenite::accept(listener.accept().unwrap().0).unwrap());
        let channel = JobChannel::connect(&url.parse().unwrap(), "key").unwrap();
        let mut server = server.join().unwrap();
        let (begun, rest) = MESSAGE.split_at(5);
        server.get_mut().write_all(begun).unwrap();

        let (process, waiting) = (nix::unistd::getpid(), nix::unistd::gettid());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let stat = format!("/proc/self/task/{waiting}/stat");
                let sleeps = || {
                    let stat = std::fs::read_to_string(&stat).unwrap();
                    stat.rsplit_once(") ").unwrap().1.starts_with('S')
                };
                for _ in 0..signals {
                    while !sleeps() {
                        std::thread::yield_now();
                    }
                    let handled = HANDLED.load(Ordering::SeqCst);
                    #[expect(unsafe_code, reason = "tgkill has no safe wrapper here")]
                    // SAFETY: it only sends a signal that has a handler.
                    let sent = unsafe {
                        libc::syscall(
                            libc::SYS_tgkill,
                            process.as_raw(),
                            waiting.as_raw(),
                            SIGNAL as libc::c_int,
                        )
                    };
                    assert_eq!(sent, 0);
                    while HANDLED.load(Ordering::SeqCst) == handled {
                        std::thread::yield_now();
                    }
                }
                server.get_mut().write_all(rest).unwrap();
            });
            wait(channel);
        });
    }
}
