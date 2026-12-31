#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test of the `bencher` binary"
)]
//! The CLI through a proxy that answers for the API served in this process.

use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::watch,
    task::JoinSet,
};

use crate::{
    artifacts::{BIN, BMF, WAIT, all, assert_failure, assert_success, fixture},
    run_replay::REGRESSION,
};

/// The end of the path that a run is sent to.
pub const RUN: &str = "/v0/run";
const NO_ANSWER: &str =
    "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
const TIMED_OUT: &str = "HTTP/1.1 504 Gateway Timeout\r\ncontent-type: text/html\r\ncontent-length: 15\r\nconnection: close\r\n\r\nGateway Timeout";
const REFUSED: &str = "HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: 23\r\nconnection: close\r\n\r\n{\"message\":\"Forbidden\"}";
/// The waits between the attempts are 1 second each.
const RETRY: [&str; 2] = ["--max-retry-after", "1"];

// Fails if a proxy's answer for an API that is away stops the run, or if the run stores its report
// more or less than once.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_is_stored_once_the_api_is_back() {
    let fixture = fixture("proxy-away").await;
    let proxy = Proxy::start(&fixture.server.url, RUN, &[Fault::Away, Fault::Away]).await;
    let output = fixture
        .run(proxy.url(), &[&RETRY[..], &[BMF]].concat())
        .await;
    assert_success(&output);
    assert_eq!(proxy.requests(), 3);
    assert_eq!(fixture.reports().await.len(), 1);
}

// Fails if a report that the API stored, but whose answer the proxy lost, is stored again.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_whose_answer_is_lost_is_stored_once() {
    let fixture = fixture("proxy-lost").await;
    let proxy = Proxy::start(&fixture.server.url, RUN, &[Fault::Lost]).await;
    let output = fixture
        .run(proxy.url(), &[&RETRY[..], &[BMF]].concat())
        .await;
    assert_success(&output);
    assert_eq!(proxy.requests(), 2);
    assert_eq!(fixture.reports().await.len(), 1);
}

// Fails if a run passes `--error-on-alert`, or stores its report again, when the proxy does not wait
// for the API: the run meets its own first try, which has yet to store the iteration with the alert.
#[tokio::test(flavor = "multi_thread")]
async fn a_regression_fails_the_run_also_when_the_proxy_does_not_wait() {
    let fixture = fixture("proxy-timeout").await;
    let server = &fixture.server;
    let direct = fixture.run(&server.url, &REGRESSION).await;
    assert_eq!(direct.status.code(), Some(1), "{direct:?}");

    let proxy = Proxy::start(&server.url, RUN, &[Fault::TimedOut]).await;
    let args = [&RETRY[..], &REGRESSION].concat();
    let mut before_the_report = server.hold_the_writer().await;
    let (output, ()) = tokio::join!(fixture.run(proxy.url(), &args), async {
        before_the_report.until_queued(1).await;
        // The writer is a FIFO lock, so this hold begins after the report's row, before its results.
        let (before_the_results, ()) = tokio::join!(server.hold_the_writer(), async {
            drop(before_the_report);
        });
        proxy.sent(3).await;
        assert_eq!(fixture.reports().await.len(), 2);
        drop(before_the_results);
    });

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = all(&output);
    assert!(text.contains("Error Code: alerts_detected"), "{text}");
    assert_eq!(fixture.reports().await.len(), 2);
}

// Fails if a run that ends with the proxy's answer does not say so, or gives the code of a server
// of another version.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_only_the_proxy_answers_says_so() {
    let fixture = fixture("proxy-only").await;
    let proxy = Proxy::start(&fixture.server.url, RUN, &[Fault::Away, Fault::Away]).await;
    let output = fixture
        .run(
            proxy.url(),
            &[&RETRY[..], &["--attempts", "2", BMF]].concat(),
        )
        .await;
    assert_failure(&output);
    let text = all(&output);
    assert!(
        text.contains(
            "Failed to send (attempts: 2). The last answer, 503 Service Unavailable, was not a Bencher API error."
        ),
        "{text}"
    );
    assert!(text.contains("Error Code: api_unreachable"), "{text}");
    assert_eq!(fixture.reports().await.len(), 0);
}

// Fails if a command prints the refusal of a proxy as its result.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_the_proxy_refuses_fails() {
    let fixture = fixture("proxy-refused").await;
    let slug: &str = fixture.project.slug.as_ref();
    let proxy = Proxy::start(&fixture.server.url, slug, &[Fault::Refused]).await;
    let output = Command::new(BIN)
        .current_dir(fixture.dir.path())
        .env("HOME", fixture.dir.path())
        .envs([crate::ROOT_CERTS])
        .args(["project", "view", "--host", proxy.url(), slug])
        .output()
        .await
        .expect("The CLI failed to run");
    assert_failure(&output);
    assert!(output.stdout.is_empty(), "{output:?}");
    let text = all(&output);
    assert!(
        text.contains("Request failed. The answer, 403 Forbidden, was not a Bencher API error."),
        "{text}"
    );
    assert!(text.contains("Error Code: api_response_invalid"), "{text}");
    assert_eq!(proxy.requests(), 1);
}

