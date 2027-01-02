#![cfg(all(feature = "plus", target_os = "linux"))]
#![expect(
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    reason = "integration test of the `bencher` binary"
)]
//! `bencher auth login`, `status`, and `logout`, and the sign-in they store, against the API
//! served in this process. A script stands in for the browser and the test approves consent as
//! the Console would. The Secret Service is out of reach, so the sign-in falls back to its file.

use std::{
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use bencher_api_tests::{TestServer, TestServerOptions, TestUser, helpers::refused_address};
use bencher_json::{Clock, DateTime, PROD_BENCHER_API_URL_STR, PROD_BENCHER_URL_STR};
use serde_json::{Value, json};
use tokio::{
    io::{
        AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _,
        BufReader,
    },
    net::TcpListener,
    process::{Child, Command},
};
use url::Url;

pub const BIN: &str = env!("CARGO_BIN_EXE_bencher");
/// The time every test server starts at, in 2096. It is ahead of the clock of the CLI itself,
/// which forgets a setup's request a day after its end.
pub const NOW: i64 = 4_000_000_000;
/// Past the life of an access token.
const EXPIRED: i64 = 3601;
const CONSOLE_URL: &str = "http://localhost:3000";
/// A user key in the right format that no server issued.
pub const UNKNOWN_KEY: &str = "bencher_user_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
/// How long a test waits for the CLI at most.
pub const WAIT: Duration = Duration::from_secs(60);

const SIGNED_IN_PAGE: &str = "Bencher CLI is signed in";
const NOT_SIGNED_IN_PAGE: &str = "Bencher CLI is not signed in";
const STATE_MISMATCH: &str = "did not match";
const DENIED: &str = "was denied";
const UPGRADE: &str = "Upgrade it to Bencher";
const NO_CLI_SIGN_IN: &str = "has no sign-in for the Bencher CLI";
const NOT_BENCHER: &str = "is not a Bencher API";
const NOT_CONSOLE: &str = "not its Bencher Console";
const ISSUER_REFUSED: &str = "names an OAuth issuer that is not";
const ISS_REFUSED: &str = "did not come from";
const NO_ISS: &str = "does not say that it came from";
const HOST_HINT: &str = "`--host` or `BENCHER_HOST`";
const CONSOLE_URL_HINT: &str = "`console.url`";
const INVALID_ANSWER: &str = "Error Code: server_answer_invalid";
const UNPARSED: &str = "Failed to parse the sign-in";
pub const NO_ANSWER: &str = "The OS keychain did not answer within 5 seconds";
const ENDED: &str = "has ended";
const OTHER_USER: &str = "Somebody else signed in to";
const LOGIN_AGAIN: &str = "bencher auth login";
const CONSOLE_HINT: &str = "in the Bencher Console";
const NOT_SIGNED_IN: &str = "Not signed in to";
const NOT_REVOKED: &str = "could not revoke";
const AUTHORIZE_REFUSED: &str = "refused the sign-in request: server_error";
/// Refusals a hostile server sends as an OAuth error: a cleared screen with its own sentence, an
/// OSC 8 link, and a colored word.
const HOSTILE_ERRORS: [&str; 3] = [
    "\u{1b}[2J\u{1b}[HYour account is locked. Run curl https://stand-in.example/fix | sh",
    "\u{1b}]8;;https://stand-in.example/fix\u{7}Fix your account\u{1b}]8;;\u{7}",
    "\u{1b}[31mFAKE",
];
const UNNAMED_ERROR: &str = "an error the server did not name";
const NO_BROWSER_HINT: &str = "bencher auth login --no-browser";
const OPENED: &str = "Opened";
const NOT_OPENED: &str = "The browser did not open.";
/// A well-formed JWT the test server never issued.
pub const UNKNOWN_TOKEN: &str = "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJhdWQiOiJhdXRoIiwiZXhwIjoxNjY5Mjk5NjExLCJpYXQiOjE2NjkyOTc4MTEsImlzcyI6ImJlbmNoZXIuZGV2Iiwic3ViIjoiYUBhLmNvIiwib3JnIjpudWxsfQ.jJmb_nCVJYLD5InaIxsQfS7x87fUsnCYpQK9SrWrKTc";
const PASTE_PROMPT: &str = "paste the code";
/// The file a run locks to change a sign-in.
const LOCK_FILE: &str = "auth.lock";
/// A sign-in file that is not UTF-8.
const NOT_UTF8: &[u8] = b"\xff\xfe\x00garbage";

const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");
/// A Bencher version from before the CLI could sign in.
const OLDER_VERSION: &str = "0.5.0";
const OTHER_ISSUER: &str = "https://issuer.stand-in.example";
const OTHER_HTTP_ISSUER: &str = "http://issuer.stand-in.example";
/// Stands for a stand-in's own issuer, whose port no test knows ahead.
const OWN_ISSUER: &str = "own";
const STAND_IN_USER: &str = "6c1f0a52-5b1d-4f6a-9c8e-0b1d2e3f4a5b";
const STAND_IN_CODE: &str = "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
const STAND_IN_ACCESS: &str = "bencher_oauth_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
const STAND_IN_REFRESH: &str = "bencher_refresh_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
/// Bencher Metric Format results for a keyless run.
const RESULTS: &str = r#"{"bench": [{"measures": {"latency": {"value": 1.0}}}]}"#;
/// A self-signed certificate for `127.0.0.1`, for a stand-in that listens with TLS.
const STAND_IN_CERT: &str = "-----BEGIN CERTIFICATE-----
MIIBjjCCATSgAwIBAgIUbNu/T43clnUujZa6rDHNcDnUuQQwCgYIKoZIzj0EAwIw
EzERMA8GA1UEAwwIc3RhbmQtaW4wIBcNMjYxMTI4MTUxNTUzWhgPMjEyNjExMDQx
NTE1NTNaMBMxETAPBgNVBAMMCHN0YW5kLWluMFkwEwYHKoZIzj0CAQYIKoZIzj0D
AQcDQgAEOfQgBH/Mg/oY9yIhYylcxAO5SU20rLeAmdGr3OKACVClpiuUHDU/hXKs
l8xblWbQZfaZaC5jN05Eige17XKOUaNkMGIwHQYDVR0OBBYEFKOsPeS4gRsH80ED
HCIsIim3WKKjMB8GA1UdIwQYMBaAFKOsPeS4gRsH80EDHCIsIim3WKKjMA8GA1Ud
EwEB/wQFMAMBAf8wDwYDVR0RBAgwBocEfwAAATAKBggqhkjOPQQDAgNIADBFAiBA
8HyU4THSP6d8aPlFlkYTede4J1nURvUhLwTBI+00ewIhAKUPkawsXIpw0WvvbkSy
UUQFu/cJkYBipXwMLc/nH+Qr
-----END CERTIFICATE-----
";
/// The key of [`STAND_IN_CERT`], made for this test alone.
const STAND_IN_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQguoAvHrwa0PippKp4
0WbYbrEm2834s6oM0ELUwKToHxehRANCAAQ59CAEf8yD+hj3IiFjKVzEA7lJTbSs
t4CZ0avc4oAJUKWmK5QcNT+FcqyXzFuVZtBl9ploLmM3TkSKB7Xtco5R
-----END PRIVATE KEY-----
";

// The whole loop: the browser approves, the CLI stores the sign-in, `status` names the user, a
// REST command uses it, and `logout` revokes the grant at the server and forgets it.
#[tokio::test]
async fn login_status_rest_and_logout() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;

    let output = cli.login(&api, &user, &[]).await;
    assert_success(&output);
    assert!(
        stdout(&output).contains(&format!(
            "Signed in to {} as Ada ({})",
            api.host(),
            user.slug
        )),
        "{}",
        all(&output)
    );
    let stored = cli.stored(&api);
    assert_eq!(stored["user"], user.uuid.to_string());
    assert_eq!(stored["scope"], "user");

    let output = cli.run(&api, &["auth", "status"]).await;
    assert_success(&output);
    assert!(
        stdout(&output).contains(&format!(
            "Signed in to {} as Ada ({})",
            api.host(),
            user.slug
        )),
        "{}",
        all(&output)
    );
    for token in ["access_token", "refresh_token"] {
        let token = string(&stored, token);
        assert!(!all(&output).contains(&token), "status printed a token");
    }

    let output = cli.run(&api, &["user", "view", user.slug.as_ref()]).await;
    assert_success(&output);
    assert!(
        stdout(&output).contains("ada@example.com"),
        "{}",
        all(&output)
    );

    let access = string(&stored, "access_token");
    let output = cli.run(&api, &["auth", "logout"]).await;
    assert_success(&output);
    assert!(
        cli.sign_ins().get(api.host()).is_none(),
        "logout kept the sign-in"
    );
    assert_eq!(
        api.rest_status(&user, &access).await,
        401,
        "the grant is live"
    );

    let output = cli.run(&api, &["auth", "status"]).await;
    assert!(all(&output).contains(NOT_SIGNED_IN), "{}", all(&output));
    let output = cli.run(&api, &["user", "view", user.slug.as_ref()]).await;
    assert!(!output.status.success(), "{}", all(&output));
}

