#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for turning the alert digest or usage alerts off by the token the email
//! carries, from a mail client's one-click unsubscribe and from the console's page.

use bencher_api_tests::{LogCapture, TestServer, TestUser};
use bencher_json::{AlertDigest, DateTime, Jwt, ProjectUuid, UnsubscribeScope, UsageAlert};
use bencher_schema::{model::user::QueryUser, schema};
use bencher_token::TokenKey;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;
use serde_json::{Value, json};

const UNSUBSCRIBE: &str = "/v0/auth/unsubscribe";
const YEAR: u32 = 365 * 24 * 60 * 60;
const DAY: i64 = 24 * 60 * 60;
const SAME_ORIGIN: (&str, &str) = ("Sec-Fetch-Site", "same-origin");
const ONE_CLICK: &str = "List-Unsubscribe=One-Click";

/// How a request to unsubscribe comes.
#[derive(Clone, Copy, Debug)]
enum Sent {
    /// The console's page, from its own origin, with no body.
    Page,
    /// A mail client's one-click unsubscribe, from no origin, as a URL encoded form.
    OneClick,
    /// The same, as a multipart form, which RFC 8058 allows too.
    OneClickMultipart,
}

// The page's press turns the user's digest off and changes nothing else of theirs, the mark
// included, and a second press succeeds and changes nothing.
// Kills an endpoint that writes another field, bumps the row's modified time, resets the mark, or
// refuses a second press.
#[tokio::test]
async fn turns_the_digest_off_and_nothing_else_and_again() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", "ada@example.com").await;
    let grace = server.signup("Grace", "grace@example.com").await;
    let created = user_row(&server, &ada).created;
    let mark = days_before(created, 3);
    diesel::update(schema::user::table.filter(schema::user::uuid.eq(ada.uuid)))
        .set(schema::user::digest_through.eq(mark))
        .execute(&mut server.db_conn())
        .expect("Failed to set the mark");
    let before = user_row(&server, &ada);
    assert_eq!(before.digest_through, mark);
    let graces = user_row(&server, &grace);
    let token = unsubscribe_token(&server, &ada);

    let (status, json) = post(&server, token.as_ref(), Sent::Page).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let mut unsubscribed = before;
    unsubscribed.digest = AlertDigest::Never;
    let unsubscribed = format!("{unsubscribed:?}");
    assert_eq!(format!("{:?}", user_row(&server, &ada)), unsubscribed);

    let (status, json) = post(&server, token.as_ref(), Sent::Page).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(format!("{:?}", user_row(&server, &ada)), unsubscribed);
    assert_eq!(
        format!("{:?}", user_row(&server, &grace)),
        format!("{graces:?}")
    );
}

// A usage alert's token turns usage alerts off, and a token with no scope, as a digest already in
// an inbox can carry, turns the digest off. Each changes nothing else of the user's.
// Kills an endpoint that ignores the scope, turns both off, or refuses a token with none.
#[tokio::test]
async fn turns_off_only_what_the_token_names() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", "ada@example.com").await;
    let grace = server.signup("Grace", "grace@example.com").await;
    let row = |user| format!("{:?}", user_row(&server, user));

    let before = user_row(&server, &ada);
    let token = scoped_token(&server, &ada, UnsubscribeScope::UsageAlert);
    let (status, json) = post(&server, token.as_ref(), Sent::OneClick).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let no_usage_alerts = QueryUser {
        usage_alert: UsageAlert::Never,
        ..before
    };
    assert_eq!(row(&ada), format!("{no_usage_alerts:?}"));

    let before = user_row(&server, &grace);
    let token = raw_token(&server, &grace, &json!({}));
    let (status, json) = post(&server, token.as_ref(), Sent::Page).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let no_digest = QueryUser {
        digest: AlertDigest::Never,
        ..before
    };
    assert_eq!(row(&grace), format!("{no_digest:?}"));

    let token = raw_token(&server, &ada, &json!({}));
    let (status, json) = post(&server, token.as_ref(), Sent::OneClick).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let neither = QueryUser {
        digest: AlertDigest::Never,
        ..no_usage_alerts
    };
    assert_eq!(row(&ada), format!("{neither:?}"));
}

