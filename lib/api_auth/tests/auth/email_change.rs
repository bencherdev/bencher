#![expect(
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for reading and confirming an email change by the secret its link carries.

#[cfg(feature = "plus")]
use bencher_api_tests::TestServerOptions;
use bencher_api_tests::{
    TestServer, TestUser,
    helpers::{assert_database_locked, seed_token},
    session_cookie,
};
use bencher_json::{
    DateTime, EmailChangeSecret, JsonEmailChange, SessionToken, SessionTokenHash, TokenUuid,
    UserKey,
};
#[cfg(feature = "plus")]
use bencher_json::{
    RELAY_CLIENT_IP, RELAY_SECRET as RELAY_SECRET_HEADER, system::config::JsonRateLimiting,
};
#[cfg(feature = "plus")]
use bencher_schema::context::RateLimiting;
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;
use serde_json::{Value, json};

const ADA: &str = "ada@example.com";
const NEW: &str = "ada@lovelace.dev";
const MINUTE: i64 = 60;
const SAME_ORIGIN: (&str, &str) = ("Sec-Fetch-Site", "same-origin");
const CROSS_SITE: (&str, &str) = ("Sec-Fetch-Site", "cross-site");
const READ: &str = "/v0/auth/email/change";
const CONFIRM: &str = "/v0/auth/email/change/confirm";

// The read names the user's email and the new one to anyone with the secret, and nothing else.
#[tokio::test]
async fn read_names_both_addresses_while_it_waits() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let secret = server.email_change(&ada, Some(&server.session(&ada)), NEW);

    let (status, json) = post(&server, READ, &secret, None, SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let change: JsonEmailChange = serde_json::from_value(json.clone()).expect("Invalid change");
    assert_eq!(
        (change.email.as_ref(), change.new_email.as_ref()),
        (ADA, NEW)
    );
    assert!(!json.to_string().contains(secret.as_ref()));
    assert_eq!(email_of(&server, &ada), ADA);
}

// A change no row holds, one that expired, and one asked for again are one refusal, which tells
// none of them apart; a confirmed change reads as used until it expires, then as expired.
// Kills a read that tells an unknown secret from a dead one, or a used change from either.
#[tokio::test]
async fn read_refuses_unknown_expired_and_renewed_alike_and_a_used_one_as_used() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let grace = server.signup("Grace", "grace@example.com").await;
    let alan = server.signup("Alan", "alan@example.com").await;
    let unknown = EmailChangeSecret::generate().expect("Failed to make a secret");
    let expired = server.email_change_at(&ada, None, NEW, minutes_ago(30));
    let renewed = server.email_change(&grace, None, "grace@hopper.dev");
    let _renewal = server.email_change(&grace, None, "grace@hopper.dev");
    let alans = server.session(&alan);
    let used = server.email_change(&alan, Some(&alans), "alan@turing.dev");
    assert_eq!(
        post(&server, CONFIRM, &used, Some(&alans), SAME_ORIGIN)
            .await
            .0,
        StatusCode::OK
    );

    let refusals: Vec<(StatusCode, Value)> = [
        post(&server, READ, &unknown, None, SAME_ORIGIN).await,
        post(&server, READ, &expired, None, SAME_ORIGIN).await,
        post(&server, READ, &renewed, None, SAME_ORIGIN).await,
    ]
    .into_iter()
    .map(|(status, mut json)| {
        // Each error carries its own request's ID.
        json["request_id"] = Value::Null;
        (status, json)
    })
    .collect();
    let first = refusals.first().expect("No refusal").clone();
    assert_eq!(first.0, StatusCode::BAD_REQUEST);
    assert_eq!(first.1["error_code"], "email_change_expired");
    assert!(
        refusals.iter().all(|refusal| *refusal == first),
        "{refusals:?}"
    );

    let (status, json) = post(&server, READ, &used, None, SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["error_code"], "email_change_used");
}

