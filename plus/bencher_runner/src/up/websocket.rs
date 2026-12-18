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
    pub fn wait_for_job(&mut self, timeout: Duration) -> Result<WaitResult, WebSocketError> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(WebSocketError::ReceiveTimeout);
            }

            let stream = self.ws.get_mut();
            set_read_timeout(stream, Some(remaining))?;
            let msg = self.ws.read().map_err(WebSocketError::ReceiveWebSocket)?;
            let stream = self.ws.get_mut();
            set_read_timeout(stream, None)?;

            match msg {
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
            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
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
}
