//! The loopback redirect (RFC 8252, section 7.3): a listener on a free port of this machine that
//! the browser returns to with the authorization code.

use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use bencher_json::OAuthCode;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};
use url::Url;

use super::oauth::{Metadata, error_param, host_key, is_issuer, query_param};

const CALLBACK_PATH: &str = "/callback";
/// How long the CLI waits for the browser, longer than a request to connect stays open.
const WAIT: Duration = Duration::from_mins(15);
/// How long the listener waits for a connection's request, so one that sends nothing, as a
/// browser's preconnect may, never holds off the redirect.
const READ_WAIT: Duration = Duration::from_secs(3);
/// The most of a request the listener reads.
const MAX_HEAD: usize = 16 * 1024;
const ACCESS_DENIED: &str = "access_denied";

const SIGNED_IN: Page = Page {
    title: "Bencher CLI is signed in",
    line: "You can close this tab.",
};
const NOT_SIGNED_IN: Page = Page {
    title: "Bencher CLI is not signed in",
    line: "Return to the terminal.",
};

#[derive(thiserror::Error, Debug)]
pub enum LoopbackError {
    #[error("Failed to listen for the browser on this machine: {0}")]
    Bind(io::Error),
    #[error("Failed to read the browser's answer: {0}")]
    Accept(io::Error),
    #[error("Timed out waiting for the browser. Run `bencher auth login` again.")]
    Timeout,
    #[error(
        "The browser's answer did not match this sign-in request, so it was refused. Run `bencher auth login` again."
    )]
    StateMismatch,
    #[error(
        "The browser's answer did not come from {0}, so the CLI did not sign in. Check that `--host` or `BENCHER_HOST` is your Bencher server, then run `bencher auth login` again."
    )]
    Issuer(String),
    #[error(
        "The browser's answer does not say that it came from {0}, so the CLI did not sign in. Check that `--host` or `BENCHER_HOST` is your Bencher server, then run `bencher auth login` again."
    )]
    NoIssuer(String),
    #[error("The sign-in was denied in the browser.")]
    Denied,
    #[error("The sign-in was refused: {0}")]
    Refused(String),
    #[error("The browser's answer has no valid code.")]
    NoCode,
}

impl LoopbackError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::Bind(..)
            | Self::Accept(..)
            | Self::Timeout
            | Self::StateMismatch
            | Self::NoCode => CliCode::Cli(CliErrorCode::BrowserSignInFailed),
            Self::Issuer(..) | Self::NoIssuer(..) => {
                CliCode::Cli(CliErrorCode::ServerAnswerInvalid)
            },
            Self::Denied => CliCode::Cli(CliErrorCode::SignInDenied),
            Self::Refused(..) => CliCode::Cli(CliErrorCode::SignInRefused),
        }
    }
}

pub struct Loopback {
    listener: TcpListener,
    redirect_uri: String,
    read_wait: Duration,
}