// A confirmed change reads as used only until it expires, and from then on as expired, both to a
// read and to a confirm.
#[tokio::test]
async fn used_change_reads_as_expired_once_it_expires() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let asking = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), NEW);
    assert_eq!(
        post(&server, CONFIRM, &secret, Some(&asking), SAME_ORIGIN)
            .await
            .0,
        StatusCode::OK
    );
    diesel::update(schema::email_change::table)
        .set(schema::email_change::expiration.eq(minutes_ago(1).timestamp()))
        .execute(&mut server.db_conn())
        .expect("Failed to age the change");

    for path in [READ, CONFIRM] {
        let (status, json) = post(&server, path, &secret, Some(&asking), SAME_ORIGIN).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {json}");
        assert_eq!(json["error_code"], "email_change_expired", "{path}");
    }
    assert_eq!(email_of(&server, &ada), NEW);
}

// Both endpoints serve the console alone, and a confirm from another site changes nothing.
#[tokio::test]
async fn read_and_confirm_need_the_console_origin() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let session = server.session(&ada);
    let secret = server.email_change(&ada, Some(&session), NEW);

    for path in [READ, CONFIRM] {
        for session in [None, Some(&session)] {
            let (status, json) = post(&server, path, &secret, session, CROSS_SITE).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
            assert_eq!(json["error_code"], "cross_origin", "{path}");
        }
    }
    assert_eq!(email_of(&server, &ada), ADA);
    assert_eq!(confirmed(&server, &ada), None);
}

// Both endpoints are charged to the reader's address, as starting a sign-in is, so secrets cannot
// be guessed faster than sign-ins can start.
#[cfg(feature = "plus")]
#[tokio::test]
async fn read_and_confirm_are_charged_to_the_readers_address() {
    const RELAY_SECRET: &str = "a-relay-secret-for-tests";
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(json!({"public": {"attempts": {"minute": 2}}}))
            .expect("Invalid rate limiting");
    let server = TestServer::new_with_options(TestServerOptions {
        relay_secret: Some(RELAY_SECRET.parse().expect("Invalid secret")),
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    })
    .await;
    let unknown = EmailChangeSecret::generate().expect("Failed to make a secret");
    let relayed = |path: &str, ip: &'static str| {
        server
            .client
            .post(server.api_url(path))
            .header(SAME_ORIGIN.0, SAME_ORIGIN.1)
            .header(RELAY_SECRET_HEADER, RELAY_SECRET)
            .header(RELAY_CLIENT_IP, ip)
            .json(&json!({"secret": unknown.as_ref()}))
    };
    for path in [READ, CONFIRM] {
        let resp = relayed(path, "203.0.113.7")
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{path}");
    }
    for path in [READ, CONFIRM] {
        let resp = relayed(path, "203.0.113.7")
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS, "{path}");
        let json: Value = resp.json().await.expect("Invalid body");
        assert_eq!(json["error_code"], "too_many_attempts", "{path}");
    }
    let resp = relayed(CONFIRM, "203.0.113.8")
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// Confirming in the session that asked for the change switches the email, proven, revokes the
// legacy tokens, marks the change used, ends every session of the user but the asking one, leaves
// another user's sessions and the user's keys alone, and works once.
// Kills a confirm that ends the asking session or another user's, keeps another of the user's,
// leaves a legacy token, ends a key, or works twice.
#[tokio::test]
async fn confirm_in_the_asking_session_switches_once_and_keeps_only_it() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let grace = server.signup("Grace", "grace@example.com").await;
    let key = server.create_user_key(&ada, "Ada Key").await;
    let api_token = seed_token(&server, &ada, "Legacy Token");
    let asking = server.session(&ada);
    let other = server.session(&ada);
    let graces = server.session(&grace);
    let secret = server.email_change(&ada, Some(&asking), NEW);

    let (status, json) = post(&server, CONFIRM, &secret, Some(&asking), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let change: JsonEmailChange = serde_json::from_value(json).expect("Invalid change");
    assert_eq!(change.new_email.as_ref(), NEW);
    assert_eq!(email_of(&server, &ada), NEW);
    assert!(email_verified_of(&server, &ada).is_some());
    assert!(revoked(&server, api_token.uuid).is_some());
    assert!(confirmed(&server, &ada).is_some());
    assert!(session_exists(&server, &asking));
    assert!(!session_exists(&server, &other));
    assert!(session_exists(&server, &graces));
    assert_eq!(view_status(&server, &key, &ada).await, StatusCode::OK);

    let (status, json) = post(&server, CONFIRM, &secret, Some(&asking), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        json.get("error_code").and_then(Value::as_str),
        Some("email_change_used")
    );
}