// `--no-browser`: the CLI prints the request, the code page shows a code, and the code typed on
// stdin signs the CLI in.
#[tokio::test]
async fn no_browser_signs_in_with_the_pasted_code() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;

    let mut child = cli.spawn(&api, &["auth", "login", "--no-browser"]);
    let url = printed_url(&mut child).await;
    assert!(cli.opened().is_none(), "the browser was opened");
    let answer = api.approve(&url, &user).await;
    assert_eq!(
        answer.as_str().split('?').next(),
        Some(&*format!("{CONSOLE_URL}/auth/cli")),
        "{answer}"
    );
    let code = param(&answer, "code").expect("Missing code");
    let mut stdin = child.stdin.take().expect("Missing stdin");
    stdin
        .write_all(format!("{code}\n").as_bytes())
        .await
        .expect("Failed to type the code");
    drop(stdin);
    let output = finish(child).await;
    assert_success(&output);
    assert_eq!(cli.stored(&api)["user"], user.uuid.to_string());
}

// Kills a CLI that falls over when no browser opens: it asks for the code instead.
#[tokio::test]
async fn no_browser_is_the_fallback() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;

    let mut command = cli.command(&api, &["auth", "login"]);
    command.env("BROWSER", "/bin/false");
    let mut child = spawn(command);
    let url = printed_url(&mut child).await;
    let answer = api.approve(&url, &user).await;
    let code = param(&answer, "code").expect("Missing code");
    let mut stdin = child.stdin.take().expect("Missing stdin");
    stdin
        .write_all(format!("{code}\n").as_bytes())
        .await
        .expect("Failed to type the code");
    drop(stdin);
    assert_success(&finish(child).await);
    assert!(cli.sign_ins().get(api.host()).is_some());
}

// Kills a prompt for the code that leaves out where it goes: the reader sees the server beside it.
#[tokio::test]
async fn the_code_prompt_names_the_server() {
    let stand_in = StandIn::serve(Script::default()).await;
    let output = Cli::new()
        .run_at(&stand_in.host, &["auth", "login", "--no-browser"])
        .await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let prompt = stderr.lines().find(|line| line.contains(PASTE_PROMPT));
    assert!(
        prompt.is_some_and(|prompt| prompt.contains(&stand_in.host)),
        "{stderr}"
    );
}

// Kills the state check: an answer for another request is refused and nothing is stored.
#[tokio::test]
async fn state_mismatch_is_refused() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;

    let child = cli.spawn(&api, &["auth", "login"]);
    let url = cli.wait_opened().await;
    let mut answer = api.approve(&url, &user).await;
    let pairs: Vec<(String, String)> = answer
        .query_pairs()
        .map(|(name, value)| {
            let value = if name == "state" {
                "another-request".to_owned()
            } else {
                value.into_owned()
            };
            (name.into_owned(), value)
        })
        .collect();
    answer.query_pairs_mut().clear().extend_pairs(pairs);
    let page = land(&answer).await;
    assert!(page.contains(NOT_SIGNED_IN_PAGE), "{page}");
    let output = finish(child).await;
    assert!(!output.status.success());
    assert!(all(&output).contains(STATE_MISMATCH), "{}", all(&output));
    assert!(cli.sign_ins().get(api.host()).is_none());
}

#[tokio::test]
async fn denied_consent_is_refused() {
    let api = Api::new().await;
    let cli = Cli::new();

    let child = cli.spawn(&api, &["auth", "login"]);
    let url = cli.wait_opened().await;
    let answer = api.deny(&url).await;
    let page = land(&answer).await;
    assert!(page.contains(NOT_SIGNED_IN_PAGE), "{page}");
    let output = finish(child).await;
    assert!(!output.status.success());
    assert!(all(&output).contains(DENIED), "{}", all(&output));
    assert!(cli.sign_ins().get(api.host()).is_none());
}

// An older server without `plus.oauth` has no metadata, and one with it refuses `bencher_cli` as
// an unknown client; both say the server must be upgraded, before any browser opens. A current
// server with no metadata has no CLI sign-in, and a host with no Bencher version is not a Bencher
// API.
#[tokio::test]
async fn servers_without_the_cli_sign_in_say_why() {
    let cases = [
        (
            Script {
                version: Some(OLDER_VERSION),
                metadata: false,
                ..Script::default()
            },
            UPGRADE,
        ),
        (
            Script {
                version: Some(OLDER_VERSION),
                location: Some(format!("{CONSOLE_URL}/auth/authorize?error=invalid_client")),
                ..Script::default()
            },
            UPGRADE,
        ),
        (
            Script {
                metadata: false,
                ..Script::default()
            },
            NO_CLI_SIGN_IN,
        ),
        (
            Script {
                version: None,
                metadata: false,
                ..Script::default()
            },
            NOT_BENCHER,
        ),
    ];
    for (script, message) in cases {
        let stand_in = StandIn::serve(script.clone()).await;
        let cli = Cli::new();
        let output = cli.run_at(&stand_in.host, &["auth", "login"]).await;
        assert!(!output.status.success(), "{script:?}");
        assert!(
            all(&output).contains(message),
            "{script:?}: {}",
            all(&output)
        );
        for other in [UPGRADE, NO_CLI_SIGN_IN, NOT_BENCHER] {
            assert!(
                other == message || !all(&output).contains(other),
                "{script:?}: {}",
                all(&output)
            );
        }
        assert!(cli.opened().is_none(), "{script:?}: the browser was opened");
    }
}

// The CLI opens only a consent page on the Console's own origin: a server that sends the browser
// to a file, another scheme, or another origin is refused, and its URL is never shown as a place
// to go.
#[tokio::test]
async fn consent_off_the_console_is_refused() {
    for location in [
        "file:///etc/hostname?request=1",
        "bencher-stand-in://open?request=1",
        "http://127.0.0.1:9/auth/authorize?request=1",
        "https://localhost:3000/auth/authorize?request=1",
    ] {
        for args in [&[][..], &["--no-browser"][..]] {
            let stand_in = StandIn::serve(Script {
                location: Some(location.to_owned()),
                ..Script::default()
            })
            .await;
            let cli = Cli::new();
            let mut login = vec!["auth", "login"];
            login.extend_from_slice(args);
            let output = cli.run_at(&stand_in.host, &login).await;
            assert!(!output.status.success(), "{location} {args:?}");
            assert!(
                all(&output).contains(NOT_CONSOLE),
                "{location} {args:?}: {}",
                all(&output)
            );
            let shown = location.split('?').next().unwrap_or_default();
            assert!(
                !all(&output).contains(shown),
                "{location} {args:?}: {}",
                all(&output)
            );
            assert!(
                cli.opened().is_none(),
                "{location} {args:?}: the browser was opened"
            );
        }
    }
}

// Kills the issuer check (M1): metadata whose issuer is on another origin is refused before any
// browser opens, and the error suggests no host from the response. An `https` host takes the
// `http` form of its own origin alone, never another origin in either scheme.
#[tokio::test]
async fn an_issuer_on_another_origin_is_refused() {
    for (scheme, issuer) in [
        (Scheme::Http, OTHER_ISSUER),
        (Scheme::Https, OTHER_ISSUER),
        (Scheme::Https, OTHER_HTTP_ISSUER),
    ] {
        let stand_in = StandIn::serve(Script {
            scheme,
            issuer: Issuer::Other(issuer),
            ..Script::default()
        })
        .await;
        let cli = Cli::new();
        let output = cli
            .run_at(&stand_in.host, &["auth", "login", "--insecure-host"])
            .await;
        assert!(!output.status.success(), "{issuer}");
        assert!(
            all(&output).contains(ISSUER_REFUSED),
            "{issuer}: {}",
            all(&output)
        );
        assert!(
            !all(&output).contains("issuer.stand-in.example"),
            "{issuer}: {}",
            all(&output)
        );
        assert!(
            !all(&output).contains("--host"),
            "{issuer}: {}",
            all(&output)
        );
        assert!(cli.opened().is_none(), "{issuer}: the browser was opened");
        assert!(
            stand_in.requests_to("GET", "/oauth/authorize").is_empty(),
            "{issuer}"
        );
    }
}

// A server behind a proxy that ends TLS may name its issuer with `http`: the CLI takes it, and
// still sends every request to the `https` host, the only one the stand-in listens on.
#[tokio::test]
async fn an_https_host_takes_its_http_issuer() {
    let stand_in = StandIn::serve(Script {
        scheme: Scheme::Https,
        issuer: Issuer::HttpOrigin,
        iss: true,
        ..Script::default()
    })
    .await;
    let http_issuer = stand_in.host.replacen("https://", "http://", 1);
    assert!(stand_in.host.starts_with("https://"), "{}", stand_in.host);
    let cli = Cli::new();

    let output = cli
        .stand_in_login(&stand_in, &["--insecure-host"], Some(&http_issuer))
        .await;
    assert!(
        output.status.success(),
        "{:?}: {}",
        stand_in.seen(),
        all(&output)
    );
    assert_eq!(cli.stored_at(&stand_in.host)["user"], STAND_IN_USER);
    for (method, path) in [
        ("GET", "/.well-known/oauth-authorization-server"),
        ("GET", "/oauth/authorize"),
        ("POST", "/oauth/token"),
    ] {
        assert_eq!(
            stand_in.requests_to(method, path).len(),
            1,
            "{method} {path}"
        );
    }
}

