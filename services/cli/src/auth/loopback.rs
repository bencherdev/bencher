//! The loopback redirect (RFC 8252, section 7.3): a listener on a free port of this machine that
//! the browser returns to with the authorization code.

use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    ops::Range,
    time::Duration,
};

use bencher_json::OAuthCode;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    time::{Instant, timeout_at},
};
use url::Url;

use super::oauth::{Metadata, error_param, host_key, is_issuer, query_param};

const CALLBACK_PATH: &str = "/callback";
/// How long the listener waits for a connection's request, so one that sends nothing, as a
/// browser's preconnect may, never holds off the redirect.
const READ_WAIT: Duration = Duration::from_secs(3);
/// The most of a request the listener reads.
const MAX_HEAD: usize = 16 * 1024;
const ACCESS_DENIED: &str = "access_denied";
/// Ports that no system gives to a connection by itself: Linux begins at 32768, and macOS and
/// Windows at 49152.
const KEPT_PORTS: Range<u16> = 20_000..32_000;
/// How many of those ports the CLI tries.
const KEPT_PORT_TRIES: u32 = 8;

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
    #[error("Timed out waiting for the browser. Run `{command}` again.")]
    Timeout { command: &'static str },
    #[error(
        "The browser's answer did not match this sign-in request, so it was refused. Run `{command}` again."
    )]
    StateMismatch { command: &'static str },
    #[error(
        "The browser's answer did not come from {host}, so the CLI did not sign in. Check that `--host` or `BENCHER_HOST` is your Bencher server, then run `{command}` again."
    )]
    Issuer { host: String, command: &'static str },
    #[error(
        "The browser's answer does not say that it came from {host}, so the CLI did not sign in. Check that `--host` or `BENCHER_HOST` is your Bencher server, then run `{command}` again."
    )]
    NoIssuer { host: String, command: &'static str },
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
            | Self::Timeout { .. }
            | Self::StateMismatch { .. }
            | Self::NoCode => CliCode::Cli(CliErrorCode::BrowserSignInFailed),
            Self::Issuer { .. } | Self::NoIssuer { .. } => {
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
    /// The command that listens, for its errors.
    command: &'static str,
    /// Where the browser goes after a good answer, in place of a page of the CLI's own.
    landing: Option<Url>,
    read_wait: Duration,
}

impl Loopback {
    /// Listen on a free port of `127.0.0.1`, or of `[::1]` where that fails.
    pub async fn bind(command: &'static str) -> Result<Self, LoopbackError> {
        let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await {
            Ok(listener) => listener,
            Err(_err) => TcpListener::bind((Ipv6Addr::LOCALHOST, 0))
                .await
                .map_err(LoopbackError::Bind)?,
        };
        Self::on(listener, command)
    }

    /// Listen on a port that is still free, as far as anybody can know, when a later run listens
    /// there again with [`Self::bind_again`].
    pub async fn bind_to_keep(command: &'static str) -> Result<Self, LoopbackError> {
        for _ in 0..KEPT_PORT_TRIES {
            let port = rand::random_range(KEPT_PORTS);
            if let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
                return Self::on(listener, command);
            }
        }
        Self::bind(command).await
    }

    fn on(listener: TcpListener, command: &'static str) -> Result<Self, LoopbackError> {
        let redirect_uri = match listener.local_addr().map_err(LoopbackError::Bind)? {
            SocketAddr::V4(addr) => format!("http://{addr}{CALLBACK_PATH}"),
            SocketAddr::V6(addr) => {
                format!("http://[{}]:{}{CALLBACK_PATH}", addr.ip(), addr.port())
            },
        };
        Ok(Self {
            listener,
            redirect_uri,
            command,
            landing: None,
            read_wait: READ_WAIT,
        })
    }

    /// Listen again for the answer to a request with this redirect URI, or none if the port is
    /// taken or the redirect goes to no port of this machine.
    pub async fn bind_again(command: &'static str, redirect_uri: &str) -> Option<Self> {
        let address = loopback_address(redirect_uri)?;
        Some(Self {
            listener: TcpListener::bind(address).await.ok()?,
            redirect_uri: redirect_uri.to_owned(),
            command,
            landing: None,
            read_wait: READ_WAIT,
        })
    }

    /// Send the browser to this page after a good answer.
    pub fn landing(self, landing: Url) -> Self {
        Self {
            landing: Some(landing),
            ..self
        }
    }

    /// Whether a redirect URI leads to a port of this machine.
    pub fn is_for(redirect_uri: &str) -> bool {
        loopback_address(redirect_uri).is_some()
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Wait until `deadline`, if there is one, for the browser to return with the answer to the
    /// request whose `state` this is, and show it a page that says how it went. An answer that names
    /// another server than the one of `metadata` is refused (RFC 9207). A caller whose code came to
    /// nothing can wait for the next one.
    pub async fn code_until(
        &self,
        state: &str,
        metadata: &Metadata,
        deadline: Option<Instant>,
    ) -> Result<OAuthCode, LoopbackError> {
        let answer = self.answer(state, metadata);
        if let Some(deadline) = deadline {
            timeout_at(deadline, answer)
                .await
                .map_err(|_elapsed| LoopbackError::Timeout {
                    command: self.command,
                })?
        } else {
            answer.await
        }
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
            let answer = judge(&url, state, metadata, self.command);
            if let (Ok(_code), Some(landing)) = (&answer, &self.landing) {
                redirect(&mut stream, landing).await;
            } else {
                let page = if answer.is_ok() {
                    &SIGNED_IN
                } else {
                    &NOT_SIGNED_IN
                };
                respond(&mut stream, "200 OK", page).await;
            }
            return answer;
        }
    }
}

