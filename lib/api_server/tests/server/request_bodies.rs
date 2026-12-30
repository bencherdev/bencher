#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! The rules of every endpoint for the body of a request while it arrives.

use std::{
    convert::Infallible,
    future::poll_fn,
    net::{Ipv4Addr, Ipv6Addr},
    pin::pin,
    task::Poll,
    time::Duration,
};

use bencher_api_tests::{
    LogCapture, TestServer,
    raw::{BODIES_AT_ONCE, on_paused_time, read_answer},
};
use futures_util::{
    future::{Either, join_all, select},
    stream,
};
use http::StatusCode;
use hyper::body::{Bytes, Frame};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
    net::TcpStream,
};

/// An endpoint that anyone may send a body to, which it reads in full before all else.
const ENDPOINT: &str = "POST /v0/run";
/// The longest pause of a body.
const PAUSE: Duration = Duration::from_secs(30);
/// How long a limit may take to be seen past its time: the step of paused time, twice.
const STEPS: Duration = Duration::from_secs(2);

/// Whether something that has `limit` ended at it.
fn ended_at(limit: Duration, took: Duration) -> bool {
    (limit..=limit + STEPS).contains(&took)
}

/// Fails unless the log tells 1 time that a request ended in `status`, and why.
fn assert_logged(log: &LogCapture, status: StatusCode, reason: &str) {
    let status = format!(" response_code={} ", status.as_u16());
    let lines: Vec<String> = log
        .lines()
        .into_iter()
        .filter(|line| line.contains(&status))
        .collect();
    assert!(
        matches!(&*lines, [line] if line.contains(reason)),
        "{lines:?}"
    );
}