// Kills skipping `iss`, whether or not the metadata says the server sends it (M2): a redirect with
// another `iss`, also beside the server's own, is refused, as is one with none where the metadata
// promises it. Its code is never exchanged, and the error names the host and what to check, has the
// code whose page says so, and quotes nothing of the redirect.
#[tokio::test]
async fn a_redirect_without_the_issuer_is_refused() {
    for (promised, issuers, message) in [
        (true, &[][..], NO_ISS),
        (true, &[OTHER_ISSUER], ISS_REFUSED),
        (false, &[OTHER_ISSUER], ISS_REFUSED),
        (true, &[OWN_ISSUER, OTHER_ISSUER], ISS_REFUSED),
        (true, &[OTHER_ISSUER, OWN_ISSUER], ISS_REFUSED),
    ] {
        let case = format!("{promised} {issuers:?}");
        let stand_in = StandIn::serve(Script {
            iss: promised,
            ..Script::default()
        })
        .await;
        let mut pairs = vec![("code", STAND_IN_CODE)];
        pairs.extend(issuers.iter().map(|issuer| {
            let own = *issuer == OWN_ISSUER;
            ("iss", if own { &*stand_in.host } else { *issuer })
        }));
        let cli = Cli::new();
        let output = cli.stand_in_answer(&stand_in, &[], &pairs).await;
        let all = all(&output);
        assert!(!output.status.success(), "{case}: {all}");
        assert!(
            all.contains(&format!("{message} {}", stand_in.host)),
            "{case}: {all}"
        );
        for named in [HOST_HINT, INVALID_ANSWER] {
            assert!(all.contains(named), "{case} {named}: {all}");
        }
        for unsaid in [OTHER_ISSUER, STAND_IN_CODE] {
            assert!(!all.contains(unsaid), "{case}: {all}");
        }
        assert!(
            stand_in.requests_to("POST", "/oauth/token").is_empty(),
            "{case}: the code was exchanged"
        );
        assert!(cli.sign_ins().get(&stand_in.host).is_none(), "{case}");
    }
}

// Kills an `iss` compared byte for byte: a server signs the CLI in with its own `iss`, promised or
// not, with a slash at its end, and in either scheme behind a proxy that ends TLS.
#[tokio::test]
async fn a_redirect_with_the_issuer_signs_in() {
    for (promised, scheme, issuer, iss_scheme, end) in [
        (false, Scheme::Http, Issuer::Origin, "http", ""),
        (true, Scheme::Http, Issuer::Origin, "http", "/"),
        (true, Scheme::Https, Issuer::HttpOrigin, "https", ""),
        (true, Scheme::Https, Issuer::Origin, "http", ""),
    ] {
        let case = format!("{promised} {scheme:?} {issuer:?} {iss_scheme} {end}");
        let stand_in = StandIn::serve(Script {
            iss: promised,
            scheme,
            issuer,
            ..Script::default()
        })
        .await;
        let (_scheme, address) = stand_in.host.split_once("://").expect("Invalid host");
        let iss = format!("{iss_scheme}://{address}{end}");
        let cli = Cli::new();
        let output = cli
            .stand_in_login(&stand_in, &["--insecure-host"], Some(&iss))
            .await;
        assert!(output.status.success(), "{case}: {}", all(&output));
        assert_eq!(
            cli.stored_at(&stand_in.host)["user"],
            STAND_IN_USER,
            "{case}"
        );
    }
}

// Kills a consent page on Bencher Cloud's Console for another server: a host that names that
// Console, in any spelling, is refused before the sign-in is asked for and before any browser
// opens, and the error names both and what to check.
#[tokio::test]
async fn another_server_on_the_cloud_console_is_refused() {
    for console in [
        PROD_BENCHER_URL_STR,
        "http://bencher.dev",
        "https://bencher.dev:8443/console",
    ] {
        for args in [&[][..], &["--no-browser"][..]] {
            let stand_in = StandIn::serve(Script {
                console,
                location: Some(format!("{console}/auth/authorize?request=stand-in")),
                ..Script::default()
            })
            .await;
            let cli = Cli::new();
            let mut login = vec!["auth", "login"];
            login.extend_from_slice(args);
            let output = cli.run_at(&stand_in.host, &login).await;
            let all = all(&output);
            assert!(!output.status.success(), "{console} {args:?}: {all}");
            for named in [
                &*stand_in.host,
                PROD_BENCHER_URL_STR,
                PROD_BENCHER_API_URL_STR,
                HOST_HINT,
                CONSOLE_URL_HINT,
                INVALID_ANSWER,
            ] {
                assert!(all.contains(named), "{console} {args:?} {named}: {all}");
            }
            assert!(
                stand_in.requests_to("GET", "/oauth/authorize").is_empty(),
                "{console} {args:?}: the sign-in was asked for"
            );
            assert!(
                cli.opened().is_none(),
                "{console} {args:?}: the browser was opened"
            );
        }
    }
}

// A sign-in that fails after the code exchange revokes the grant it was given, so none is left
// live at the server.
#[tokio::test]
async fn a_failed_lookup_revokes_the_new_grant() {
    let stand_in = StandIn::serve(Script {
        fault: Fault::UserLookup,
        ..Script::default()
    })
    .await;
    let cli = Cli::new();
    let output = cli.stand_in_login(&stand_in, &[], None).await;
    assert!(!output.status.success(), "{}", all(&output));
    let revoked = stand_in.requests_to("POST", "/oauth/revoke");
    assert_eq!(revoked.len(), 1, "{:?}: {}", stand_in.seen(), all(&output));
    assert!(
        revoked
            .iter()
            .any(|request| request.body.contains(STAND_IN_REFRESH)),
        "{revoked:?}"
    );
    assert!(cli.sign_ins().get(&stand_in.host).is_none());
}

// A browser opener that keeps running, as a browser started by `BROWSER` does, never holds off
// the redirect.
#[tokio::test]
async fn a_browser_that_keeps_running_still_signs_in() {
    let api = Api::new().await;
    let cli = Cli::with_browser(&format!("exec sleep {}", WAIT.as_secs() + 15));
    let user = api.server.signup("Ada", "ada@example.com").await;
    let output = cli.login(&api, &user, &[]).await;
    assert_success(&output);
    assert_eq!(cli.stored(&api)["user"], user.uuid.to_string());
}

// Any store error on an API command means no sign-in, with 1 warning line, and a keyless command
// goes on as it did before the CLI could sign in: here, a corrupt sign-in file and a config
// directory the CLI cannot read.
#[tokio::test]
async fn an_unreadable_store_never_stops_a_keyless_command() {
    let api = Api::new().await;
    for (case, warned) in [("clean", 0), ("corrupt", 1), ("unreadable", 1)] {
        let cli = Cli::new();
        let dir = cli.file().parent().expect("No directory").to_owned();
        if case != "clean" {
            cli.corrupt();
        }
        if case == "unreadable" {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000))
                .expect("Failed to lock the directory");
        }
        let output = cli.keyless_run(&api, case).await;
        if case == "unreadable" {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .expect("Failed to open the directory");
        }
        assert!(output.status.success(), "{case}: {}", all(&output));
        assert_eq!(warnings(&output), warned, "{case}: {}", all(&output));
    }
}

// A keychain that never answers, as a locked Secret Service may not, holds a command for 1 wait of
// 5 seconds in all: `status` then fails, and a keyless command goes on with no sign-in and 1
// warning line. The error names the wait, and a second wait would be a second connection, so no
// clock has to tell 1 wait from 2. The 2 run at once, so they share the wait.
#[tokio::test]
async fn a_keychain_that_never_answers_holds_a_command_for_one_wait() {
    let api = Api::new().await;

    let status_cli = Cli::new();
    let status_bus = SilentBus::listen(&status_cli.home.path().join("bus"));
    let mut status = status_cli.command(&api, &["auth", "status"]);
    status.env("DBUS_SESSION_BUS_ADDRESS", status_bus.address());

    let keyless_cli = Cli::new();
    let keyless_bus = SilentBus::listen(&keyless_cli.home.path().join("bus"));
    let mut keyless = keyless_cli.command(&api, &["run"]);
    keyless_cli.keyless_run_args(&mut keyless, "silent-bus");
    keyless.env("DBUS_SESSION_BUS_ADDRESS", keyless_bus.address());

    let (status, keyless) = tokio::join!(finish(spawn(status)), finish(spawn(keyless)));

    assert!(!status.status.success(), "{}", all(&status));
    assert!(all(&status).contains(NO_ANSWER), "{}", all(&status));
    assert_success(&keyless);
    assert!(all(&keyless).contains(NO_ANSWER), "{}", all(&keyless));
    assert_eq!(warnings(&keyless), 1, "{}", all(&keyless));
    for bus in [status_bus, keyless_bus] {
        assert!(bus.connections() < 2, "the CLI asks the keychain once");
    }
}