impl Loopback {
    /// Listen on a free port of `127.0.0.1`, or of `[::1]` where that fails.
    pub async fn bind() -> Result<Self, LoopbackError> {
        let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await {
            Ok(listener) => listener,
            Err(_err) => TcpListener::bind((Ipv6Addr::LOCALHOST, 0))
                .await
                .map_err(LoopbackError::Bind)?,
        };
        let redirect_uri = match listener.local_addr().map_err(LoopbackError::Bind)? {
            SocketAddr::V4(addr) => format!("http://{addr}{CALLBACK_PATH}"),
            SocketAddr::V6(addr) => {
                format!("http://[{}]:{}{CALLBACK_PATH}", addr.ip(), addr.port())
            },
        };
        Ok(Self {
            listener,
            redirect_uri,
            read_wait: READ_WAIT,
        })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Wait for the browser to return with the answer to the request whose `state` this is, and
    /// show it a page that says how it went. An answer that names another server than the one of
    /// `metadata` is refused (RFC 9207).
    pub async fn code(&self, state: &str, metadata: &Metadata) -> Result<OAuthCode, LoopbackError> {
        tokio::time::timeout(WAIT, self.answer(state, metadata))
            .await
            .map_err(|_elapsed| LoopbackError::Timeout)?
    }

    async fn answer(&self, state: &str, metadata: &Metadata) -> Result<OAuthCode, LoopbackError> {
        loop {
            let (mut stream, _addr) = self
                .listener
                .accept()
                .await
                .map_err(LoopbackError::Accept)?;
            // Anything else the browser asks for, such as an icon, is not found.
            let request = tokio::time::timeout(self.read_wait, callback(&mut stream)).await;
            let Some(url) = request.ok().flatten() else {
                respond(&mut stream, "404 Not Found", &NOT_SIGNED_IN).await;
                continue;
            };
            let answer = judge(&url, state, metadata);
            let page = if answer.is_ok() {
                &SIGNED_IN
            } else {
                &NOT_SIGNED_IN
            };
            respond(&mut stream, "200 OK", page).await;
            return answer;
        }
    }
}

/// The URL of a request for the callback path, from a request line that was read whole.
async fn callback(stream: &mut TcpStream) -> Option<Url> {
    let mut head = Vec::new();
    let mut buf = [0; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") && head.len() < MAX_HEAD {
        let read = stream.read(&mut buf).await.ok()?;
        if read == 0 {
            break;
        }
        head.extend_from_slice(buf.get(..read)?);
    }
    let head = String::from_utf8_lossy(&head);
    let mut request_line = head.lines().next()?.split(' ');
    // The version comes after the target, so a line without one was read in part.
    let (method, target, _version) = (
        request_line.next()?,
        request_line.next()?,
        request_line.next()?,
    );
    let url = Url::parse(&format!("http://loopback{target}")).ok()?;
    (method == "GET" && url.path() == CALLBACK_PATH).then_some(url)
}

/// The code the answer carries, if it is the answer of this server to this request.
fn judge(url: &Url, state: &str, metadata: &Metadata) -> Result<OAuthCode, LoopbackError> {
    if query_param(url, "state").as_deref() != Some(state) {
        return Err(LoopbackError::StateMismatch);
    }
    let Metadata {
        host,
        iss_supported,
    } = metadata;
    // A parameter comes once at most (RFC 6749, section 3.1), so every `iss` must be this server's.
    let issuers: Vec<_> = url
        .query_pairs()
        .filter(|(name, _)| name == "iss")
        .map(|(_, issuer)| issuer)
        .collect();
    if *iss_supported && issuers.is_empty() {
        return Err(LoopbackError::NoIssuer(host_key(host)));
    }
    if !issuers.iter().all(|issuer| is_issuer(issuer, host)) {
        return Err(LoopbackError::Issuer(host_key(host)));
    }
    if let Some(error) = error_param(url) {
        return Err(if error == ACCESS_DENIED {
            LoopbackError::Denied
        } else {
            LoopbackError::Refused(error)
        });
    }
    query_param(url, "code")
        .and_then(|code| code.parse().ok())
        .ok_or(LoopbackError::NoCode)
}

struct Page {
    title: &'static str,
    line: &'static str,
}

async fn respond(stream: &mut TcpStream, status: &str, page: &Page) {
    let Page { title, line } = page;
    let body = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>
:root {{ color-scheme: light dark; }}
body {{ margin: 0; min-height: 100vh; display: flex; align-items: center; justify-content: center; font-family: system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; background: #ffffff; color: #1f1f1f; }}
main {{ text-align: center; padding: 1.5rem; }}
h1 {{ font-size: 1.5rem; font-weight: 600; margin: 0 0 0.5rem; }}
p {{ margin: 0; }}
@media (prefers-color-scheme: dark) {{ body {{ background: #1f1f1f; color: #f5f5f5; }} }}
</style>
</head>
<body><main><h1>{title}</h1><p>{line}</p></main></body>
</html>
"#
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ignored = stream.write_all(response.as_bytes()).await;
    let _ignored = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = "af0ifjsldkj";
    const CODE: &str = "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
    const OTHER_CODE: &str = "bencher_code_hGf0Lj5Kz1Wv8Ut4Sr7Qp2Nm9Yx3Ba";
    const HOST: &str = "https://api.bencher.example";
    const OTHER: &str = "https://other.example";

    fn answer(query: &str) -> Url {
        Url::parse(&format!("http://127.0.0.1:1/callback?{query}")).expect("Invalid URL")
    }

    /// A code for this request, with each `iss`.
    fn answer_from(issuers: &[&str]) -> Url {
        let mut url = answer(&format!("code={CODE}&state={STATE}"));
        url.query_pairs_mut()
            .extend_pairs(issuers.iter().map(|issuer| ("iss", issuer)));
        url
    }

    fn metadata(iss_supported: bool) -> Metadata {
        Metadata {
            host: HOST.parse().expect("Invalid host"),
            iss_supported,
        }
    }

    /// The code the listener takes from a browser that sends each request on a connection of its
    /// own, then closes it.
    async fn code_from(requests: &[&str]) -> OAuthCode {
        let loopback = Loopback::bind().await.expect("Failed to bind");
        let address = loopback.listener.local_addr().expect("No address");
        for request in requests {
            let mut stream = TcpStream::connect(address).await.expect("Failed to open");
            stream
                .write_all(request.as_bytes())
                .await
                .expect("Failed to send");
        }
        tokio::time::timeout(
            Duration::from_secs(10),
            loopback.code(STATE, &metadata(false)),
        )
        .await
        .expect("No answer was taken")
        .expect("The answer was refused")
    }

    #[test]
    fn judge_takes_the_code_of_this_request() {
        let code = judge(&answer_from(&[]), STATE, &metadata(false));
        assert_eq!(code.expect("code").as_ref(), CODE);
    }

    #[test]
    fn judge_refuses_another_state() {
        for query in [format!("code={CODE}&state=other"), format!("code={CODE}")] {
            assert!(matches!(
                judge(&answer(&query), STATE, &metadata(false)),
                Err(LoopbackError::StateMismatch)
            ));
        }
    }

    #[test]
    fn judge_refuses_another_issuer() {
        for iss_supported in [true, false] {
            for issuers in [&[OTHER][..], &[HOST, OTHER], &[OTHER, HOST], &[""]] {
                assert!(
                    matches!(
                        judge(&answer_from(issuers), STATE, &metadata(iss_supported)),
                        Err(LoopbackError::Issuer(_))
                    ),
                    "{iss_supported} {issuers:?}"
                );
            }
        }
    }

    #[test]
    fn judge_takes_its_own_issuer() {
        for iss_supported in [true, false] {
            for issuer in [
                HOST,
                "https://api.bencher.example/",
                "http://api.bencher.example",
            ] {
                let _code = judge(&answer_from(&[issuer]), STATE, &metadata(iss_supported))
                    .unwrap_or_else(|err| panic!("{iss_supported} {issuer}: {err}"));
            }
        }
    }

    #[test]
    fn judge_misses_only_a_promised_issuer() {
        assert!(matches!(
            judge(&answer_from(&[]), STATE, &metadata(true)),
            Err(LoopbackError::NoIssuer(_))
        ));
        let _code = judge(&answer_from(&[]), STATE, &metadata(false)).expect("Refused no iss");
    }

    // A connection that opens and sends nothing, as a browser's preconnect may, never holds off the
    // redirect.
    #[tokio::test]
    async fn an_idle_connection_never_holds_off_the_redirect() {
        let loopback = Loopback {
            read_wait: Duration::from_millis(250),
            ..Loopback::bind().await.expect("Failed to bind")
        };
        let address = loopback.listener.local_addr().expect("No address");
        let idle = TcpStream::connect(address).await.expect("Failed to open");
        let browser = async {
            let mut stream = TcpStream::connect(address).await.expect("Failed to open");
            let request = format!(
                "GET {CALLBACK_PATH}?code={CODE}&state={STATE} HTTP/1.1\r\nHost: {address}\r\n\r\n"
            );
            stream
                .write_all(request.as_bytes())
                .await
                .expect("Failed to send");
            let mut page = String::new();
            stream
                .read_to_string(&mut page)
                .await
                .expect("Failed to read");
            page
        };

        let metadata = metadata(false);
        let (code, page) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(loopback.code(STATE, &metadata), browser)
        })
        .await
        .expect("The idle connection held off the redirect");

        assert_eq!(code.expect("code").as_ref(), CODE);
        assert!(page.contains(SIGNED_IN.title), "{page}");
        drop(idle);
    }

    // An answer that was read in part is no answer, whether the listener stops at its limit or the
    // browser stops sending: the listener waits on for a whole one.
    #[tokio::test]
    async fn an_answer_read_in_part_is_no_answer() {
        let part = format!("GET {CALLBACK_PATH}?code={OTHER_CODE}&state={STATE}");
        let to_the_limit = "a".repeat(MAX_HEAD - part.len() - "&pad=".len());
        let past_the_limit = format!("{part}&pad={to_the_limit}&iss={OTHER} HTTP/1.1\r\n\r\n");
        let whole = format!("GET {CALLBACK_PATH}?code={CODE}&state={STATE} HTTP/1.1\r\n\r\n");
        for request in [past_the_limit, part] {
            let code = code_from(&[&request, &whole]).await;
            assert_eq!(code.as_ref(), CODE, "{} bytes", request.len());
        }
    }

    // The head may pass the limit after a whole request line: a browser sends the cookies of every
    // port of this machine.
    #[tokio::test]
    async fn an_answer_with_a_long_head_is_taken() {
        let cookie = "a".repeat(MAX_HEAD);
        let request = format!(
            "GET {CALLBACK_PATH}?code={CODE}&state={STATE} HTTP/1.1\r\nCookie: a={cookie}\r\n\r\n"
        );
        assert_eq!(code_from(&[&request]).await.as_ref(), CODE);
    }

    #[test]
    fn judge_reads_a_refusal() {
        let denied = format!("error=access_denied&state={STATE}");
        assert!(matches!(
            judge(&answer(&denied), STATE, &metadata(false)),
            Err(LoopbackError::Denied)
        ));
        let other = format!("error=server_error&state={STATE}");
        assert!(matches!(
            judge(&answer(&other), STATE, &metadata(false)),
            Err(LoopbackError::Refused(_))
        ));
        let another_server = format!("{denied}&iss={OTHER}");
        assert!(matches!(
            judge(&answer(&another_server), STATE, &metadata(false)),
            Err(LoopbackError::Issuer(_))
        ));
    }
}
