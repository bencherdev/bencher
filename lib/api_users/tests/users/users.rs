#![expect(
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for user CRUD endpoints.

use bencher_api_tests::{TestServer, TestUser, helpers::seed_token, session_cookie};
use bencher_json::{
    DateTime, JsonUser, JsonUserKeyCreated, SessionToken, UserKey, UserUuid, user::JsonUsers,
};
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;
use serde_json::json;

// GET /v0/users - admin can list all users
#[tokio::test]
async fn users_list_as_admin() {
    let server = TestServer::new().await;
    // First user is admin
    let admin = server.signup("Admin User", "usersadmin@example.com").await;

    let resp = server
        .client
        .get(server.api_url("/v0/users"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .send()
        .await
        .expect("Request failed");

    // First user is admin and can list all users
    assert_eq!(resp.status(), StatusCode::OK);
}

// GET /v0/users - non-admin cannot list users
#[tokio::test]
async fn users_list_forbidden_for_non_admin() {
    let server = TestServer::new().await;
    // First user is admin
    let _admin = server.signup("Admin User", "adminlist@example.com").await;
    // Second user is NOT admin
    let user = server
        .signup("Regular User", "regularlist@example.com")
        .await;

    let resp = server
        .client
        .get(server.api_url("/v0/users"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

// GET /v0/users?search= - a full email finds its user
#[tokio::test]
async fn users_search_by_full_email() {
    let (server, admin, ada, _grace) = setup_email_search().await;

    let found = search_users(&server, &admin, "countess@uni.example").await;

    assert_eq!(found, vec![ada.uuid]);
}

// GET /v0/users?search= - part of an email finds every user whose email holds it
#[tokio::test]
async fn users_search_by_email_domain() {
    let (server, admin, ada, grace) = setup_email_search().await;

    let found = search_users(&server, &admin, "uni.example").await;

    assert_eq!(found, vec![ada.uuid, grace.uuid]);
}

// GET /v0/users?search= - an email search ignores case
#[tokio::test]
async fn users_search_by_email_ignores_case() {
    let (server, admin, ada, _grace) = setup_email_search().await;

    let found = search_users(&server, &admin, "CountESS@UNI.example").await;

    assert_eq!(found, vec![ada.uuid]);
}

// GET /v0/users?search= - an email no user has finds no one
#[tokio::test]
async fn users_search_by_email_no_match() {
    let (server, admin, _ada, _grace) = setup_email_search().await;

    let found = search_users(&server, &admin, "nobody@nowhere.org").await;

    assert_eq!(found, Vec::new());
}

// GET /v0/users/{user} - view own profile
#[tokio::test]
async fn users_get_self() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "usersget@example.com").await;

    let user_slug: &str = user.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/users/{}", user_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let fetched: JsonUser = resp.json().await.expect("Failed to parse response");
    assert_eq!(fetched.uuid, user.uuid);
}

// GET /v0/users/{user} - view by UUID
#[tokio::test]
async fn users_get_by_uuid() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "usersbyuuid@example.com").await;

    let resp = server
        .client
        .get(server.api_url(&format!("/v0/users/{}", user.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let fetched: JsonUser = resp.json().await.expect("Failed to parse response");
    assert_eq!(fetched.uuid, user.uuid);
}

// GET /v0/users/{user} - cannot view other user (unless admin)
#[tokio::test]
async fn users_get_other_forbidden() {
    let server = TestServer::new().await;
    // The first user to sign up is the server admin.
    let admin = server.signup("User One", "user1@example.com").await;
    let user = server.signup("User Two", "user2@example.com").await;

    for (viewer, viewed, status) in [
        (&user, &admin, StatusCode::FORBIDDEN),
        (&admin, &user, StatusCode::OK),
    ] {
        let viewed_slug: &str = viewed.slug.as_ref();
        let resp = server
            .client
            .get(server.api_url(&format!("/v0/users/{}", viewed_slug)))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&viewer.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), status, "{}", viewer.email);
    }
}

// PATCH /v0/users/{user} - update own profile
#[tokio::test]
async fn users_update_self() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "usersupdate@example.com").await;

    let body = serde_json::json!({
        "name": "Updated Name"
    });

    let user_slug: &str = user.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/users/{}", user_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let updated: JsonUser = resp.json().await.expect("Failed to parse response");
    assert_eq!(updated.name.as_ref(), "Updated Name");
}