// Anywhere but the session that asked, a confirm gets one refusal and changes nothing: signed
// out, in another session of the user's, in another user's session, in the asking session once
// it has ended, and in a session of the user's when the change names none.
// Kills a confirm that takes no credential, any session of the user's, any session at all, a
// session that has ended, or a change that names no session.
#[tokio::test]
async fn confirm_signed_out_refuses_and_changes_nothing() {
    confirm_refuses_and_changes_nothing(OpenedIn::SignedOut).await;
}

#[tokio::test]
async fn confirm_in_another_session_refuses_and_changes_nothing() {
    confirm_refuses_and_changes_nothing(OpenedIn::Other).await;
}

#[tokio::test]
async fn confirm_in_another_users_session_refuses_and_changes_nothing() {
    confirm_refuses_and_changes_nothing(OpenedIn::AnotherUser).await;
}

#[tokio::test]
async fn confirm_in_an_ended_asking_session_refuses_and_changes_nothing() {
    confirm_refuses_and_changes_nothing(OpenedIn::Ended).await;
}

#[tokio::test]
async fn confirm_of_a_change_that_names_no_session_refuses_and_changes_nothing() {
    confirm_refuses_and_changes_nothing(OpenedIn::NoAskingSession).await;
}

#[tokio::test]
async fn confirm_with_a_key_beside_the_asking_session_refuses_and_changes_nothing() {
    confirm_refuses_and_changes_nothing(OpenedIn::AskingWithKey).await;
}

#[derive(Debug, Clone, Copy)]
enum OpenedIn {
    SignedOut,
    Other,
    AnotherUser,
    /// The asking session, which has ended since: past its absolute life, its row still kept.
    Ended,
    /// A session of the user's, for a change whose asking session is gone.
    NoAskingSession,
    /// The asking session's cookie beside the user's key, which wins as a bearer always does.
    AskingWithKey,
}

async fn confirm_refuses_and_changes_nothing(opened_in: OpenedIn) {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let grace = server.signup("Grace", "grace@example.com").await;
    let api_token = seed_token(&server, &ada, "Legacy Token");
    let other = server.session(&ada);
    let graces = server.session(&grace);
    // Made last, since a new session clears the ones that have ended.
    let asking = match opened_in {
        OpenedIn::Ended => server.session_at(&ada, days_ago(90)),
        OpenedIn::SignedOut
        | OpenedIn::Other
        | OpenedIn::AnotherUser
        | OpenedIn::NoAskingSession
        | OpenedIn::AskingWithKey => server.session(&ada),
    };
    let secret = server.email_change(
        &ada,
        (!matches!(opened_in, OpenedIn::NoAskingSession)).then_some(&asking),
        NEW,
    );
    let cookie = match opened_in {
        OpenedIn::SignedOut => None,
        OpenedIn::Other | OpenedIn::NoAskingSession => Some(&other),
        OpenedIn::AnotherUser => Some(&graces),
        OpenedIn::Ended | OpenedIn::AskingWithKey => Some(&asking),
    };

    let (status, json) = if matches!(opened_in, OpenedIn::AskingWithKey) {
        post_with_key(&server, &secret, cookie, &ada.token).await
    } else {
        post(&server, CONFIRM, &secret, cookie, SAME_ORIGIN).await
    };
    assert_eq!(status, StatusCode::FORBIDDEN, "{opened_in:?}: {json}");
    assert_eq!(
        json.get("error_code").and_then(Value::as_str),
        Some("email_change_elsewhere"),
        "{opened_in:?}"
    );
    assert_eq!(email_of(&server, &ada), ADA);
    assert_eq!(confirmed(&server, &ada), None);
    assert_eq!(revoked(&server, api_token.uuid), None);
    assert!(session_exists(&server, &asking));
    assert!(session_exists(&server, &other));
    assert!(session_exists(&server, &graces));
}

