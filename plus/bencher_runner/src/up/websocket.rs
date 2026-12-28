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

        Ok(Self { ws })
    }

    pub fn send_message(&mut self, msg: &RunnerMessage) -> Result<(), WebSocketError> {
        let json = serde_json::to_string(msg).map_err(WebSocketError::Serialize)?;
        self.ws
            .send(Message::Text(json.into()))
            .map_err(WebSocketError::SendWebSocket)?;
        Ok(())
    }

    /// Send a WebSocket ping, whose answer a later read passes over.
    #[cfg(target_os = "linux")]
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
                    let server_msg: ServerMessage =
                        serde_json::from_str(&text).map_err(WebSocketError::Deserialize)?;
                    match server_msg {
                        ServerMessage::Job(job) => return Ok(WaitResult::Job(job)),
                        ServerMessage::NoJob => return Ok(WaitResult::NoJob),
                        ServerMessage::Update { .. } => return Ok(WaitResult::Update(server_msg)),
                        ServerMessage::Ack { .. } => {
                            // Stale Ack from the previous job completion — safe to ignore.
                            // This happens when the server's Ack arrives after the runner
                            // has already moved on to requesting the next job.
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
            Ok(Message::Text(text)) => {
                let msg: ServerMessage =
                    serde_json::from_str(&text).map_err(WebSocketError::Deserialize)?;
                Ok(Some(msg))
            },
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
                    let msg: ServerMessage =
                        serde_json::from_str(&text).map_err(WebSocketError::Deserialize)?;
                    return Ok(Some(msg));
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

    fn handle_close_frame(
        frame: Option<CloseFrame>,
    ) -> Result<Option<ServerMessage>, WebSocketError> {
        let reason = frame.and_then(|f| {
            serde_json::from_str::<bencher_json::runner::CloseReason>(&f.reason).ok()
        });
        Err(WebSocketError::ServerClosed(reason))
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
    use super::*;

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
        use crate::up::state_machine::{Effect, Input};
        use crate::up::{EffectResult, Host, tests::execute_on};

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