// PATCH /v0/users/{user} - update slug
#[tokio::test]
async fn users_update_slug() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "usersslug@example.com").await;

    let body = serde_json::json!({
        "slug": "new-user-slug"
    });

    let user_slug: &str = user.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/users/{}", user_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let updated: JsonUser = resp.json().await.expect("Failed to parse response");
    let new_slug: &str = updated.slug.as_ref();
    assert_eq!(new_slug, "new-user-slug");
}

// Fails if a user who is no server admin can send the admin or the locked field for themselves in a
// fresh session, or if the answer names the wrong field.
#[tokio::test]
async fn users_update_admin_and_locked_server_admin_only() {
    let (server, admin, user) = setup_admin_and_user().await;

    for field in ["admin", "locked"] {
        let resp = server
            .client
            .patch(server.api_url(&format!("/v0/users/{}", user.slug)))
            .headers(server.fresh_session(&user))
            .json(&json!({ "name": "Renamed", field: true }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{field}");
        let error: serde_json::Value = resp.json().await.expect("Failed to parse the error");
        assert_eq!(error["error_code"], "not_a_server_admin", "{error}");
        let message = error["message"].as_str().expect("No message");
        assert!(message.contains(&format!("`{field}`")), "{message}");

        let viewed = view_user(&server, &admin, &user).await;
        assert_eq!(viewed.name, user.name, "{field}");
        assert!(!viewed.admin, "{field}");
        assert!(!viewed.locked, "{field}");
    }
}

// PATCH /v0/users/{user} - updating name does NOT revoke tokens
#[tokio::test]
async fn users_update_name_no_revoke() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "namenorevoke@example.com").await;
    let user_slug: &str = user.slug.as_ref();

    // Seed an API token (token creation via the API is deprecated)
    let api_token = seed_token(&server, &user, "Keep Me");

    // Update only the name
    let patch_resp = server
        .client
        .patch(server.api_url(&format!("/v0/users/{}", user_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "name": "New Name" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(patch_resp.status(), StatusCode::OK);

    // The API token should still work
    let post_resp = server
        .client
        .get(server.api_url(&format!("/v0/users/{}", user_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&api_token.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(
        post_resp.status(),
        StatusCode::OK,
        "API token must still authenticate after name-only update"
    );
}

// Fails if user PATCH lets a deprecated user API token change the email.
#[tokio::test]
async fn users_update_email_api_token_forbidden() {
    let (server, admin, user) = setup_admin_and_user().await;
    let api_token = seed_token(&server, &user, "Leaked Token");

    let body = serde_json::json!({ "email": "attacker@example.com" });
    let status = patch_user(&server, api_token.token.as_ref(), &user, &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    assert_eq!(view_user(&server, &admin, &user).await.email, user.email);
}

// Fails if the email gate lets a user API key change the email, or refuses a user API key's other fields.
#[tokio::test]
async fn users_update_email_user_key_forbidden() {
    let (server, admin, user) = setup_admin_and_user().await;
    let key = mint_key(&server, &user).await;

    let body = serde_json::json!({ "name": "Renamed By Key", "email": user.email });
    let status = patch_user(&server, key.as_ref(), &user, &body).await;
    assert_eq!(status, StatusCode::OK);

    let body = serde_json::json!({ "email": "attacker@example.com" });
    let status = patch_user(&server, key.as_ref(), &user, &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    assert_eq!(view_user(&server, &admin, &user).await.email, user.email);
}

// Fails if the email gate refuses the whole PATCH, or any request that resends the current email.
#[tokio::test]
async fn users_update_name_api_token_allowed() {
    let (server, admin, user) = setup_admin_and_user().await;
    let api_token = seed_token(&server, &user, "Automation Token");

    let body = serde_json::json!({ "name": "Renamed User", "email": user.email });
    let status = patch_user(&server, api_token.token.as_ref(), &user, &body).await;
    assert_eq!(status, StatusCode::OK);

    let viewed = view_user(&server, &admin, &user).await;
    assert_eq!(viewed.name.as_ref(), "Renamed User");
}

// Fails if an admin's deprecated user API token can change another user's email or is refused resending it, or the admin's session is refused.
#[tokio::test]
async fn users_update_other_email_admin_api_token_forbidden() {
    let (server, admin, user) = setup_admin_and_user().await;
    let admin_token = seed_token(&server, &admin, "Admin Token");

    let body = serde_json::json!({ "name": "Renamed By Admin", "email": user.email });
    let status = patch_user(&server, admin_token.token.as_ref(), &user, &body).await;
    assert_eq!(status, StatusCode::OK);

    let body = serde_json::json!({ "email": "attacker@example.com" });
    let status = patch_user(&server, admin_token.token.as_ref(), &user, &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(view_user(&server, &admin, &user).await.email, user.email);

    let body = serde_json::json!({ "email": "moved@example.com" });
    let status = patch_user_in_session(&server, &admin, &user, &body).await;
    assert_eq!(status, StatusCode::OK);
}

// Fails if an admin's user API key or deprecated user API token can change another user's admin or locked field, or the admin's session cannot.
#[tokio::test]
async fn users_update_admin_and_locked_session_only() {
    let (server, admin, user) = setup_admin_and_user().await;
    let admin_key = mint_key(&server, &admin).await;
    let admin_token = seed_token(&server, &admin, "Admin Token");

    for credential in [admin_key.as_ref(), admin_token.token.as_ref()] {
        for body in [
            serde_json::json!({ "admin": true }),
            serde_json::json!({ "locked": true }),
        ] {
            let status = patch_user(&server, credential, &user, &body).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }
    let viewed = view_user(&server, &admin, &user).await;
    assert!(!viewed.admin);
    assert!(!viewed.locked);

    let body = serde_json::json!({ "admin": true, "locked": true });
    let status = patch_user_in_session(&server, &admin, &user, &body).await;
    assert_eq!(status, StatusCode::OK);
}

// Fails if resending another user's current admin or locked value without a session is refused, or compared with the requester's own value.
#[tokio::test]
async fn users_update_admin_and_locked_resend_allowed() {
    let (server, admin, user) = setup_admin_and_user().await;
    let admin_key = mint_key(&server, &admin).await;

    // Lock the user so both of its values differ from the requester's.
    let body = serde_json::json!({ "locked": true });
    let status = patch_user_in_session(&server, &admin, &user, &body).await;
    assert_eq!(status, StatusCode::OK);

    let body = serde_json::json!({ "admin": false, "locked": true });
    let status = patch_user(&server, admin_key.as_ref(), &user, &body).await;
    assert_eq!(status, StatusCode::OK);
}

// Fails if an update that resends the admin and locked values it read writes them over a change made
// since, which gives a demoted user their power back or unlocks a locked one.
#[tokio::test]
async fn users_update_resend_never_undoes_a_newer_change() {
    let (server, admin, user) = setup_admin_and_user().await;
    let target = schema::user::table.filter(schema::user::uuid.eq(user.uuid));
    diesel::update(target)
        .set(schema::user::admin.eq(true))
        .execute(&mut server.db_conn())
        .expect("Failed to make the user an admin");

    let body = serde_json::json!({ "name": "Renamed", "admin": true, "locked": false });
    let mut writer = server.hold_the_writer().await;
    let (status, ()) = tokio::join!(
        patch_user_in_session(&server, &admin, &user, &body),
        async {
            // The update has read the user, and waits to write.
            writer.until_queued(1).await;
            diesel::update(target)
                .set((schema::user::admin.eq(false), schema::user::locked.eq(true)))
                .execute(writer.conn())
                .expect("Failed to demote and lock the user");
            drop(writer);
        }
    );
    assert_eq!(status, StatusCode::OK);

    let user = view_user(&server, &admin, &user).await;
    assert_eq!(user.name.as_ref(), "Renamed");
    assert!(!user.admin, "a demoted user is an admin again");
    assert!(user.locked, "a locked user is unlocked");
}

// Fails if locking a user leaves any of their sessions to work again once they are unlocked,
// or ends another user's session.
#[tokio::test]
async fn users_lock_ends_their_sessions() {
    let (server, admin, user) = setup_admin_and_user().await;
    let sessions = [server.session(&user), server.session(&user)];
    let admin_session = server.session(&admin);

    for locked in [true, false] {
        let body = serde_json::json!({ "locked": locked });
        let status = patch_user_in_session(&server, &admin, &user, &body).await;
        assert_eq!(status, StatusCode::OK);
    }

    for session in &sessions {
        assert_eq!(
            view_with_session(&server, session, &user).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        view_with_session(&server, &admin_session, &admin).await,
        StatusCode::OK
    );
}

// A user reads and changes their own time zone and digest, with a user API key and no fresh
// sign-in; another user cannot change them, and a server admin can.
// Kills settings that never reach the user or the database, and a change by anyone else.
#[tokio::test]
async fn digest_settings_are_the_users_own() {
    let (server, admin, user) = setup_admin_and_user().await;
    let other = server.signup("Other User", "digestother@example.com").await;

    let json = user_json(&server, &user.token, &user).await;
    let created: DateTime =
        serde_json::from_value(json["created"].clone()).expect("Invalid created");
    assert_settings(&json, "UTC", "daily", utc_hour(created));

    let body = json!({"time_zone": "America/New_York", "digest": "never", "digest_hour": 7});
    let (status, json) = patch_user_json(&server, &user.token, &user, &body).await;
    assert_eq!(status, StatusCode::OK);
    assert_settings(&json, "America/New_York", "never", 7);
    let json = user_json(&server, &user.token, &user).await;
    assert_settings(&json, "America/New_York", "never", 7);

    let body = json!({"time_zone": "UTC", "digest": "daily", "digest_hour": 0});
    let (status, _json) = patch_user_json(&server, &other.token, &user, &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let json = user_json(&server, &user.token, &user).await;
    assert_settings(&json, "America/New_York", "never", 7);

    let body = json!({"time_zone": "Asia/Kolkata", "digest": "daily", "digest_hour": 23});
    let (status, json) = patch_user_json(&server, &admin.token, &user, &body).await;
    assert_eq!(status, StatusCode::OK);
    assert_settings(&json, "Asia/Kolkata", "daily", 23);
    let json = user_json(&server, &user.token, &user).await;
    assert_settings(&json, "Asia/Kolkata", "daily", 23);
}

// A time zone the server does not know, an hour outside the day, and a digest that is not a
// choice are each refused, and change nothing.
// Kills a setting stored without its check.
#[tokio::test]
async fn digest_settings_refuse_an_unknown_zone_or_hour() {
    let (server, _admin, user) = setup_admin_and_user().await;
    let json = user_json(&server, &user.token, &user).await;
    let created: DateTime =
        serde_json::from_value(json["created"].clone()).expect("Invalid created");

    for body in [
        json!({"time_zone": "Mars/Olympus_Mons"}),
        json!({"time_zone": "Etc/Unknown"}),
        json!({"time_zone": ""}),
        json!({"digest_hour": 24}),
        json!({"digest_hour": -1}),
        json!({"digest": "weekly"}),
        json!({"time_zone": "Asia/Kolkata", "digest_hour": 24}),
    ] {
        let (status, _json) = patch_user_json(&server, &user.token, &user, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let json = user_json(&server, &user.token, &user).await;
    assert_settings(&json, "UTC", "daily", utc_hour(created));
}

// A new user gets usage alerts. They turn them off and on again themselves, with a user API key and
// no fresh sign-in; another user cannot, and a server admin can. The digest stays as it was.
// Kills a setting that never reaches the user or the database, a change by anyone else, and one
// that writes the digest.
#[tokio::test]
async fn usage_alert_setting_is_the_users_own() {
    let (server, admin, user) = setup_admin_and_user().await;
    let other = server.signup("Other User", "usageother@example.com").await;
    let set = |bearer, usage_alert: &str| {
        let body = json!({ "usage_alert": usage_alert });
        let (server, user) = (&server, &user);
        async move { patch_user_json(server, bearer, user, &body).await }
    };
    let json = user_json(&server, &user.token, &user).await;
    assert_eq!(json["usage_alert"], "immediate", "{json}");

    let (status, json) = set(&user.token, "never").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["usage_alert"], "never", "{json}");
    let json = user_json(&server, &user.token, &user).await;
    assert_eq!(json["usage_alert"], "never", "{json}");
    assert_eq!(json["digest"], "daily", "{json}");

    let (status, json) = set(&other.token, "immediate").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    let json = user_json(&server, &user.token, &user).await;
    assert_eq!(json["usage_alert"], "never", "{json}");

    let (status, json) = set(&user.token, "immediate").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let json = user_json(&server, &user.token, &user).await;
    assert_eq!(json["usage_alert"], "immediate", "{json}");

    let (status, json) = set(&admin.token, "never").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let json = user_json(&server, &user.token, &user).await;
    assert_eq!(json["usage_alert"], "never", "{json}");
}

// A usage alert setting that is not a choice is refused, the digest's own choice included, and
// changes nothing, not even the field beside it.
#[tokio::test]
async fn usage_alert_setting_refuses_an_unknown_choice() {
    let (server, _admin, user) = setup_admin_and_user().await;

    for body in [
        json!({"usage_alert": "daily"}),
        json!({"usage_alert": ""}),
        json!({"usage_alert": 1}),
        json!({"usage_alert": false}),
        json!({"digest": "never", "usage_alert": "off"}),
    ] {
        let (status, _json) = patch_user_json(&server, &user.token, &user, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let json = user_json(&server, &user.token, &user).await;
    assert_eq!(json["usage_alert"], "immediate", "{json}");
    assert_eq!(json["digest"], "daily", "{json}");
}

// A name the server knows in another case is stored as the time zone database spells it.
#[tokio::test]
async fn time_zone_is_stored_as_the_database_spells_it() {
    let (server, _admin, user) = setup_admin_and_user().await;

    let body = json!({"time_zone": "america/new_york"});
    let (status, json) = patch_user_json(&server, &user.token, &user, &body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["time_zone"], "America/New_York");
}

// A digest that stays on or turns off keeps the end of the last window it sent: a change to the
// time zone or the hour, `daily` to `never`, a digest or a lock sent again as it is, and a lock, by
// the user or by a server admin.
// Kills a settings change that skips alerts or lists them again, and a return to the digest read
// from the request alone.
#[tokio::test]
async fn digest_settings_leave_the_digest_mark() {
    let (server, admin, user) = setup_admin_and_user().await;
    mark_digest(&server, &user);

    for (bearer, body) in [
        (
            &user.token,
            json!({"time_zone": "America/New_York", "digest_hour": 7}),
        ),
        (&user.token, json!({"digest": "daily"})),
        (
            &admin.token,
            json!({"time_zone": "Asia/Kolkata", "digest_hour": 23}),
        ),
        (&user.token, json!({"digest": "never"})),
        (&admin.token, json!({"digest": "never", "digest_hour": 5})),
    ] {
        let (status, _json) = patch_user_json(&server, bearer, &user, &body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    for locked in [false, true, true] {
        let body = json!({ "locked": locked });
        let status = patch_user_in_session(&server, &admin, &user, &body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(digest_through(&server, &user), 1);
}

// Turning the digest back on, by the user or by a server admin, and unlocking a user start the
// next window at the time of the change, so the first digest after a return lists only what is
// new since.
// Kills a return that lists every alert since the user left.
#[tokio::test]
async fn a_return_to_the_digest_moves_the_mark() {
    const NOW: i64 = 1_789_344_000;
    let server = TestServer::new_at(DateTime::try_from(NOW).expect("Invalid timestamp")).await;
    let admin = server.signup("Admin User", "returnadmin@example.com").await;
    let user = server.signup("Test User", "return@example.com").await;

    for bearer in [&user.token, &admin.token] {
        let body = json!({"digest": "never"});
        let (status, _json) = patch_user_json(&server, &user.token, &user, &body).await;
        assert_eq!(status, StatusCode::OK);
        mark_digest(&server, &user);
        let body = json!({"digest": "daily", "digest_hour": 9});
        let (status, _json) = patch_user_json(&server, bearer, &user, &body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(digest_through(&server, &user), NOW);
    }

    let body = json!({ "locked": true });
    let status = patch_user_in_session(&server, &admin, &user, &body).await;
    assert_eq!(status, StatusCode::OK);
    mark_digest(&server, &user);
    let body = json!({ "locked": false });
    let status = patch_user_in_session(&server, &admin, &user, &body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(digest_through(&server, &user), NOW);
}

/// The hour of the day it is in UTC at `date_time`.
fn utc_hour(date_time: DateTime) -> i64 {
    date_time
        .into_inner()
        .format("%H")
        .to_string()
        .parse()
        .expect("Invalid hour")
}

fn assert_settings(json: &serde_json::Value, time_zone: &str, digest: &str, digest_hour: i64) {
    assert_eq!(json["time_zone"], time_zone, "{json}");
    assert_eq!(json["digest"], digest, "{json}");
    assert_eq!(json["digest_hour"], digest_hour, "{json}");
}

async fn user_json(server: &TestServer, bearer: &str, user: &TestUser) -> serde_json::Value {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/users/{}", user.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(bearer),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.expect("Failed to parse response")
}

async fn patch_user_json(
    server: &TestServer,
    bearer: &str,
    user: &TestUser,
    body: &serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/users/{}", user.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(bearer),
        )
        .json(body)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    (status, resp.json().await.unwrap_or_default())
}

fn digest_through(server: &TestServer, user: &TestUser) -> i64 {
    #[derive(diesel::QueryableByName)]
    struct Mark {
        #[diesel(sql_type = diesel::sql_types::BigInt)]
        digest_through: i64,
    }
    diesel::sql_query("SELECT digest_through FROM user WHERE uuid = ?")
        .bind::<diesel::sql_types::Text, _>(user.uuid.to_string())
        .get_result::<Mark>(&mut server.db_conn())
        .expect("Failed to read the digest mark")
        .digest_through
}

/// Set the end of `user`'s last digest window earlier than any time the server would write, so
/// any write shows.
fn mark_digest(server: &TestServer, user: &TestUser) {
    diesel::sql_query("UPDATE user SET digest_through = 1 WHERE uuid = ?")
        .bind::<diesel::sql_types::Text, _>(user.uuid.to_string())
        .execute(&mut server.db_conn())
        .expect("Failed to mark the digest");
}

/// An admin and two users who share an email domain, none of whose names, slugs, or UUIDs hold
/// any part of an email.
async fn setup_email_search() -> (TestServer, TestUser, TestUser, TestUser) {
    let server = TestServer::new().await;
    let admin = server.signup("Admin User", "root@example.com").await;
    let ada = server.signup("Ada Lovelace", "countess@uni.example").await;
    let grace = server.signup("Grace Hopper", "admiral@uni.example").await;
    (server, admin, ada, grace)
}

/// The UUIDs of the users `search` finds, in the order listed, checked against the total count.
async fn search_users(server: &TestServer, admin: &TestUser, search: &str) -> Vec<UserUuid> {
    let resp = server
        .client
        .get(server.api_url("/v0/users"))
        .query(&[("search", search)])
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let total_count = resp
        .headers()
        .get("x-total-count")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let users: JsonUsers = resp.json().await.expect("Failed to parse users");
    assert_eq!(total_count, Some(users.0.len().to_string()));
    users.0.into_iter().map(|user| user.uuid).collect()
}

/// The first user to sign up is the server admin; the second is not.
async fn setup_admin_and_user() -> (TestServer, TestUser, TestUser) {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin User", "sessiongateadmin@example.com")
        .await;
    let user = server.signup("Test User", "sessiongate@example.com").await;
    (server, admin, user)
}

async fn mint_key(server: &TestServer, owner: &TestUser) -> UserKey {
    let owner_slug: &str = owner.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/users/{}/keys", owner_slug)))
        .headers(server.fresh_session(owner))
        .json(&serde_json::json!({ "name": "test-key" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: JsonUserKeyCreated = resp.json().await.expect("Failed to parse user key");
    created.key
}

async fn patch_user(
    server: &TestServer,
    bearer: &str,
    user: &TestUser,
    body: &serde_json::Value,
) -> StatusCode {
    let user_slug: &str = user.slug.as_ref();
    server
        .client
        .patch(server.api_url(&format!("/v0/users/{}", user_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(bearer),
        )
        .json(body)
        .send()
        .await
        .expect("Request failed")
        .status()
}

/// Patch the user in a session `actor` signed in to now.
async fn patch_user_in_session(
    server: &TestServer,
    actor: &TestUser,
    user: &TestUser,
    body: &serde_json::Value,
) -> StatusCode {
    server
        .client
        .patch(server.api_url(&format!("/v0/users/{}", user.slug)))
        .headers(server.fresh_session(actor))
        .json(body)
        .send()
        .await
        .expect("Request failed")
        .status()
}

async fn view_user(server: &TestServer, admin: &TestUser, user: &TestUser) -> JsonUser {
    let user_slug: &str = user.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/users/{}", user_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.expect("Failed to parse response")
}

async fn view_with_session(
    server: &TestServer,
    session: &SessionToken,
    user: &TestUser,
) -> StatusCode {
    let user_slug: &str = user.slug.as_ref();
    server
        .client
        .get(server.api_url(&format!("/v0/users/{}", user_slug)))
        .header(http::header::COOKIE, session_cookie(session))
        .send()
        .await
        .expect("Request failed")
        .status()
}