// A new email another user took is told only to the session that asked: from another session of
// the user's, the confirm gets the one refusal, not the conflict.
// Kills a confirm that tells whether the new email is taken before it checks the session.
#[tokio::test]
async fn confirm_of_a_taken_email_from_another_session_refuses_without_the_conflict() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let asking = server.session(&ada);
    let other = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), NEW);
    let _taken = server.signup("Other Ada", NEW).await;

    let (status, json) = post(&server, CONFIRM, &secret, Some(&other), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(
        json.get("error_code").and_then(Value::as_str),
        Some("email_change_elsewhere")
    );
    assert_eq!(email_of(&server, &ada), ADA);
    assert_eq!(confirmed(&server, &ada), None);
}

// Ending the asking session frees its row, which a new session may take; the change names no
// session from then on, so the press of the session that took the freed ID gets the one refusal.
// Kills a change that keeps naming the asking session once it has ended.
#[tokio::test]
async fn confirm_from_a_session_that_took_the_asking_sessions_freed_id_refuses() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let grace = server.signup("Grace", "grace@example.com").await;
    // The newest session, so its row is the one a new session takes once it is freed.
    let asking = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), NEW);
    let asking_id = session_row(&server, &asking);
    let resp = server
        .client
        .delete(server.api_url("/v0/auth/session"))
        .header(SAME_ORIGIN.0, SAME_ORIGIN.1)
        .header("Cookie", session_cookie(&asking))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let graces = server.session(&grace);
    assert_eq!(session_row(&server, &graces), asking_id);

    let (status, json) = post(&server, CONFIRM, &secret, Some(&graces), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(
        json.get("error_code").and_then(Value::as_str),
        Some("email_change_elsewhere")
    );
    assert_eq!(email_of(&server, &ada), ADA);
    assert_eq!(confirmed(&server, &ada), None);
}

// With a relay secret set, the asking session's cookie counts only through the relay: sent around
// it, the confirm gets the one refusal and changes nothing, and through it, the confirm switches.
// Kills a confirm that reads a cookie the relay did not carry.
#[cfg(feature = "plus")]
#[tokio::test]
async fn confirm_with_the_asking_cookie_around_the_relay_refuses() {
    const RELAY_SECRET: &str = "a-relay-secret-for-tests";
    let server = TestServer::new_with_options(TestServerOptions {
        relay_secret: Some(RELAY_SECRET.parse().expect("Invalid secret")),
        ..TestServerOptions::default()
    })
    .await;
    let ada = server.signup("Ada", ADA).await;
    let asking = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), NEW);

    let (status, json) = post(&server, CONFIRM, &secret, Some(&asking), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(
        json.get("error_code").and_then(Value::as_str),
        Some("email_change_elsewhere")
    );
    assert_eq!(email_of(&server, &ada), ADA);
    assert_eq!(confirmed(&server, &ada), None);

    let resp = server
        .client
        .post(server.api_url(CONFIRM))
        .header(SAME_ORIGIN.0, SAME_ORIGIN.1)
        .header(RELAY_SECRET_HEADER, RELAY_SECRET)
        .header("Cookie", session_cookie(&asking))
        .json(&json!({"secret": secret.as_ref()}))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(email_of(&server, &ada), NEW);
}