// A mail client posts its one-click form from no origin, as a URL encoded or a multipart form,
// and either turns the digest off.
// Kills an endpoint that asks the console's origin of a one-click request, or that cannot take
// its form.
#[tokio::test]
async fn one_click_form_turns_the_digest_off() {
    let server = TestServer::new().await;
    for (sent, email) in [
        (Sent::OneClick, "ada@example.com"),
        (Sent::OneClickMultipart, "grace@example.com"),
    ] {
        let user = server.signup("Ada", email).await;
        let token = unsubscribe_token(&server, &user);

        let (status, json) = post(&server, token.as_ref(), sent).await;
        assert_eq!(status, StatusCode::OK, "{sent:?} {json}");
        assert_eq!(
            user_row(&server, &user).digest,
            AlertDigest::Never,
            "{sent:?}"
        );
    }
}

// A token that is not one, one of another audience, an expired one, one another key signed, one
// whose signature changed, one whose scope changed, one with a scope the server does not know, and
// one for a user who no longer exists get one refusal, which names nobody, and change nothing.
// Kills an endpoint that tells the cases apart, names the user, or writes on a refusal.
#[tokio::test]
async fn refuses_every_bad_token_alike_and_names_nobody() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", "ada@example.com").await;
    let before = format!("{:?}", user_row(&server, &ada));
    let now = server.context().clock.now();
    let token_key = server.token_key();
    let other_key = TokenKey::new(
        token_key.issuer.clone(),
        &"ANOTHER_SERVERS_SECRET_KEY"
            .parse()
            .expect("Invalid secret"),
    )
    .expect("Invalid secret key");
    let state = token_key
        .new_github_state(now, YEAR, ada.uuid, ProjectUuid::new(), false)
        .expect("Failed to make a GitHub state");
    let [expired_digest, expired_usage_alert] =
        [UnsubscribeScope::Digest, UnsubscribeScope::UsageAlert].map(|scope| {
            token_key
                .new_unsubscribe(days_before(now, 2), 1, ada.uuid, scope)
                .expect("Failed to make a token")
        });
    let signed_elsewhere = other_key
        .new_unsubscribe(now, YEAR, ada.uuid, UnsubscribeScope::UsageAlert)
        .expect("Failed to make a token");
    let unknown_scope = raw_token(&server, &ada, &json!({"scope": "everything"}));
    let token = unsubscribe_token(&server, &ada);
    let (unsigned, signature) = token.as_ref().rsplit_once('.').expect("No signature");
    let changed = if signature.starts_with('A') { 'B' } else { 'A' };
    let tampered = format!(
        "{unsigned}.{changed}{}",
        signature.get(1..).expect("Empty signature")
    );
    let usage_alert = scoped_token(&server, &ada, UnsubscribeScope::UsageAlert);
    let (rescoped, _) = usage_alert.as_ref().rsplit_once('.').expect("No signature");
    let rescoped = format!("{rescoped}.{signature}");
    let gone = server.signup("Gone", "gone@example.com").await;
    let gone_token = unsubscribe_token(&server, &gone);
    delete_user(&server, &gone);

    let mut refusals = Vec::new();
    for token in [
        "not-a-token",
        state.as_ref(),
        expired_digest.as_ref(),
        expired_usage_alert.as_ref(),
        signed_elsewhere.as_ref(),
        tampered.as_str(),
        rescoped.as_str(),
        unknown_scope.as_ref(),
        gone_token.as_ref(),
    ] {
        for sent in [Sent::Page, Sent::OneClick] {
            let (status, mut json) = post(&server, token, sent).await;
            for named in [
                ada.email.as_ref(),
                &ada.uuid.to_string(),
                "Ada",
                gone.email.as_ref(),
                &gone.uuid.to_string(),
            ] {
                assert!(!json.to_string().contains(named), "{json}");
            }
            // Each error carries its own request's ID.
            json["request_id"] = Value::Null;
            refusals.push((status, json));
        }
    }
    let first = refusals.first().expect("No refusal").clone();
    assert_eq!(first.0, StatusCode::BAD_REQUEST);
    assert_eq!(first.1["error_code"], "invalid_unsubscribe");
    assert!(
        refusals.iter().all(|refusal| *refusal == first),
        "{refusals:?}"
    );
    assert_eq!(format!("{:?}", user_row(&server, &ada)), before);
}