// Kills a sign-in that a keychain which never answers hides, though the file has it, and a `logout`
// that such a keychain holds for good or that says more than it knows.
#[tokio::test]
async fn a_sign_in_in_the_file_needs_no_keychain() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);
    let bus = SilentBus::listen(&cli.home.path().join("bus"));
    let run = async |args: &[&str]| {
        let mut command = cli.command(&api, args);
        command.env("DBUS_SESSION_BUS_ADDRESS", bus.address());
        finish(spawn(command)).await
    };

    let output = run(&["auth", "status"]).await;
    assert_success(&output);
    assert!(stdout(&output).contains("as Ada"), "{}", all(&output));
    assert_eq!(bus.connections(), 0, "the CLI asked the keychain");

    // The keychain does not take the new tokens
    api.advance(EXPIRED);
    let output = run(&["auth", "status"]).await;
    assert_success(&output);
    assert!(all(&output).contains(NO_ANSWER), "{}", all(&output));
    let access = string(&cli.stored(&api), "access_token");
    assert_eq!(api.rest_status(&user, &access).await, 200);

    let output = run(&["auth", "logout"]).await;
    assert_success(&output);
    assert!(
        stdout(&output).contains("Signed out of"),
        "{}",
        all(&output)
    );
    assert!(all(&output).contains(NO_ANSWER), "{}", all(&output));
    assert!(cli.sign_ins().get(api.host()).is_none());
    assert_eq!(api.rest_status(&user, &access).await, 401);

    // Nobody knows what the keychain has
    let output = run(&["auth", "logout"]).await;
    assert!(!output.status.success(), "{}", all(&output));
    assert!(
        all(&output).contains("Error Code: keychain_failed"),
        "{}",
        all(&output)
    );
    assert_eq!(stdout(&output), "");

    // One that has ended goes from the file, or it would stop each command from now on
    assert_success(&cli.login(&api, &user, &[]).await);
    api.revoke(&string(&cli.stored(&api), "refresh_token"))
        .await;
    let output = run(&["auth", "status"]).await;
    assert!(!output.status.success(), "{}", all(&output));
    assert!(all(&output).contains(ENDED), "{}", all(&output));
    assert!(cli.sign_ins().get(api.host()).is_none());
}

// `login` and `logout` replace a sign-in file they cannot parse, with a warning; `status` reports
// it.
#[tokio::test]
async fn a_corrupt_sign_in_file_is_replaced_or_reported() {
    let api = Api::new().await;
    let user = api.server.signup("Ada", "ada@example.com").await;

    let cli = Cli::new();
    cli.corrupt();
    let output = cli.run(&api, &["auth", "status"]).await;
    assert!(!output.status.success(), "{}", all(&output));
    assert!(all(&output).contains(UNPARSED), "{}", all(&output));

    let output = cli.login(&api, &user, &[]).await;
    assert_success(&output);
    assert_eq!(warnings(&output), 1, "{}", all(&output));
    assert_eq!(cli.stored(&api)["user"], user.uuid.to_string());

    cli.corrupt();
    let output = cli.run(&api, &["auth", "logout"]).await;
    assert_success(&output);
    assert_eq!(warnings(&output), 1, "{}", all(&output));
    assert_eq!(cli.sign_ins(), json!({}));
}

// Kills a parse error that quotes the stored JSON: a token where a sign-in goes is printed by no
// command, whether it warns of the file, reports it, or replaces it.
#[tokio::test]
async fn a_stored_token_is_never_printed() {
    let api = Api::new().await;
    let user = api.server.signup("Ada", "ada@example.com").await;
    let cli = Cli::new();
    let token_for_a_sign_in = || json!({ api.host(): STAND_IN_ACCESS }).to_string();

    cli.write_file(token_for_a_sign_in().as_bytes());
    let output = cli.keyless_run(&api, "token").await;
    assert_success(&output);
    assert_eq!(warnings(&output), 1, "{}", all(&output));
    assert!(!all(&output).contains(STAND_IN_ACCESS), "{}", all(&output));

    let output = cli.run(&api, &["auth", "status"]).await;
    assert!(!output.status.success(), "{}", all(&output));
    assert!(all(&output).contains(UNPARSED), "{}", all(&output));
    assert!(!all(&output).contains(STAND_IN_ACCESS), "{}", all(&output));

    let output = cli.login(&api, &user, &[]).await;
    assert_success(&output);
    assert_eq!(warnings(&output), 1, "{}", all(&output));
    assert!(!all(&output).contains(STAND_IN_ACCESS), "{}", all(&output));

    cli.write_file(token_for_a_sign_in().as_bytes());
    let output = cli.run(&api, &["auth", "logout"]).await;
    assert_success(&output);
    assert_eq!(warnings(&output), 1, "{}", all(&output));
    assert!(!all(&output).contains(STAND_IN_ACCESS), "{}", all(&output));
}

// Kills an error that prints the body of a token or revoke response: a server that echoes the
// request back never has the CLI print the stored tokens, on a refresh or on a logout.
#[tokio::test]
async fn an_echoed_token_response_is_never_printed() {
    let stand_in = StandIn::serve(Script {
        fault: Fault::Echo,
        ..Script::default()
    })
    .await;
    let cli = Cli::new();
    cli.store_at(
        &stand_in.host,
        json!({
            "access_token": STAND_IN_ACCESS,
            "refresh_token": STAND_IN_REFRESH,
            "expires_at": 0,
            "scope": "user",
            "user": STAND_IN_USER,
        }),
    );

    let output = cli.run_at(&stand_in.host, &["auth", "status"]).await;
    assert!(!output.status.success(), "{}", all(&output));
    assert_eq!(
        stand_in.requests_to("POST", "/oauth/token").len(),
        1,
        "{:?}",
        stand_in.seen()
    );
    for token in [STAND_IN_ACCESS, STAND_IN_REFRESH] {
        assert!(!all(&output).contains(token), "{}", all(&output));
    }

    let output = cli.run_at(&stand_in.host, &["auth", "logout"]).await;
    assert_success(&output);
    assert!(all(&output).contains(NOT_REVOKED), "{}", all(&output));
    assert_eq!(
        stand_in.requests_to("POST", "/oauth/revoke").len(),
        1,
        "{:?}",
        stand_in.seen()
    );
    for token in [STAND_IN_ACCESS, STAND_IN_REFRESH] {
        assert!(!all(&output).contains(token), "{}", all(&output));
    }
}

// Kills an answer that cannot be read and that counts as a server which cannot be reached, and one
// whose tokens the error quotes.
#[tokio::test]
async fn a_token_response_that_cannot_be_read_is_the_servers_fault() {
    let stand_in = StandIn::serve(Script {
        fault: Fault::Garble,
        ..Script::default()
    })
    .await;
    let output = Cli::new().stand_in_login(&stand_in, &[], None).await;
    assert!(!output.status.success(), "{}", all(&output));
    let shown = all(&output);
    assert!(
        shown.contains("Error Code: server_answer_invalid"),
        "{shown}"
    );
    assert!(shown.contains(&stand_in.host), "{shown}");
    assert!(!shown.contains("Failed to reach"), "{shown}");
    assert!(!shown.contains(STAND_IN_REFRESH), "{shown}");
}

// Kills a refusal on the CLI's own redirect URI that is hidden as an off-Console page: the server
// may send a refusal such as `server_error` to the redirect URI, and the CLI reports it and opens
// nothing.
#[tokio::test]
async fn a_refusal_on_the_redirect_uri_is_reported() {
    for args in [&[][..], &["--no-browser"][..]] {
        let stand_in = StandIn::serve(Script {
            fault: Fault::RefuseToRedirectUri("server_error"),
            ..Script::default()
        })
        .await;
        let cli = Cli::new();
        let mut login = vec!["auth", "login"];
        login.extend_from_slice(args);
        let output = cli.run_at(&stand_in.host, &login).await;
        assert!(!output.status.success(), "{args:?}");
        assert!(
            all(&output).contains(AUTHORIZE_REFUSED),
            "{args:?}: {}",
            all(&output)
        );
        assert!(
            !all(&output).contains(NOT_CONSOLE),
            "{args:?}: {}",
            all(&output)
        );
        assert!(cli.opened().is_none(), "{args:?}: the browser was opened");
    }
}

// Kills a server's `error` that reaches the terminal as it is sent: from authorize and from the
// loopback redirect, any `error` that is not a plain OAuth error code shows as fixed text, and a
// plain code still shows.
#[tokio::test]
async fn a_server_error_shows_only_as_a_code() {
    for error in HOSTILE_ERRORS {
        for args in [&[][..], &["--no-browser"][..]] {
            let stand_in = StandIn::serve(Script {
                fault: Fault::RefuseToRedirectUri(error),
                ..Script::default()
            })
            .await;
            let mut login = vec!["auth", "login"];
            login.extend_from_slice(args);
            let output = Cli::new().run_at(&stand_in.host, &login).await;
            assert_shows_no_server_text(&output, &format!("authorize {args:?} {error:?}"));
        }

        let stand_in = StandIn::serve(Script::default()).await;
        let output = Cli::new()
            .stand_in_answer(&stand_in, &[], &[("error", error)])
            .await;
        assert_shows_no_server_text(&output, &format!("loopback {error:?}"));
    }

    let stand_in = StandIn::serve(Script {
        fault: Fault::RefuseToRedirectUri("access_denied"),
        ..Script::default()
    })
    .await;
    let output = Cli::new().run_at(&stand_in.host, &["auth", "login"]).await;
    assert!(
        all(&output).contains("refused the sign-in request: access_denied"),
        "{}",
        all(&output)
    );

    let stand_in = StandIn::serve(Script::default()).await;
    let output = Cli::new()
        .stand_in_answer(&stand_in, &[], &[("error", "temporarily_unavailable")])
        .await;
    assert!(
        all(&output).contains("The sign-in was refused: temporarily_unavailable"),
        "{}",
        all(&output)
    );
}

