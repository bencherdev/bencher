//! Requests that a test writes by hand, whose bodies arrive as the test has it.

use std::{convert::Infallible, net::IpAddr, pin::pin, time::Duration};

use dropshot::Body;
use futures_util::{FutureExt as _, stream};
use http::{Request, StatusCode};
use http_body_util::{BodyExt as _, StreamBody};
use hyper::body::{Bytes, Frame};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpStream,
    time::Instant,
};

use crate::TestServer;

/// How many requests with a body on its way 1 address holds.
pub const BODIES_AT_ONCE: usize = 256;

impl TestServer {
    /// Holds `count` requests of the `client` whose body is on its way, until they are dropped.
    pub fn hold_bodies(&self, client: IpAddr, count: usize) -> Vec<Body> {
        let context = self.context();
        let hold = || {
            let never = stream::pending::<Result<Frame<Bytes>, Infallible>>();
            let request = Request::new(Body::wrap(StreamBody::new(never)));
            let (request, _end) =
                context
                    .request_bodies
                    .watch(&context.relay, (client, 0).into(), request);
            let mut body = request.into_body();
            assert!(body.frame().now_or_never().is_none(), "the body arrived");
            body
        };
        std::iter::repeat_with(hold).take(count).collect()
    }

    /// Sends the head of a request, such as `POST /v0/run`, on a connection of its own, whose body
    /// of `length` bytes is left to the test. Each of the other `headers` ends its line.
    pub async fn send_head(&self, request: &str, headers: &str, length: usize) -> TcpStream {
        self.send(&format!(
            "{request} HTTP/1.1\r\nHost: test\r\nContent-Length: {length}\r\n{headers}\r\n"
        ))
        .await
    }

    /// Sends the `text` of a request in 1 write, on a connection of its own.
    #[expect(clippy::expect_used, reason = "test helper with a raw connection")]
    pub async fn send(&self, text: &str) -> TcpStream {
        let address = self
            .url
            .strip_prefix("http://")
            .expect("The test server speaks HTTP");
        let mut socket = TcpStream::connect(address)
            .await
            .expect("Failed to connect");
        // Else a write can wait for the acknowledgement of the last one, and paused time does not.
        socket.set_nodelay(true).expect("Failed to send at once");
        socket
            .write_all(text.as_bytes())
            .await
            .expect("Failed to send");
        socket
    }
}

/// The status and the body of the one answer on a connection, once the server has closed it.
#[expect(clippy::expect_used, reason = "test helper with a raw connection")]
pub async fn read_answer(mut socket: TcpStream) -> (StatusCode, String) {
    let mut text = String::new();
    socket
        .read_to_string(&mut text)
        .await
        .expect("Failed to read");
    parse_answer(&text)
}

/// The answer on a connection, as [`read_answer`], to a request whose body goes on with a `piece`
/// after each `pause` until then.
pub async fn trickle(socket: TcpStream, piece: &[u8], pause: Duration) -> (StatusCode, String) {
    let (mut reader, mut writer) = socket.into_split();
    let mut text = Vec::new();
    {
        let mut answered = pin!(reader.read_to_end(&mut text));
        while tokio::time::timeout(pause, answered.as_mut())
            .await
            .is_err()
        {
            // A connection that the server has closed takes no more bytes, and gives its answer.
            if writer.write_all(piece).await.is_err() {
                drop(answered.await);
                break;
            }
        }
    }
    parse_answer(&String::from_utf8_lossy(&text))
}

#[expect(clippy::expect_used, reason = "test helper with a raw connection")]
fn parse_answer(text: &str) -> (StatusCode, String) {
    let (head, body) = text.split_once("\r\n\r\n").expect("No answer");
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .expect("Invalid status line");
    (status, body.to_owned())
}

/// What `work` gives on paused time, and how long it took.
///
/// Time goes on in steps of 1 second, and only while all else waits, so no limit of the server
/// passes while bytes are on their way. Work that goes on for an hour fails.
pub async fn on_paused_time<F>(work: F) -> (F::Output, Duration)
where
    F: Future,
{
    tokio::time::pause();
    let began = Instant::now();
    let mut work = pin!(work);
    let output = loop {
        if let Ok(output) = tokio::time::timeout(Duration::from_secs(1), work.as_mut()).await {
            break output;
        }
        assert!(
            began.elapsed() < Duration::from_hours(1),
            "the work does not end"
        );
    };
    let took = began.elapsed();
    tokio::time::resume();
    (output, took)
}