// Confirms sent together switch the email once: one confirms and every other reads it as used.
#[tokio::test]
async fn parallel_confirms_switch_once() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let asking = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), NEW);

    let mut requests = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let request = server
            .client
            .post(server.api_url(CONFIRM))
            .header(SAME_ORIGIN.0, SAME_ORIGIN.1)
            .header("Cookie", session_cookie(&asking))
            .json(&json!({"secret": secret.as_ref()}));
        requests.spawn(async move {
            let resp = request.send().await.expect("Request failed");
            let status = resp.status();
            let json: Value = resp.json().await.unwrap_or(Value::Null);
            (status, json)
        });
    }
    let answers = requests.join_all().await;
    let confirmed_count = answers
        .iter()
        .filter(|(status, _)| *status == StatusCode::OK)
        .count();
    assert_eq!(confirmed_count, 1, "{answers:?}");
    assert!(
        answers
            .iter()
            .filter(|(status, _)| *status != StatusCode::OK)
            .all(|(status, json)| *status == StatusCode::BAD_REQUEST
                && json["error_code"] == "email_change_used"),
        "{answers:?}"
    );
    assert_eq!(email_of(&server, &ada), NEW);
    assert!(session_exists(&server, &asking));
}

// An expired change, a renewed change's earlier link, and a change whose user's email moved since
// the ask each refuse as expired and change nothing.
#[tokio::test]
async fn confirm_of_an_expired_change_refuses_and_changes_nothing() {
    confirm_refuses_as_expired_and_changes_nothing(Refused::Expired).await;
}

#[tokio::test]
async fn confirm_of_a_renewed_changes_earlier_link_refuses_and_changes_nothing() {
    confirm_refuses_as_expired_and_changes_nothing(Refused::Renewed).await;
}

// A server admin's change ends the pending change, so the email moves under one only by a write
// that skips the API, which the confirm still refuses.
#[tokio::test]
async fn confirm_after_the_email_moved_refuses_and_changes_nothing() {
    confirm_refuses_as_expired_and_changes_nothing(Refused::Moved).await;
}

#[derive(Debug, Clone, Copy)]
enum Refused {
    Expired,
    Renewed,
    Moved,
}

async fn confirm_refuses_as_expired_and_changes_nothing(refused: Refused) {
    const MOVED: &str = "ada@moved.example";
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let api_token = seed_token(&server, &ada, "Legacy Token");
    let asking = server.session(&ada);
    let other = server.session(&ada);
    let secret = match refused {
        Refused::Expired => server.email_change_at(&ada, Some(&asking), NEW, minutes_ago(30)),
        Refused::Renewed => {
            let first = server.email_change(&ada, Some(&asking), NEW);
            let _renewed = server.email_change(&ada, Some(&asking), "ada@babbage.dev");
            first
        },
        Refused::Moved => {
            let secret = server.email_change(&ada, Some(&asking), NEW);
            diesel::update(schema::user::table.filter(schema::user::uuid.eq(ada.uuid)))
                .set(schema::user::email.eq(MOVED))
                .execute(&mut server.db_conn())
                .expect("Failed to move the email");
            secret
        },
    };
    let before = email_of(&server, &ada);

    let (status, json) = post(&server, CONFIRM, &secret, None, SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(
        json.get("error_code").and_then(Value::as_str),
        Some("email_change_expired")
    );
    assert_eq!(email_of(&server, &ada), before);
    assert_eq!(confirmed(&server, &ada), None);
    assert!(session_exists(&server, &other));
    assert_eq!(revoked(&server, api_token.uuid), None);
}

// A new email another user signed up with since the ask is a conflict that changes nothing.
#[tokio::test]
async fn confirm_of_a_taken_email_conflicts_and_changes_nothing() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let api_token = seed_token(&server, &ada, "Legacy Token");
    let asking = server.session(&ada);
    let other = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), NEW);
    let _taken = server.signup("Other Ada", NEW).await;

    let (status, json) = post(&server, CONFIRM, &secret, Some(&asking), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert!(
        json["message"]
            .as_str()
            .is_some_and(|message| message.contains("The email is already in use")),
        "{json}"
    );
    assert_eq!(email_of(&server, &ada), ADA);
    assert_eq!(confirmed(&server, &ada), None);
    assert_eq!(revoked(&server, api_token.uuid), None);
    assert!(session_exists(&server, &other));
}