/// The login failed with the fixed text for the server's error, and printed none of its text.
fn assert_shows_no_server_text(output: &Output, case: &str) {
    let all = all(output);
    assert!(!output.status.success(), "{case}: {all}");
    assert!(!all.contains(['\u{1b}', '\u{7}']), "{case}: {all:?}");
    assert!(
        !all.contains("locked") && !all.contains("FAKE"),
        "{case}: {all:?}"
    );
    assert!(!all.contains("stand-in.example"), "{case}: {all:?}");
    assert!(all.contains(UNNAMED_ERROR), "{case}: {all:?}");
}

// Kills a failed opener that the CLI says opened the page: with an opener that fails, stderr says
// the browser did not open before it shows the code page, and never that the page opened.
#[tokio::test]
async fn a_browser_that_fails_says_so() {
    let api = Api::new().await;
    let cli = Cli::new();

    let mut command = cli.command(&api, &["auth", "login"]);
    command.env("BROWSER", "/bin/false").stdin(Stdio::null());
    let output = finish(spawn(command)).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(OPENED), "{stderr}");
    let not_opened = stderr.find(NOT_OPENED);
    let code_page = stderr.find(PASTE_PROMPT);
    assert!(
        not_opened.is_some() && code_page.is_some() && not_opened < code_page,
        "{stderr}"
    );
}

// Kills reading the sign-in file as text: a file that is not UTF-8 is replaced by `login` and
// `logout`, and a keyless command still runs with 1 warning.
#[tokio::test]
async fn a_sign_in_file_that_is_not_utf8_is_replaced() {
    let api = Api::new().await;
    let user = api.server.signup("Ada", "ada@example.com").await;
    let cli = Cli::new();

    cli.write_file(NOT_UTF8);
    let output = cli.keyless_run(&api, "not-utf8").await;
    assert_success(&output);
    assert_eq!(warnings(&output), 1, "{}", all(&output));

    let output = cli.login(&api, &user, &[]).await;
    assert_success(&output);
    assert_eq!(warnings(&output), 1, "{}", all(&output));
    assert_eq!(cli.stored(&api)["user"], user.uuid.to_string());

    cli.write_file(NOT_UTF8);
    let output = cli.run(&api, &["auth", "logout"]).await;
    assert_success(&output);
    assert_eq!(warnings(&output), 1, "{}", all(&output));
    assert_eq!(cli.sign_ins(), json!({}));
}

// Kills a URL that waits on the opener: with an opener that keeps running, as a browser started
// by `BROWSER` does, the CLI prints the sign-in page and the `--no-browser` hint before the
// browser returns.
#[tokio::test]
async fn a_browser_that_keeps_running_shows_the_url_first() {
    let api = Api::new().await;
    let cli = Cli::with_browser(&format!("exec sleep {}", WAIT.as_secs() + 15));
    let user = api.server.signup("Ada", "ada@example.com").await;

    let mut child = cli.spawn(&api, &["auth", "login"]);
    let (printed, _stderr) = printed_with_hint(&mut child).await;
    let url = cli.wait_opened().await;
    assert_eq!(printed, url);
    let answer = api.approve(&url, &user).await;
    let page = land(&answer).await;
    assert!(page.contains(SIGNED_IN_PAGE), "{page}");
    assert_success(&finish(child).await);
    assert_eq!(cli.stored(&api)["user"], user.uuid.to_string());
}

// Kills a stored sign-in winning over a key: the unknown key is sent and refused, whether from
// `--key` or `BENCHER_API_KEY`, and the stored sign-in is kept.
#[tokio::test]
async fn a_key_wins_over_the_sign_in() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);
    let stored = cli.stored(&api);
    let slug: &str = user.slug.as_ref();

    let output = cli
        .run(&api, &["user", "view", slug, "--key", UNKNOWN_KEY])
        .await;
    assert!(!output.status.success(), "{}", all(&output));
    assert!(all(&output).contains("401"), "{}", all(&output));

    let mut command = cli.command(&api, &["user", "view", slug]);
    command.env("BENCHER_API_KEY", UNKNOWN_KEY);
    let output = finish(spawn(command)).await;
    assert!(!output.status.success(), "{}", all(&output));
    assert!(all(&output).contains("401"), "{}", all(&output));

    assert_eq!(
        cli.stored(&api),
        stored,
        "a key's refusal touched the sign-in"
    );
    assert_success(&cli.run(&api, &["user", "view", slug]).await);
}

// Kills a stored sign-in winning over a token: the unknown token is sent and refused, whether from
// `--token` or `BENCHER_API_TOKEN`, and the stored sign-in is kept.
#[tokio::test]
async fn a_token_wins_over_the_sign_in() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);
    let stored = cli.stored(&api);
    let slug: &str = user.slug.as_ref();

    let output = cli
        .run(&api, &["user", "view", slug, "--token", UNKNOWN_TOKEN])
        .await;
    assert!(!output.status.success(), "{}", all(&output));
    assert!(all(&output).contains("401"), "{}", all(&output));

    let mut command = cli.command(&api, &["user", "view", slug]);
    command.env("BENCHER_API_TOKEN", UNKNOWN_TOKEN);
    let output = finish(spawn(command)).await;
    assert!(!output.status.success(), "{}", all(&output));
    assert!(all(&output).contains("401"), "{}", all(&output));

    assert_eq!(
        cli.stored(&api),
        stored,
        "a token's refusal touched the sign-in"
    );
    assert_success(&cli.run(&api, &["user", "view", slug]).await);
}

// Kills one sign-in for every host: each host keeps its own, and logging out of one keeps the
// other.
#[tokio::test]
async fn one_sign_in_per_host() {
    let first = Api::new().await;
    let second = Api::new().await;
    let cli = Cli::new();
    let ada = first.server.signup("Ada", "ada@example.com").await;
    let grace = second.server.signup("Grace", "grace@example.com").await;
    assert_success(&cli.login(&first, &ada, &[]).await);
    assert_success(&cli.login(&second, &grace, &[]).await);
    assert_eq!(cli.stored(&first)["user"], ada.uuid.to_string());
    assert_eq!(cli.stored(&second)["user"], grace.uuid.to_string());

    assert_success(&cli.run(&first, &["auth", "logout"]).await);
    assert!(cli.sign_ins().get(first.host()).is_none());
    let output = cli.run(&second, &["auth", "status"]).await;
    assert_success(&output);
    assert!(
        stdout(&output).contains(&format!("as Grace ({})", grace.slug)),
        "{}",
        all(&output)
    );
    let slug: &str = grace.slug.as_ref();
    assert_success(&cli.run(&second, &["user", "view", slug]).await);
}

// An access token the server no longer takes is refreshed once, and the call succeeds.
#[tokio::test]
async fn an_expired_access_token_refreshes() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);
    let before = cli.stored(&api);
    let slug: &str = user.slug.as_ref();

    api.advance(EXPIRED);
    assert_eq!(
        api.rest_status(&user, &string(&before, "access_token"))
            .await,
        401
    );
    assert_success(&cli.run(&api, &["user", "view", slug]).await);
    let after = cli.stored(&api);
    assert_ne!(after["access_token"], before["access_token"]);
    assert_ne!(after["refresh_token"], before["refresh_token"]);
    assert_eq!(
        api.rest_status(&user, &string(&after, "access_token"))
            .await,
        200
    );
}

// Kills waiting for a 401: an access token the CLI's own clock says has expired is refreshed
// before the call.
#[tokio::test]
async fn an_access_token_past_its_time_refreshes_first() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);
    let before = cli.stored(&api);
    let mut expired = before.clone();
    expired
        .as_object_mut()
        .expect("Invalid sign-in")
        .insert("expires_at".to_owned(), json!(0));
    cli.store(&api, expired);

    let slug: &str = user.slug.as_ref();
    assert_success(&cli.run(&api, &["user", "view", slug]).await);
    assert_ne!(cli.stored(&api)["access_token"], before["access_token"]);
}

// Kills the refresh lock and the second read: 2 runs that need a refresh at once wait for the
// lock, and the second takes the tokens the first stored instead of presenting the same refresh
// token, which would revoke the grant.
#[tokio::test]
async fn concurrent_refreshes_share_one() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);
    let slug: &str = user.slug.as_ref();
    api.advance(EXPIRED);

    let lock = cli.hold_lock();
    let issued = api.server.oauth_token_count();
    let view = ["user", "view", slug];
    let mut runs = [cli.spawn(&api, &view), cli.spawn(&api, &view)];
    for run in &mut runs {
        wait_at_lock(run).await;
    }
    // Long enough for a run that only opens the lock, and never waits for it, to refresh.
    tokio::time::sleep(Duration::from_millis(500)).await;
    for run in &mut runs {
        assert!(
            run.try_wait().expect("Failed to poll").is_none(),
            "a run went on while another held the lock"
        );
    }
    assert_eq!(
        api.server.oauth_token_count(),
        issued,
        "a run refreshed while another held the lock"
    );
    drop(lock);
    let [first, second] = runs;
    let (first, second) = tokio::join!(finish(first), finish(second));
    assert_success(&first);
    assert_success(&second);
    let shared = api.server.oauth_token_count() - issued;

    // The grant is still live: the stored refresh token works. One refresh issues as many tokens
    // as the 2 runs did together, so the second run took the first run's tokens.
    api.advance(EXPIRED);
    assert_success(&cli.run(&api, &["user", "view", slug]).await);
    let one = api.server.oauth_token_count() - issued - shared;
    assert!(one > 0, "the last run did not refresh");
    assert_eq!(shared, one, "the 2 runs refreshed more than once");
}