// Fails if a request whose body stops part way, or never starts, goes on for longer than a body
// may pause, if its connection stays open, or if the log does not say 1 time how it ended.
#[tokio::test]
async fn a_body_that_stops_ends_its_request_and_its_connection() {
    for sent in ["", r#"{"name": "#] {
        let log = LogCapture::default();
        let server = TestServer::new_with_log(log.logger()).await;
        let ((status, body), took) = on_paused_time(async {
            let mut socket = server.send_head(ENDPOINT, "", 100).await;
            socket
                .write_all(sent.as_bytes())
                .await
                .expect("Failed to send");
            read_answer(socket).await
        })
        .await;

        assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
        assert!(body.contains(r#""error_code": "upload_stalled""#), "{body}");
        assert!(ended_at(PAUSE, took), "after {sent:?}: {took:?}");
        assert_logged(
            &log,
            StatusCode::REQUEST_TIMEOUT,
            "The request body arrived too slowly",
        );
    }
}

// Fails if a body that keeps its pace ends early, for its pauses or for the time that all of it
// takes, or if one that is slower goes on.
#[tokio::test]
async fn a_body_goes_on_for_as_long_as_it_keeps_its_pace() {
    let server = TestServer::new().await;
    // Blanks for 2 minutes, a piece of them every 20 seconds, before a body that is no run.
    let slow = async |pace: usize| {
        let blanks = vec![b' '; 20 * pace];
        let mut socket = server
            .send_head(ENDPOINT, "", 6 * blanks.len() + "[]".len())
            .await;
        let (reader, mut writer) = socket.split();
        let sent = async {
            for _ in 0..6 {
                writer.write_all(&blanks).await?;
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
            writer.write_all(b"[]").await
        };
        let mut reader = BufReader::new(reader);
        let mut line = String::new();
        // A connection that the server has closed takes no more bytes.
        let (_sent, answered) = tokio::join!(sent, reader.read_line(&mut line));
        answered.expect("Failed to read");
        line
    };

    let (answer, _) = on_paused_time(slow(1100)).await;
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
    let (answer, _) = on_paused_time(slow(1000)).await;
    assert!(answer.starts_with("HTTP/1.1 408 "), "{answer}");
}

// Fails if 1 address holds more requests with a body on its way than it may, if such a refusal
// waits for the body or takes a request without one, if it counts another address, or if a slot is
// not free again once a body has arrived.
#[tokio::test]
async fn an_address_holds_only_so_many_bodies_on_their_way() {
    const LENGTH: usize = 2;

    let log = LogCapture::default();
    let server = TestServer::new_with_log(log.logger()).await;
    let from = |address: &str| format!("Connection: close\r\nX-Forwarded-For: {address}\r\n");
    let send = async |address: &str| server.send_head(ENDPOINT, &from(address), LENGTH).await;
    let address = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
    let _others = server.hold_bodies(address.into(), BODIES_AT_ONCE - 2);
    let ((), took) = on_paused_time(async {
        let mut held = join_all(["2001:db8::1", "2001:db8::2"].map(send)).await;
        // The server has seen them all once it answers a request that came after them.
        let ok = async || {
            let ok = server.client.get(server.api_url("/v0/server/version"));
            let ok = ok.header("X-Forwarded-For", "2001:db8::1").send().await;
            assert_eq!(ok.expect("Request failed").status(), StatusCode::OK);
        };
        ok().await;

        let (status, body) = read_answer(send("2001:db8::3").await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(body.contains(r#""error_code": "server_busy""#), "{body}");
        assert_logged(
            &log,
            StatusCode::SERVICE_UNAVAILABLE,
            &format!("{BODIES_AT_ONCE} request bodies are still on their way"),
        );
        ok().await;

        finish(send("2001:db8:0:1::1").await).await;
        finish(held.pop().expect("No request")).await;
        finish(send("2001:db8::3").await).await;
    })
    .await;
    assert!(took < PAUSE, "a refusal waited: {took:?}");
}

// Fails if a request that comes with its whole body is refused for the bodies of others, also when
// the server does not read all of it at once.
#[tokio::test]
async fn a_body_that_has_arrived_needs_no_slot() {
    let server = TestServer::new().await;
    let _others = server.hold_bodies(Ipv4Addr::LOCALHOST.into(), BODIES_AT_ONCE);
    let ((), took) = on_paused_time(async {
        let (status, body) = read_answer(server.send_head(ENDPOINT, "", 100).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

        let long = format!("{}[]", " ".repeat(1 << 16));
        for (header, body) in [
            ("Content-Length: 2", "[]"),
            (&format!("Content-Length: {}", long.len()), &long),
            ("Transfer-Encoding: chunked", "2\r\n[]\r\n0\r\n\r\n"),
        ] {
            let request = format!(
                "{ENDPOINT} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n{header}\r\n\r\n{body}"
            );
            at_once(async { assert_read(server.send(&request).await).await }).await;
        }
    })
    .await;
    assert!(took < PAUSE, "an answer waited: {took:?}");
}

/// What `work` gives while paused time stands still, since the runtime is never idle.
async fn at_once<F>(work: F) -> F::Output
where
    F: Future,
{
    let never_idle = poll_fn(|cx| {
        cx.waker().wake_by_ref();
        Poll::<Infallible>::Pending
    });
    match select(pin!(work), never_idle).await {
        Either::Left((output, _)) => output,
        Either::Right((never, _)) => match never {},
    }
}

/// Sends the 2 bytes of a body, and reads that the server has read them.
#[expect(clippy::expect_used, reason = "test helper with a raw connection")]
async fn finish(mut socket: TcpStream) {
    socket.write_all(b"[]").await.expect("Failed to send");
    assert_read(socket).await;
}

/// Fails unless the server has read the 2 bytes of a body, which are no run.
async fn assert_read(socket: TcpStream) {
    let (status, body) = read_answer(socket).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("unable to parse JSON body"), "{body}");
}

// Fails if a request waits for a body that its endpoint does not read, or that it is refused
// before, if its connection stays open, or if such a request counts beside the bodies on their way.
#[tokio::test]
async fn a_body_that_is_not_read_holds_nothing() {
    let server = TestServer::new().await;
    let _others = server.hold_bodies(Ipv4Addr::LOCALHOST.into(), BODIES_AT_ONCE);
    let ((), took) = on_paused_time(async {
        let (status, body) = read_answer(server.send_head(ENDPOINT, "", 100).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

        for (request, status) in [
            // It takes no body.
            ("GET /v0/server/version", StatusCode::OK),
            ("DELETE /v0/auth/session", StatusCode::UNAUTHORIZED),
            // Nothing is there.
            ("POST /v0/nowhere", StatusCode::NOT_FOUND),
            ("PUT /v0/server/version", StatusCode::METHOD_NOT_ALLOWED),
            // Its path, its project, or its missing token is refused first.
            (
                "POST /v0/auth/providers/nowhere/start",
                StatusCode::BAD_REQUEST,
            ),
            ("POST /v0/organizations", StatusCode::UNAUTHORIZED),
            #[cfg(feature = "plus")]
            (
                "PATCH /v0/projects/some-project/reports/00000000-0000-0000-0000-000000000000/uploads/00000000-0000-0000-0000-000000000000?offset=0",
                StatusCode::NOT_FOUND,
            ),
            #[cfg(feature = "plus")]
            (
                "PUT /v2/some-project/manifests/latest",
                StatusCode::UNAUTHORIZED,
            ),
        ] {
            let (answered, body) = read_answer(server.send_head(request, "", 100).await).await;
            assert_eq!(answered, status, "{request}: {body}");
        }
    })
    .await;
    assert!(took < PAUSE, "an answer waited: {took:?}");
}

// Fails if a request over HTTP/2 whose body stops goes on, or if it takes the connection with it.
#[tokio::test]
async fn a_body_that_stops_ends_its_stream_and_not_its_http2_connection() {
    let log = LogCapture::default();
    let server = TestServer::new_with_log(log.logger()).await;
    let client = reqwest::Client::builder()
        .http2_prior_knowledge()
        .build()
        .expect("Failed to build the client");
    let (stopped, took) = on_paused_time(async {
        let never = stream::pending::<Result<Frame<Bytes>, std::io::Error>>();
        let stopped = client
            .post(server.api_url("/v0/run"))
            .body(reqwest::Body::wrap(http_body_util::StreamBody::new(never)))
            .send();
        stopped.await.expect("Request failed").status()
    })
    .await;
    assert_eq!(stopped, StatusCode::REQUEST_TIMEOUT);
    assert!(ended_at(PAUSE, took), "{took:?}");
    let after = client.get(server.api_url("/v0/server/version")).send();
    assert_eq!(
        after.await.expect("Request failed").status(),
        StatusCode::OK
    );
    let connections = log
        .lines()
        .iter()
        .filter(|line| line.starts_with("accepted connection"))
        .count();
    assert_eq!(connections, 1, "the stream took its connection with it");
}