// A confirm that another connection's lock held out past the busy timeout is a retryable 503 that
// changes nothing, and a retry once the lock is gone switches.
// Kills the lock answered as a non-retryable 500.
#[tokio::test]
async fn confirm_behind_a_held_lock_is_retryable() {
    let server = TestServer::new_with_busy_timeout(std::time::Duration::from_millis(100)).await;
    let ada = server.signup("Ada", ADA).await;
    let asking = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), NEW);

    let lock = server.hold_the_write_lock();
    let resp = server
        .client
        .post(server.api_url(CONFIRM))
        .header(SAME_ORIGIN.0, SAME_ORIGIN.1)
        .header("Cookie", session_cookie(&asking))
        .json(&json!({"secret": secret.as_ref()}))
        .send()
        .await
        .expect("Request failed");
    assert_database_locked(resp).await;
    drop(lock);
    assert_eq!(email_of(&server, &ada), ADA);
    let (status, json) = post(&server, CONFIRM, &secret, Some(&asking), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(email_of(&server, &ada), NEW);
}

// A server admin's lock ends the pending change, so a user is locked under one only by a write that
// skips the API, which the confirm refuses as a locked account's sign-in is, changing nothing.
#[tokio::test]
async fn confirm_refuses_a_locked_user() {
    let server = TestServer::new().await;
    let ada = server.signup("Ada", ADA).await;
    let secret = server.email_change(&ada, None, NEW);
    diesel::update(schema::user::table.filter(schema::user::uuid.eq(ada.uuid)))
        .set(schema::user::locked.eq(true))
        .execute(&mut server.db_conn())
        .expect("Failed to lock the user");

    let (status, json) = post(&server, CONFIRM, &secret, None, SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["error_code"], "locked");
    assert_eq!(email_of(&server, &ada), ADA);
    assert_eq!(confirmed(&server, &ada), None);
}

// Fails if a confirmed email joins the organization with its single sign-on domain when that
// organization has no valid license.
#[cfg(feature = "plus")]
#[tokio::test]
async fn confirm_joins_no_unlicensed_single_sign_on() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "admin@example.com").await;
    let org = server.create_org(&admin, "Unlicensed Sso Org").await;
    bencher_api_tests::helpers::insert_sso(&server, &org, "unlicensed.example.com");
    let ada = server.signup("Ada", ADA).await;
    let asking = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), "ada@unlicensed.example.com");

    let (status, json) = post(&server, CONFIRM, &secret, Some(&asking), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(email_of(&server, &ada), "ada@unlicensed.example.com");
    assert!(!bencher_api_tests::helpers::user_organizations(&server, ada.uuid).contains(&org.uuid));
}

// A confirmed email joins the organization whose single sign-on domain it has, as an email proof
// at sign-in does, and the user's OAuth grants and provider pins stay.
#[cfg(feature = "plus")]
#[tokio::test]
async fn confirm_joins_single_sign_on_and_keeps_grants_and_pins() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "admin@example.com").await;
    let org = server.create_org(&admin, "Sso Org").await;
    server.license_org(&admin, &org).await;
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{}/sso", org.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&json!({ "domain": "sso.example.com" }))
        .send()
        .await
        .expect("Request failed");
    assert!(resp.status().is_success(), "{}", resp.status());
    let ada = server.signup("Ada", ADA).await;
    let grant = bencher_api_tests::helpers::seed_oauth_grant(
        &server,
        &ada,
        &"projects:read".parse().expect("Invalid scopes"),
        &bencher_api_tests::helpers::oauth_resource(),
        None,
        DateTime::now(),
    );
    let user_id: i32 = schema::user::table
        .filter(schema::user::uuid.eq(ada.uuid))
        .select(schema::user::id)
        .first(&mut server.db_conn())
        .expect("No user");
    diesel::insert_into(schema::provider_pin::table)
        .values((
            schema::provider_pin::user_id.eq(user_id),
            schema::provider_pin::provider.eq(0),
            schema::provider_pin::account_id.eq("12345"),
            schema::provider_pin::handle.eq("ada"),
            schema::provider_pin::created.eq(0i64),
        ))
        .execute(&mut server.db_conn())
        .expect("Failed to pin");
    assert!(!bencher_api_tests::helpers::user_organizations(&server, ada.uuid).contains(&org.uuid));
    let asking = server.session(&ada);
    let secret = server.email_change(&ada, Some(&asking), "ada@sso.example.com");

    let (status, json) = post(&server, CONFIRM, &secret, Some(&asking), SAME_ORIGIN).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(bencher_api_tests::helpers::user_organizations(&server, ada.uuid).contains(&org.uuid));
    assert_eq!(
        schema::oauth_grant::table
            .filter(schema::oauth_grant::uuid.eq(grant.uuid))
            .count()
            .get_result::<i64>(&mut server.db_conn())
            .expect("Failed to count"),
        1
    );
    assert_eq!(
        schema::provider_pin::table
            .filter(schema::provider_pin::user_id.eq(user_id))
            .count()
            .get_result::<i64>(&mut server.db_conn())
            .expect("Failed to count"),
        1
    );
}