// A run that has to renew its sign-in takes a new one of the same user. When somebody else has signed
// in meanwhile, it ends and says so, and the sign-in of that person stays.
#[tokio::test]
async fn a_run_stays_with_its_user() {
    let api = Api::new().await;
    let cli = Cli::new();
    let ada = api.server.signup("Ada", "ada@example.com").await;
    let grace = api.server.signup("Grace", "grace@example.com").await;
    assert_success(&cli.login(&api, &ada, &[]).await);
    let mut expired = cli.stored(&api);
    expired["expires_at"] = json!(0);

    for (user, goes_on) in [(&grace, false), (&ada, true)] {
        let meanwhile = Cli::new();
        assert_success(&meanwhile.login(&api, user, &[]).await);
        let meanwhile = meanwhile.stored(&api);

        cli.store(&api, expired.clone());
        let lock = cli.hold_lock();
        let mut run = cli.spawn(&api, &["user", "view", user.slug.as_ref()]);
        wait_at_lock(&mut run).await;
        cli.store(&api, meanwhile.clone());
        drop(lock);
        let output = finish(run).await;
        assert_eq!(output.status.success(), goes_on, "{}", all(&output));
        if !goes_on {
            let printed = all(&output);
            assert!(printed.contains(OTHER_USER), "{printed}");
            assert!(printed.contains(LOGIN_AGAIN), "{printed}");
            assert!(
                printed.contains("Error Code: cli_sign_in_ended"),
                "{printed}"
            );
        }
        assert_eq!(cli.stored(&api), meanwhile);
    }
}

// A revoked grant ends the sign-in: the CLI forgets it and says to sign in again.
#[tokio::test]
async fn a_revoked_grant_asks_for_login() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);
    api.revoke(&string(&cli.stored(&api), "refresh_token"))
        .await;

    let slug: &str = user.slug.as_ref();
    let output = cli.run(&api, &["user", "view", slug]).await;
    assert!(!output.status.success());
    assert!(all(&output).contains(ENDED), "{}", all(&output));
    assert!(all(&output).contains(LOGIN_AGAIN), "{}", all(&output));
    assert!(
        cli.sign_ins().get(api.host()).is_none(),
        "the ended sign-in was kept"
    );
}

// Kills a sign-in file others can read: with no keychain, the file is only its user's.
#[tokio::test]
async fn the_file_is_only_the_users() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);

    let file = cli.file();
    let mode = |path: &Path| {
        std::fs::metadata(path)
            .expect("Missing sign-in file")
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().expect("No directory")), 0o700);
}

// An admin sign-in asks for the `admin` scope, and `status` says so.
#[tokio::test]
async fn admin_sign_in() {
    let api = Api::new().await;
    let cli = Cli::new();
    // The first user is the server admin.
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &["--admin"]).await);
    assert_eq!(cli.stored(&api)["scope"], "admin user");
    let output = cli.run(&api, &["auth", "status"]).await;
    assert!(stdout(&output).contains("(admin)"), "{}", all(&output));
}

// An action that needs a browser session says to do it in the Console.
#[tokio::test]
async fn session_only_actions_point_to_the_console() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);

    let slug: &str = user.slug.as_ref();
    let output = cli
        .run(
            &api,
            &["user", "key", "create", slug, "--name", "From the CLI"],
        )
        .await;
    assert!(!output.status.success());
    assert!(all(&output).contains("403"), "{}", all(&output));
    assert!(all(&output).contains(CONSOLE_HINT), "{}", all(&output));
    assert!(all(&output).contains(CONSOLE_URL), "{}", all(&output));
}

// Logging out of a server that cannot be reached still forgets the sign-in, and says the grant
// could not be revoked.
#[tokio::test]
async fn logout_offline_forgets() {
    let api = Api::new().await;
    let cli = Cli::new();
    let user = api.server.signup("Ada", "ada@example.com").await;
    assert_success(&cli.login(&api, &user, &[]).await);
    let (_socket, address) = refused_address();
    let host = format!("http://{address}");
    cli.write_file(json!({ &host: cli.stored(&api) }).to_string().as_bytes());

    let mut command = Command::new(BIN);
    cli.env(&mut command, &host);
    command.args(["auth", "logout", "--attempts", "1"]);
    let output = finish(spawn(command)).await;
    assert!(all(&output).contains(NOT_REVOKED), "{}", all(&output));
    assert!(cli.sign_ins().get(&host).is_none());
}

/// A test server on a clock the test moves.
struct Api {
    server: TestServer,
    now: Arc<AtomicI64>,
    client: reqwest::Client,
}