/// The address of a redirect URI that leads to this machine alone.
fn loopback_address(redirect_uri: &str) -> Option<SocketAddr> {
    let address: SocketAddr = redirect_uri
        .strip_prefix("http://")?
        .strip_suffix(CALLBACK_PATH)?
        .parse()
        .ok()?;
    address.ip().is_loopback().then_some(address)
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
fn judge(
    url: &Url,
    state: &str,
    metadata: &Metadata,
    command: &'static str,
) -> Result<OAuthCode, LoopbackError> {
    if query_param(url, "state").as_deref() != Some(state) {
        return Err(LoopbackError::StateMismatch { command });
    }
    let Metadata {
        host,
        iss_supported,
        ..
    } = metadata;
    // A parameter comes once at most (RFC 6749, section 3.1), so every `iss` must be this server's.
    let issuers: Vec<_> = url
        .query_pairs()
        .filter(|(name, _)| name == "iss")
        .map(|(_, issuer)| issuer)
        .collect();
    if *iss_supported && issuers.is_empty() {
        let host = host_key(host);
        return Err(LoopbackError::NoIssuer { host, command });
    }
    if !issuers.iter().all(|issuer| is_issuer(issuer, host)) {
        let host = host_key(host);
        return Err(LoopbackError::Issuer { host, command });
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
    send(stream, &response).await;
}

/// Send the browser on, to an address that holds no code.
async fn redirect(stream: &mut TcpStream, landing: &Url) {
    let response = format!(
        "HTTP/1.1 303 See Other\r\nLocation: {landing}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n"
    );
    send(stream, &response).await;
}

async fn send(stream: &mut TcpStream, response: &str) {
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
    const COMMAND: &str = "bencher test";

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
            setup_supported: false,
        }
    }

    /// The code the listener takes from a browser that sends each request on a connection of its
    /// own, then closes it.
    async fn code_from(requests: &[&str]) -> OAuthCode {
        let loopback = Loopback::bind(COMMAND).await.expect("Failed to bind");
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
            loopback.code_until(STATE, &metadata(false), None),
        )
        .await
        .expect("No answer was taken")
        .expect("The answer was refused")
    }

    #[test]
    fn judge_takes_the_code_of_this_request() {
        let code = judge(&answer_from(&[]), STATE, &metadata(false), COMMAND);
        assert_eq!(code.expect("code").as_ref(), CODE);
    }

    #[test]
    fn judge_refuses_another_state() {
        for query in [format!("code={CODE}&state=other"), format!("code={CODE}")] {
            assert!(matches!(
                judge(&answer(&query), STATE, &metadata(false), COMMAND),
                Err(LoopbackError::StateMismatch { .. })
            ));
        }
    }

    #[test]
    fn judge_refuses_another_issuer() {
        for iss_supported in [true, false] {
            for issuers in [&[OTHER][..], &[HOST, OTHER], &[OTHER, HOST], &[""]] {
                let judged = judge(
                    &answer_from(issuers),
                    STATE,
                    &metadata(iss_supported),
                    COMMAND,
                );
                assert!(
                    matches!(judged, Err(LoopbackError::Issuer { .. })),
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
                let answer = answer_from(&[issuer]);
                let _code = judge(&answer, STATE, &metadata(iss_supported), COMMAND)
                    .unwrap_or_else(|err| panic!("{iss_supported} {issuer}: {err}"));
            }
        }
    }

    #[test]
    fn judge_misses_only_a_promised_issuer() {
        let answer = answer_from(&[]);
        assert!(matches!(
            judge(&answer, STATE, &metadata(true), COMMAND),
            Err(LoopbackError::NoIssuer { .. })
        ));
        let _code = judge(&answer, STATE, &metadata(false), COMMAND).expect("Refused no iss");
    }

    // A connection that opens and sends nothing, as a browser's preconnect may, never holds off the
    // redirect.
    #[tokio::test]
    async fn an_idle_connection_never_holds_off_the_redirect() {
        let loopback = Loopback {
            read_wait: Duration::from_millis(250),
            ..Loopback::bind(COMMAND).await.expect("Failed to bind")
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
            tokio::join!(loopback.code_until(STATE, &metadata, None), browser)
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
            judge(&answer(&denied), STATE, &metadata(false), COMMAND),
            Err(LoopbackError::Denied)
        ));
        let other = format!("error=server_error&state={STATE}");
        assert!(matches!(
            judge(&answer(&other), STATE, &metadata(false), COMMAND),
            Err(LoopbackError::Refused(_))
        ));
        let another_server = format!("{denied}&iss={OTHER}");
        assert!(matches!(
            judge(&answer(&another_server), STATE, &metadata(false), COMMAND),
            Err(LoopbackError::Issuer { .. })
        ));
    }

    // Kills a port that the system can give to any connection before the next run listens there.
    #[tokio::test]
    async fn a_kept_port_is_none_that_the_system_gives_away() {
        let loopback = Loopback::bind_to_keep(COMMAND)
            .await
            .expect("Failed to bind");
        let address = loopback.listener.local_addr().expect("No address");
        assert!(KEPT_PORTS.contains(&address.port()), "{address}");
        // Linux gives the ports from here on to any connection
        assert_eq!(KEPT_PORTS.end.max(0x8000), 0x8000);
        let redirect_uri = loopback.redirect_uri().to_owned();
        assert!(
            Loopback::bind_again(COMMAND, &redirect_uri).await.is_none(),
            "the port is taken"
        );
        drop(loopback);
        let again = Loopback::bind_again(COMMAND, &redirect_uri).await;
        assert_eq!(
            again.expect("The port is free").redirect_uri(),
            redirect_uri
        );
    }

    // Kills a second run that listens where another machine can reach it, or for another request.
    #[test]
    fn a_redirect_uri_leads_to_this_machine() {
        for address in ["127.0.0.1:53682", "[::1]:53682"] {
            let bound = loopback_address(&format!("http://{address}{CALLBACK_PATH}"));
            assert_eq!(bound, Some(address.parse().expect("Invalid address")));
        }
        for redirect_uri in [
            "https://bencher.dev/auth/cli",
            "http://0.0.0.0:53682/callback",
            "http://192.0.2.1:53682/callback",
            "http://127.0.0.1:53682/other",
            "http://localhost:53682/callback",
        ] {
            assert_eq!(loopback_address(redirect_uri), None, "{redirect_uri}");
        }
    }
}