/// What a [`Proxy`] does with a request for the API.
#[derive(Clone, Copy)]
pub enum Fault {
    /// The API does not get it.
    Away,
    /// The API gets it, and its answer is lost.
    Lost,
    /// The API gets it, and the proxy does not wait for its answer.
    TimedOut,
    /// The API does not get it, and the proxy answers with JSON of its own.
    Refused,
}

/// A proxy to the API that meets the first requests to a path with its `faults`, 1 each, and relays
/// the rest.
pub struct Proxy {
    url: String,
    requests: watch::Receiver<usize>,
    _tasks: JoinSet<()>,
}

impl Proxy {
    /// A proxy to `upstream` whose `faults` are for the requests to a path that ends with `path`.
    pub async fn start(upstream: &str, path: &str, faults: &'static [Fault]) -> Self {
        let upstream = upstream.trim_start_matches("http://").to_owned();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Failed to bind");
        let url = format!("http://{}", listener.local_addr().expect("No address"));
        let path = format!("{path} HTTP/1.1");
        let (sender, requests) = watch::channel(0);
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let mut faults = faults.iter().copied();
            let mut connections = JoinSet::new();
            while let Ok((mut client, _)) = listener.accept().await {
                let request = read_request(&mut client).await;
                let line = request.split(|byte| *byte == b'\r').next();
                let fault = if line.is_some_and(|line| line.ends_with(path.as_bytes())) {
                    sender.send_modify(|requests| *requests += 1);
                    faults.next()
                } else {
                    None
                };
                let server = TcpStream::connect(&upstream)
                    .await
                    .expect("Failed to connect");
                connections.spawn(relay(client, server, request, fault));
            }
        });
        Self {
            url,
            requests,
            _tasks: tasks,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// How many requests to the path were sent.
    fn requests(&self) -> usize {
        *self.requests.borrow()
    }

    /// Wait until `count` requests to the path were sent.
    pub async fn sent(&self, count: usize) {
        let mut requests = self.requests.clone();
        tokio::time::timeout(WAIT, requests.wait_for(|requests| *requests >= count))
            .await
            .expect("The CLI did not send its request again")
            .expect("The proxy is gone");
    }
}

/// A whole request: its head, and the body that its `content-length` declares.
async fn read_request(client: &mut TcpStream) -> Vec<u8> {
    const END: &[u8] = b"\r\n\r\n";
    let mut request = Vec::new();
    loop {
        if let Some(end) = request.windows(END.len()).position(|bytes| bytes == END) {
            let head = String::from_utf8_lossy(request.get(..end).expect("Short head"));
            let length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, length)| {
                    length.trim().parse::<usize>().expect("Invalid length")
                });
            if request.len() >= end + END.len() + length {
                return request;
            }
        }
        let read = client.read_buf(&mut request).await.expect("Failed to read");
        if read == 0 {
            return request;
        }
    }
}

async fn relay(
    mut client: TcpStream,
    mut server: TcpStream,
    request: Vec<u8>,
    fault: Option<Fault>,
) {
    let answer = match fault {
        Some(Fault::Away) => NO_ANSWER,
        Some(Fault::Refused) => REFUSED,
        Some(Fault::Lost) => {
            server.write_all(&request).await.expect("Failed to send");
            // The API answers once it has stored the report.
            let _first = server.read_u8().await.expect("No answer");
            NO_ANSWER
        },
        Some(Fault::TimedOut) => {
            server.write_all(&request).await.expect("Failed to send");
            client
                .write_all(TIMED_OUT.as_bytes())
                .await
                .expect("Failed to answer");
            // The API can drop a request whose connection ends before it has read it.
            let _first = server.read_u8().await;
            return;
        },
        None => {
            let end = request
                .windows(2)
                .position(|bytes| bytes == b"\r\n")
                .expect("No request line");
            let (line, rest) = request.split_at(end);
            // The API then ends the connection with its answer, so each request has its own.
            let request = [line, b"\r\nconnection: close", rest].concat();
            server.write_all(&request).await.expect("Failed to send");
            let _copied = tokio::io::copy(&mut server, &mut client).await;
            return;
        },
    };
    client
        .write_all(answer.as_bytes())
        .await
        .expect("Failed to answer");
}