// The server logs each request, one that turns the digest off and one it refuses, and never the
// token in its query.
// Kills a log that holds a request's whole URI.
#[tokio::test]
async fn the_log_holds_each_request_and_no_token() {
    let capture = LogCapture::default();
    let server = TestServer::new_with_log(capture.logger()).await;
    let ada = server.signup("Ada", "ada@example.com").await;
    let token = unsubscribe_token(&server, &ada);

    let (status, json) = post(&server, token.as_ref(), Sent::OneClick).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    delete_user(&server, &ada);
    let (status, json) = post(&server, token.as_ref(), Sent::OneClick).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");

    let lines = capture.lines();
    let completed = lines
        .iter()
        .filter(|line| line.contains("request completed") && line.contains(UNSUBSCRIBE))
        .count();
    assert_eq!(completed, 2, "{lines:?}");
    assert!(
        lines.iter().all(|line| !line.contains(token.as_ref())),
        "{lines:?}"
    );
}

// A link scanner fetches every link in an email, so a GET turns nothing off.
#[tokio::test]
async fn get_is_not_served() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", "ada@example.com").await;
    let token = unsubscribe_token(&server, &ada);

    let resp = server
        .client
        .get(server.api_url(UNSUBSCRIBE))
        .query(&[("token", token.as_ref())])
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(user_row(&server, &ada).digest, AlertDigest::Daily);
}

async fn post(server: &TestServer, token: &str, sent: Sent) -> (StatusCode, Value) {
    let request = server
        .client
        .post(server.api_url(UNSUBSCRIBE))
        .query(&[("token", token)]);
    let request = match sent {
        Sent::Page => request.header(SAME_ORIGIN.0, SAME_ORIGIN.1),
        Sent::OneClick => request
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(ONE_CLICK),
        Sent::OneClickMultipart => request
            .header("Content-Type", "multipart/form-data; boundary=b")
            .body(
                "--b\r\nContent-Disposition: form-data; name=\"List-Unsubscribe\"\r\n\r\nOne-Click\r\n--b--\r\n",
            ),
    };
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("No body");
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn unsubscribe_token(server: &TestServer, user: &TestUser) -> Jwt {
    scoped_token(server, user, UnsubscribeScope::Digest)
}

fn scoped_token(server: &TestServer, user: &TestUser, scope: UnsubscribeScope) -> Jwt {
    server
        .token_key()
        .new_unsubscribe(server.context().clock.now(), YEAR, user.uuid, scope)
        .expect("Failed to make a token")
}

/// A token the server signed with the claims every unsubscribe token has carried, and `more`.
fn raw_token(server: &TestServer, user: &TestUser, more: &Value) -> Jwt {
    let token_key = server.token_key();
    let now = server.context().clock.now().timestamp();
    let mut claims = json!({
        "aud": "unsubscribe",
        "exp": now + i64::from(YEAR),
        "iat": now,
        "iss": token_key.issuer,
        "sub": user.uuid,
    });
    claims
        .as_object_mut()
        .expect("No claims")
        .extend(more.as_object().expect("Not an object").clone());
    jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &claims,
        &token_key.encoding,
    )
    .expect("Failed to sign the claims")
    .parse()
    .expect("Not a JWT")
}

fn user_row(server: &TestServer, user: &TestUser) -> QueryUser {
    schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .first(&mut server.db_conn())
        .expect("No user")
}

/// Remove the user's row, as no endpoint can, past the rows that point at it.
fn delete_user(server: &TestServer, user: &TestUser) {
    let mut conn = server.db_conn();
    diesel::sql_query("PRAGMA foreign_keys = OFF")
        .execute(&mut conn)
        .expect("Failed to turn foreign keys off");
    diesel::delete(schema::user::table.filter(schema::user::uuid.eq(user.uuid)))
        .execute(&mut conn)
        .expect("Failed to delete the user");
}

fn days_before(now: DateTime, days: i64) -> DateTime {
    DateTime::try_from(now.timestamp() - days * DAY).expect("Invalid time")
}