async fn post(
    server: &TestServer,
    path: &str,
    secret: &EmailChangeSecret,
    session: Option<&SessionToken>,
    origin: (&str, &str),
) -> (StatusCode, Value) {
    let mut request = server
        .client
        .post(server.api_url(path))
        .header(origin.0, origin.1)
        .json(&json!({"secret": secret.as_ref()}));
    if let Some(session) = session {
        request = request.header("Cookie", session_cookie(session));
    }
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("No body");
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// A confirm from the console in `session`, with `key` as its bearer too.
async fn post_with_key(
    server: &TestServer,
    secret: &EmailChangeSecret,
    session: Option<&SessionToken>,
    key: &str,
) -> (StatusCode, Value) {
    let mut request = server
        .client
        .post(server.api_url(CONFIRM))
        .header(SAME_ORIGIN.0, SAME_ORIGIN.1)
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(key),
        )
        .json(&json!({"secret": secret.as_ref()}));
    if let Some(session) = session {
        request = request.header("Cookie", session_cookie(session));
    }
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("No body");
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn minutes_ago(minutes: i64) -> DateTime {
    DateTime::try_from(DateTime::now().timestamp() - minutes * MINUTE).expect("Invalid time")
}

fn days_ago(days: i64) -> DateTime {
    minutes_ago(days * 24 * 60)
}

fn email_of(server: &TestServer, user: &TestUser) -> String {
    schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::user::email)
        .first(&mut server.db_conn())
        .expect("No user")
}

fn email_verified_of(server: &TestServer, user: &TestUser) -> Option<i64> {
    schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::user::email_verified)
        .first(&mut server.db_conn())
        .expect("No user")
}

fn confirmed(server: &TestServer, user: &TestUser) -> Option<i64> {
    schema::email_change::table
        .inner_join(schema::user::table)
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::email_change::confirmed)
        .first(&mut server.db_conn())
        .expect("No email change")
}

fn revoked(server: &TestServer, token: TokenUuid) -> Option<i64> {
    schema::token::table
        .filter(schema::token::uuid.eq(token))
        .select(schema::token::revoked)
        .first(&mut server.db_conn())
        .expect("No token")
}

/// The ID of the session row the token names.
fn session_row(server: &TestServer, session: &SessionToken) -> i32 {
    schema::session::table
        .filter(schema::session::token_hash.eq(SessionTokenHash::from(session)))
        .select(schema::session::id)
        .first(&mut server.db_conn())
        .expect("No session")
}

fn session_exists(server: &TestServer, session: &SessionToken) -> bool {
    schema::session::table
        .filter(schema::session::token_hash.eq(SessionTokenHash::from(session)))
        .select(schema::session::id)
        .first::<i32>(&mut server.db_conn())
        .optional()
        .expect("Failed to read sessions")
        .is_some()
}

async fn view_status(server: &TestServer, key: &UserKey, user: &TestUser) -> StatusCode {
    server
        .client
        .get(server.api_url(&format!("/v0/users/{}", user.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(key.as_ref()),
        )
        .send()
        .await
        .expect("Request failed")
        .status()
}