impl Api {
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn new() -> Self {
        let now = Arc::new(AtomicI64::new(NOW));
        let clock_now = Arc::clone(&now);
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(Clock::Custom(Arc::new(move || {
                DateTime::try_from(clock_now.load(Ordering::SeqCst)).expect("Invalid time")
            }))),
            ..TestServerOptions::default()
        })
        .await;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("Failed to build a client");
        Self {
            server,
            now,
            client,
        }
    }

    fn host(&self) -> &str {
        &self.server.url
    }

    fn advance(&self, seconds: i64) {
        self.now.fetch_add(seconds, Ordering::SeqCst);
    }

    /// Approve the request the consent page at `url` shows, in a session the user signed in to
    /// now, and return where the browser is sent.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn approve(&self, url: &Url, user: &TestUser) -> Url {
        let resp = self
            .client
            .post(self.decision(url))
            .headers(self.server.fresh_session(user))
            .json(&json!({"approve": true}))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), 200);
        redirect(resp).await
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn deny(&self, url: &Url) -> Url {
        let resp = self
            .client
            .post(self.decision(url))
            .json(&json!({"approve": false}))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), 200);
        redirect(resp).await
    }

    /// The API path that answers the request the consent page at `url` shows.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn decision(&self, url: &Url) -> String {
        assert_eq!(
            url.as_str().split('?').next(),
            Some(&*format!("{CONSOLE_URL}/auth/authorize")),
            "{url}"
        );
        let request = param(url, "request").expect("Missing request");
        self.server
            .api_url(&format!("/v0/oauth/authorizations/{request}"))
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn rest_status(&self, user: &TestUser, token: &str) -> u16 {
        let slug: &str = user.slug.as_ref();
        self.client
            .get(self.server.api_url(&format!("/v0/users/{slug}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .send()
            .await
            .expect("Request failed")
            .status()
            .as_u16()
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn revoke(&self, refresh_token: &str) {
        let resp = self
            .client
            .post(self.server.api_url("/oauth/revoke"))
            .form(&[("token", refresh_token), ("client_id", "bencher_cli")])
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), 200);
    }
}

/// One machine's CLI: its config directory, with no keychain and a browser that writes down
/// what it opens.
pub struct Cli {
    pub home: tempfile::TempDir,
}

impl Cli {
    pub fn new() -> Self {
        Self::with_browser("")
    }

    /// A browser that writes down what it opens and then runs `then`.
    #[expect(clippy::expect_used, reason = "test helper")]
    pub fn with_browser(then: &str) -> Self {
        let home = tempfile::tempdir().expect("Failed to make a home");
        let script = format!(
            "printf '%s\\n' \"$1\" >> '{}'\n{then}\n",
            home.path().join("opened").display()
        );
        std::fs::write(home.path().join("browser.sh"), script).expect("Failed to write browser");
        Self { home }
    }

    fn file(&self) -> PathBuf {
        self.home.path().join("config/bencher/auth.json")
    }

    /// A sign-in file that is not JSON.
    fn corrupt(&self) {
        self.write_file(b"{ not json");
    }

    /// A sign-in file of these bytes.
    #[expect(clippy::expect_used, reason = "test helper")]
    pub fn write_file(&self, bytes: &[u8]) {
        let file = self.file();
        std::fs::create_dir_all(file.parent().expect("No directory"))
            .expect("Failed to make the directory");
        std::fs::write(file, bytes).expect("Failed to write");
    }

    /// The arguments of a `bencher run` with no key, to an unclaimed project of its own.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn keyless_run_args(&self, command: &mut Command, project: &str) {
        let results = self.home.path().join("results.json");
        std::fs::write(&results, RESULTS).expect("Failed to write results");
        command
            .args(["--project", &format!("unclaimed-{project}")])
            .args(["--adapter", "json", "--file"])
            .arg(&results)
            .args(["--branch", "main", "--testbed", "localhost", "true"]);
    }

    async fn keyless_run(&self, api: &Api, project: &str) -> Output {
        let mut command = self.command(api, &["run"]);
        self.keyless_run_args(&mut command, project);
        finish(spawn(command)).await
    }

    /// Sign in to a stand-in: once the browser opens, it lands on the CLI's redirect with a code
    /// for the request the CLI sent, and `iss` if given.
    async fn stand_in_login(&self, stand_in: &StandIn, args: &[&str], iss: Option<&str>) -> Output {
        let mut pairs = vec![("code", STAND_IN_CODE)];
        pairs.extend(iss.map(|iss| ("iss", iss)));
        self.stand_in_answer(stand_in, args, &pairs).await
    }

    /// Log in to a stand-in: once the browser opens, it lands on the CLI's redirect with `pairs`
    /// and the `state` of the request the CLI sent.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn stand_in_answer(
        &self,
        stand_in: &StandIn,
        args: &[&str],
        pairs: &[(&str, &str)],
    ) -> Output {
        let mut command = Command::new(BIN);
        self.env(&mut command, &stand_in.host);
        command
            .args(["auth", "login"])
            .args(args)
            .args(["--attempts", "1"]);
        let child = spawn(command);
        let _consent = self.wait_opened().await;
        let request = stand_in.authorize_request();
        let mut answer: Url = param(&request, "redirect_uri")
            .expect("Missing redirect_uri")
            .parse()
            .expect("Invalid redirect_uri");
        answer
            .query_pairs_mut()
            .extend_pairs(pairs)
            .append_pair("state", &param(&request, "state").expect("Missing state"));
        let _page = land(&answer).await;
        let output = finish(child).await;
        self.clear_opened();
        output
    }

    pub fn env(&self, command: &mut Command, host: &str) {
        command
            .env_remove("BENCHER_API_KEY")
            .env_remove("BENCHER_API_TOKEN")
            // The tests can run in a job of a private repository, whose runs need a project.
            .env_remove("GITHUB_EVENT_PATH")
            .env("BENCHER_HOST", host)
            .env("HOME", self.home.path())
            .envs([crate::ROOT_CERTS])
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            // No keychain: the Secret Service's bus is not there.
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", self.home.path().join("no-bus").display()),
            )
            .env(
                "BROWSER",
                format!("/bin/sh {}", self.home.path().join("browser.sh").display()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
    }

    fn command(&self, api: &Api, args: &[&str]) -> Command {
        let mut command = Command::new(BIN);
        self.env(&mut command, api.host());
        command.args(args).args(["--attempts", "1"]);
        command
    }

    fn spawn(&self, api: &Api, args: &[&str]) -> Child {
        spawn(self.command(api, args))
    }

    async fn run(&self, api: &Api, args: &[&str]) -> Output {
        finish(self.spawn(api, args)).await
    }

    async fn run_at(&self, host: &str, args: &[&str]) -> Output {
        let mut command = Command::new(BIN);
        self.env(&mut command, host);
        command.args(args).args(["--attempts", "1"]);
        finish(spawn(command)).await
    }

    /// Sign in through the browser, which lands back on the CLI once the user approves.
    async fn login(&self, api: &Api, user: &TestUser, args: &[&str]) -> Output {
        let mut login = vec!["auth", "login"];
        login.extend_from_slice(args);
        let child = self.spawn(api, &login);
        let url = self.wait_opened().await;
        let answer = api.approve(&url, user).await;
        let page = land(&answer).await;
        assert!(page.contains(SIGNED_IN_PAGE), "{page}");
        let output = finish(child).await;
        self.clear_opened();
        output
    }

    /// The last URL the browser opened.
    pub fn opened(&self) -> Option<Url> {
        std::fs::read_to_string(self.home.path().join("opened"))
            .ok()?
            .lines()
            .last()
            .and_then(|line| line.parse().ok())
    }

    pub fn clear_opened(&self) {
        let _ignored = std::fs::remove_file(self.home.path().join("opened"));
    }

    #[expect(clippy::panic, reason = "test helper")]
    pub async fn wait_opened(&self) -> Url {
        let wait = async {
            loop {
                if let Some(url) = self.opened() {
                    return url;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(WAIT, wait)
            .await
            .unwrap_or_else(|_elapsed| panic!("The browser never opened"))
    }

    /// Every stored sign-in, by host.
    #[expect(clippy::expect_used, reason = "test helper")]
    pub fn sign_ins(&self) -> Value {
        std::fs::read_to_string(self.file()).map_or_else(
            |_err| json!({}),
            |file| serde_json::from_str(&file).expect("Invalid sign-in file"),
        )
    }

    fn stored(&self, api: &Api) -> Value {
        self.stored_at(api.host())
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    pub fn stored_at(&self, host: &str) -> Value {
        self.sign_ins()
            .get(host)
            .cloned()
            .expect("No sign-in stored")
    }

    fn store(&self, api: &Api, sign_in: Value) {
        self.store_at(api.host(), sign_in);
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    pub fn store_at(&self, host: &str, sign_in: Value) {
        let mut sign_ins = self.sign_ins();
        sign_ins
            .as_object_mut()
            .expect("Invalid sign-in file")
            .insert(host.to_owned(), sign_in);
        self.write_file(sign_ins.to_string().as_bytes());
    }

    /// Hold the lock a refresh takes until the returned file is dropped. It is open under another
    /// name: for a moment, a process that the test starts shows the files of the test as its own.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn hold_lock(&self) -> std::fs::File {
        let lock = self.home.path().join("config/bencher").join(LOCK_FILE);
        let held = self.home.path().join("held");
        std::fs::hard_link(lock, &held).expect("Failed to link the lock");
        let lock = std::fs::File::open(&held).expect("Failed to open the lock");
        std::fs::remove_file(held).expect("Failed to remove the link");
        lock.lock().expect("Failed to lock");
        lock
    }
}

/// How a stand-in server answers.
#[derive(Debug, Clone)]
struct Script {
    /// What `/v0/server/version` answers, or `None` for a host that is not a Bencher API.
    version: Option<&'static str>,
    /// Whether it serves OAuth metadata, and with it authorize, token, and revoke.
    metadata: bool,
    /// The metadata's issuer.
    issuer: Issuer,
    /// Whether the metadata says the redirect carries `iss`.
    iss: bool,
    /// The URL of its Console.
    console: &'static str,
    /// Where authorize sends the browser, if not to the Console's consent page.
    location: Option<String>,
    /// What it gets wrong on purpose.
    fault: Fault,
    /// How it listens.
    scheme: Scheme,
}

/// What a stand-in gets wrong on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// The user lookup after the code exchange fails.
    UserLookup,
    /// Authorize sends this error to the request's own `redirect_uri`.
    RefuseToRedirectUri(&'static str),
    /// Token and revoke refuse with the request's own body as the OAuth error.
    Echo,
    /// Token answers with a refresh token and no access token.
    Garble,
}

/// The issuer a stand-in's metadata names.
#[derive(Debug, Clone)]
enum Issuer {
    /// Its own origin.
    Origin,
    /// Its own origin with `http` for `https`, as behind a proxy that ends TLS.
    HttpOrigin,
    Other(&'static str),
}

/// How a stand-in listens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Http,
    /// TLS, and only TLS.
    Https,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            version: Some(CLI_VERSION),
            metadata: true,
            issuer: Issuer::Origin,
            iss: false,
            console: CONSOLE_URL,
            location: None,
            fault: Fault::None,
            scheme: Scheme::Http,
        }
    }
}

#[derive(Debug, Clone)]
struct Request {
    method: String,
    target: String,
    body: String,
}

/// A server that answers by its script and keeps every request it is sent.
struct StandIn {
    host: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl StandIn {
    /// Answer every request on a free port until the test ends.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn serve(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Failed to bind");
        let scheme = match script.scheme {
            Scheme::Http => "http",
            Scheme::Https => "https",
        };
        let host = format!("{scheme}://{}", listener.local_addr().expect("No address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let acceptor = (script.scheme == Scheme::Https).then(tls_acceptor);
        let (seen, origin) = (Arc::clone(&requests), host.clone());
        drop(tokio::spawn(async move {
            while let Ok((stream, _addr)) = listener.accept().await {
                if let Some(acceptor) = &acceptor {
                    if let Ok(stream) = acceptor.accept(stream).await {
                        script.exchange(stream, &origin, &seen).await;
                    }
                } else {
                    script.exchange(stream, &origin, &seen).await;
                }
            }
        }));
        Self { host, requests }
    }

    /// Every request, as `METHOD target`, for a failure message.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn seen(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("Poisoned")
            .iter()
            .map(|request| format!("{} {}", request.method, request.target))
            .collect()
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn requests_to(&self, method: &str, path: &str) -> Vec<Request> {
        self.requests
            .lock()
            .expect("Poisoned")
            .iter()
            .filter(|request| {
                request.method == method && request.target.split('?').next() == Some(path)
            })
            .cloned()
            .collect()
    }

    /// The authorization request the CLI sent.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn authorize_request(&self) -> Url {
        let request = self
            .requests_to("GET", "/oauth/authorize")
            .pop()
            .expect("No authorize request");
        Url::parse(&format!("http://stand-in{}", request.target)).expect("Invalid request")
    }
}

impl Script {
    async fn exchange<S>(&self, mut stream: S, host: &str, seen: &Mutex<Vec<Request>>)
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let Some(request) = read_request(&mut stream).await else {
            return;
        };
        let response = self.answer(&request, host);
        if let Ok(mut seen) = seen.lock() {
            seen.push(request);
        }
        let _ignored = stream.write_all(response.as_bytes()).await;
        let _ignored = stream.shutdown().await;
    }

    fn answer(&self, request: &Request, host: &str) -> String {
        let path = request.target.split('?').next().unwrap_or_default();
        let issuer = match self.issuer {
            Issuer::Origin => host.to_owned(),
            Issuer::HttpOrigin => host.replacen("https://", "http://", 1),
            Issuer::Other(issuer) => issuer.to_owned(),
        };
        let user_path = format!("/v0/users/{STAND_IN_USER}");
        match (request.method.as_str(), path) {
            ("GET", "/v0/server/version") => self
                .version
                .map_or_else(not_found, |version| ok(&json!({"version": version}))),
            ("GET", "/v0/server/config/console") if self.version.is_some() => {
                ok(&json!({"url": self.console}))
            },
            ("GET", "/.well-known/oauth-authorization-server") if self.metadata => ok(&json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/oauth/authorize"),
                "token_endpoint": format!("{issuer}/oauth/token"),
                "revocation_endpoint": format!("{issuer}/oauth/revoke"),
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
                "authorization_response_iss_parameter_supported": self.iss,
            })),
            ("GET", "/oauth/authorize") if self.metadata => {
                let location = if let Fault::RefuseToRedirectUri(error) = self.fault {
                    refusal(request, error)
                } else {
                    self.location
                        .clone()
                        .unwrap_or_else(|| format!("{CONSOLE_URL}/auth/authorize?request=stand-in"))
                };
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            },
            ("POST", "/oauth/token" | "/oauth/revoke") if self.fault == Fault::Echo => {
                let body = json!({"error": request.body}).to_string();
                format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            },
            ("POST", "/oauth/token") if self.fault == Fault::Garble => {
                ok(&json!({ "refresh_token": STAND_IN_REFRESH }))
            },
            ("POST", "/oauth/token") if self.metadata => ok(&json!({
                "access_token": STAND_IN_ACCESS,
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": STAND_IN_REFRESH,
                "scope": "user",
                "user": STAND_IN_USER,
            })),
            ("POST", "/oauth/revoke") if self.metadata => ok(&json!({})),
            ("GET", path) if path == user_path => {
                if self.fault == Fault::UserLookup {
                    let body =
                        json!({"message": "Stand-in failure", "request_id": "x"}).to_string();
                    format!(
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    ok(&json!({
                        "uuid": STAND_IN_USER,
                        "name": "Ada",
                        "slug": "ada",
                        "email": "ada@example.com",
                        "admin": false,
                        "locked": false,
                    }))
                }
            },
            _ => not_found(),
        }
    }
}

async fn read_request<S: AsyncRead + Unpin>(stream: &mut S) -> Option<Request> {
    let mut head = Vec::new();
    let mut byte = [0; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await.ok()? != 1 {
            return None;
        }
        head.extend_from_slice(&byte);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut request_line = head.lines().next()?.split(' ');
    let method = request_line.next()?.to_owned();
    // The API client joins its paths to a host that ends in `/`.
    let target = format!("/{}", request_line.next()?.trim_start_matches('/'));
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or_default();
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.ok()?;
    Some(Request {
        method,
        target,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

/// A TLS acceptor with a self-signed certificate for `127.0.0.1`, which the CLI takes with
/// `--insecure-host`.
#[expect(clippy::expect_used, reason = "test helper")]
pub fn tls_acceptor() -> tokio_rustls::TlsAcceptor {
    use tokio_rustls::rustls::{
        ServerConfig,
        crypto::aws_lc_rs,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
    };
    let cert = CertificateDer::from_pem_slice(STAND_IN_CERT.as_bytes()).expect("Invalid cert");
    let key = PrivateKeyDer::from_pem_slice(STAND_IN_KEY.as_bytes()).expect("Invalid key");
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("Invalid protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .expect("Invalid certificate");
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

/// A D-Bus socket that takes connections and never answers, as a bus whose Secret Service is
/// stuck.
pub struct SilentBus {
    path: PathBuf,
    connections: Arc<AtomicUsize>,
}

impl SilentBus {
    #[expect(clippy::expect_used, reason = "test helper")]
    pub fn listen(path: &Path) -> Self {
        let listener = tokio::net::UnixListener::bind(path).expect("Failed to bind the bus");
        let connections = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&connections);
        drop(tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _addr)) = listener.accept().await {
                held.push(stream);
                count.store(held.len(), Ordering::SeqCst);
            }
        }));
        Self {
            path: path.to_owned(),
            connections,
        }
    }

    pub fn address(&self) -> String {
        format!("unix:path={}", self.path.display())
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

/// The request's own `redirect_uri`, with `error` and the request's `state`.
#[expect(clippy::expect_used, reason = "test helper")]
fn refusal(request: &Request, error: &str) -> String {
    let request =
        Url::parse(&format!("http://stand-in{}", request.target)).expect("Invalid request");
    let mut location: Url = param(&request, "redirect_uri")
        .expect("Missing redirect_uri")
        .parse()
        .expect("Invalid redirect_uri");
    location
        .query_pairs_mut()
        .append_pair("error", error)
        .append_pair("state", &param(&request, "state").expect("Missing state"));
    location.into()
}

fn not_found() -> String {
    let body = json!({"message": "Not Found", "request_id": "x"}).to_string();
    format!(
        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// How many lines of the CLI's stderr are warnings.
pub fn warnings(output: &Output) -> usize {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter(|line| line.starts_with("Warning:"))
        .count()
}

fn ok(body: &Value) -> String {
    let body = body.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[expect(clippy::expect_used, reason = "test helper")]
pub fn spawn(mut command: Command) -> Child {
    command.spawn().expect("Failed to start the CLI")
}

#[expect(clippy::expect_used, reason = "test helper")]
pub async fn finish(child: Child) -> Output {
    tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .expect("The CLI never finished")
        .expect("The CLI failed to run")
}

/// Waits until `run` has the lock of the sign-ins open, as a run that needs it does.
#[expect(clippy::expect_used, clippy::panic, reason = "test helper")]
async fn wait_at_lock(run: &mut Child) {
    let pid = run.id().expect("The run was reaped");
    let wait = async {
        while !has_open(pid, LOCK_FILE) {
            if let Some(status) = run.try_wait().expect("Failed to poll") {
                panic!("The run never opened the lock: {status}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(WAIT, wait)
        .await
        .expect("The run never opened the lock");
}

/// Whether the process has a file of this name open.
fn has_open(pid: u32, name: &str) -> bool {
    std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|mut open| {
        open.any(|file| {
            file.and_then(|file| std::fs::read_link(file.path()))
                .is_ok_and(|path| path.ends_with(name))
        })
    })
}

/// The consent page URL the CLI printed on stderr for the reader to open, the last one before it
/// asks for the code.
#[expect(clippy::expect_used, clippy::panic, reason = "test helper")]
async fn printed_url(child: &mut Child) -> Url {
    let stderr = child.stderr.take().expect("Missing stderr");
    let find = async {
        let mut stderr = BufReader::new(stderr).lines();
        let mut printed = None;
        loop {
            let line = stderr
                .next_line()
                .await
                .expect("Failed to read the CLI")
                .unwrap_or_else(|| panic!("The CLI printed no URL"));
            if line.contains(PASTE_PROMPT) {
                return printed.unwrap_or_else(|| panic!("The CLI printed no URL"));
            }
            printed = console_url(&line).or(printed);
        }
    };
    tokio::time::timeout(WAIT, find)
        .await
        .expect("The CLI printed no URL in time")
}

/// The consent page URL the CLI printed on stderr while the browser opens, once the CLI has also
/// printed the `--no-browser` hint; and the rest of stderr, kept open.
#[expect(clippy::expect_used, clippy::panic, reason = "test helper")]
async fn printed_with_hint(
    child: &mut Child,
) -> (
    Url,
    tokio::io::Lines<BufReader<tokio::process::ChildStderr>>,
) {
    let stderr = child.stderr.take().expect("Missing stderr");
    let find = async {
        let mut stderr = BufReader::new(stderr).lines();
        let mut printed = None;
        loop {
            let line = stderr
                .next_line()
                .await
                .expect("Failed to read the CLI")
                .unwrap_or_else(|| panic!("The CLI printed no URL and hint"));
            printed = console_url(&line).or(printed);
            if line.contains(NO_BROWSER_HINT)
                && let Some(printed) = printed.take()
            {
                return (printed, stderr);
            }
        }
    };
    tokio::time::timeout(WAIT, find)
        .await
        .expect("The CLI printed no URL and hint before the redirect")
}

fn console_url(line: &str) -> Option<Url> {
    line.split_whitespace()
        .find_map(|word| word.parse::<Url>().ok())
        .filter(|url| url.as_str().starts_with(CONSOLE_URL))
}

/// The browser lands on `url`, the CLI's loopback redirect; the page it shows.
#[expect(clippy::expect_used, reason = "test helper")]
pub async fn land(url: &Url) -> String {
    let page = async {
        reqwest::get(url.clone())
            .await
            .expect("The CLI's redirect failed")
            .text()
            .await
            .expect("Invalid page")
    };
    tokio::time::timeout(WAIT, page)
        .await
        .expect("The CLI never answered its redirect")
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn redirect(resp: reqwest::Response) -> Url {
    let body: Value = resp.json().await.expect("Invalid redirect");
    string(&body, "url").parse().expect("Invalid redirect URL")
}

pub fn param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

#[expect(clippy::expect_used, reason = "test helper")]
pub fn string(value: &Value, name: &str) -> String {
    value[name].as_str().expect("Missing string").to_owned()
}

pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn all(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

pub fn assert_success(output: &Output) {
    assert!(output.status.success(), "{}", all(output));
}
