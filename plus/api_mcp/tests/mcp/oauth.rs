#![cfg(feature = "plus")]
#![expect(
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for OAuth access tokens at the MCP endpoint (POST /mcp).

use std::sync::Arc;

use bencher_api_tests::{
    TestOrg, TestProject, TestServer, TestServerOptions, TestUser,
    helpers::{TestOAuthGrant, oauth_resource, oauth_server, refused_address, seed_oauth_grant},
    session_cookie,
};
use bencher_json::{
    Clock, DateTime, JsonUserKeyCreated, OAuthAccessToken, OAuthResource, UserKeyUuid,
    project::Visibility,
    system::config::{JsonOAuthServer, JsonRateLimiting},
};
use bencher_schema::{
    context::{OAuthServer, RateLimiting},
    error::BEARER_AUTH_FORMAT,
    model::{
        organization::OrganizationId,
        user::{
            UserId,
            oauth::{OAuthGrantId, OAuthTokenKind},
        },
    },
    schema,
};
use diesel::{
    Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    connection::{InstrumentationEvent, SimpleConnection as _},
};
use http::StatusCode;
use reqwest::{
    Url,
    header::{
        ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_EXPOSE_HEADERS, COOKIE, HOST, HeaderMap,
        HeaderName, USER_AGENT, WWW_AUTHENTICATE,
    },
};
use serde_json::{Value, json};

use crate::{
    console::{Answer, Console, Route},
    mcp::mcp_result,
};

/// The time every test server here is frozen at.
const NOW: i64 = 1_800_000_000;
/// Where every challenge from a test server here points: the metadata of its only resource.
const RESOURCE_METADATA: &str = "https://api.example.com/.well-known/oauth-protected-resource/mcp";
const REMOTE_IP: &str = "203.0.113.7";

// An access token acts as its user, and a write scope also reads
#[tokio::test]
async fn oauth_access_token_lists_projects() {
    let server = server_with(Some(oauth_server())).await;
    let user = server.signup("OAuth User", "oauth-user@example.com").await;
    let org = server.create_org(&user, "OAuth Org").await;
    let project = server.create_project(&user, &org, "OAuth Project").await;

    for scopes in ["projects:read", "projects:write"] {
        let grant = grant(&server, &user, scopes);
        let content = tool_content(
            call_tool(
                &server,
                grant.access_token.as_ref(),
                "list_projects",
                &json!({"organization": org.slug}),
            )
            .await,
        )
        .await;
        let slug: &str = project.slug.as_ref();
        assert!(
            content["data"]
                .as_array()
                .expect("Missing data array")
                .iter()
                .any(|p| p["slug"] == slug),
            "Missing project with {scopes}: {content}"
        );
    }
}

// A read-only token is refused a write tool with a challenge for every scope, before the tool runs
#[tokio::test]
async fn oauth_read_scope_cannot_write() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Reader", "oauth-reader@example.com")
        .await;
    let org = server.create_org(&user, "OAuth Reader Org").await;
    let project = server
        .create_project(&user, &org, "OAuth Reader Project")
        .await;
    let slug: &str = project.slug.as_ref();
    let create_testbed = json!({"project": slug, "name": "OAuth Testbed"});

    let read = grant(&server, &user, "projects:read");
    let resp = call_tool(
        &server,
        read.access_token.as_ref(),
        "create_testbed",
        &create_testbed,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        header(resp.headers(), &WWW_AUTHENTICATE),
        format!(
            r#"Bearer error="insufficient_scope", scope="projects:read projects:write", resource_metadata="{RESOURCE_METADATA}""#
        )
    );
    assert_challenge_exposed(resp.headers());
    let body: Value = resp.json().await.expect("Invalid error body");
    assert_eq!(body["error"], "insufficient_scope");

    let testbeds = tool_content(
        call_tool(
            &server,
            read.access_token.as_ref(),
            "list_testbeds",
            &json!({"project": slug}),
        )
        .await,
    )
    .await;
    assert!(
        !testbeds["data"]
            .as_array()
            .expect("Missing data array")
            .iter()
            .any(|testbed| testbed["name"] == "OAuth Testbed"),
        "The refused tool ran: {testbeds}"
    );

    let write = grant(&server, &user, "projects:write");
    let testbed = tool_content(
        call_tool(
            &server,
            write.access_token.as_ref(),
            "create_testbed",
            &create_testbed,
        )
        .await,
    )
    .await;
    assert_eq!(testbed["name"], "OAuth Testbed");
}

// An admin's OAuth token carries none of the admin's server authority
#[tokio::test]
async fn oauth_token_strips_server_admin() {
    let server = server_with(Some(oauth_server())).await;
    // The first user to sign up is the server admin
    let admin = server
        .signup("OAuth Admin", "oauth-admin@example.com")
        .await;
    let other = server
        .signup("OAuth Other", "oauth-other@example.com")
        .await;
    let org = server.create_org(&other, "OAuth Other Org").await;
    let project = server
        .create_project(&other, &org, "OAuth Private Project")
        .await;
    make_private(&server, &project);
    let view_project = json!({"project": project.slug});

    let content =
        tool_content(call_tool(&server, &admin.token, "view_project", &view_project).await).await;
    assert_eq!(content["uuid"], json!(project.uuid));

    let grant = grant(&server, &admin, "projects:write");
    let error = tool_error(
        call_tool(
            &server,
            grant.access_token.as_ref(),
            "view_project",
            &view_project,
        )
        .await,
    )
    .await;
    assert!(error.starts_with("404"), "Expected 404 error: {error}");
}

// A token that matches nothing is challenged, not served as anonymous,
// and with OAuth on so is any other refused credential
#[tokio::test]
async fn oauth_unknown_token() {
    let server = server_with(Some(oauth_server())).await;

    assert_refused(&server, OAuthAccessToken::generate().as_ref()).await;
    assert_refused(&server, "bencher_oauth_short").await;
    assert_refused(&server, "bencher_run_invalid").await;
}

// A refresh token shares the token table but is never a bearer credential
#[tokio::test]
async fn oauth_refresh_token_is_not_a_bearer() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Refresh", "oauth-refresh@example.com")
        .await;
    let grant = grant(&server, &user, "projects:read");

    assert_accepted(&server, &user, grant.access_token.as_ref()).await;
    assert_refused(&server, grant.refresh_token.as_ref()).await;
}

// An access token is refused from the moment it expires
#[tokio::test]
async fn oauth_expired_access_token() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Expired", "oauth-expired@example.com")
        .await;
    let grant = grant(&server, &user, "projects:read");
    assert_accepted(&server, &user, grant.access_token.as_ref()).await;

    let mut conn = server.db_conn();
    let grant_id = grant_id(&mut conn, &grant);
    diesel::update(
        schema::oauth_token::table
            .filter(schema::oauth_token::grant_id.eq(grant_id))
            .filter(schema::oauth_token::kind.eq(OAuthTokenKind::Access)),
    )
    .set(schema::oauth_token::expiration.eq(now()))
    .execute(&mut conn)
    .expect("Failed to expire the access token");

    assert_refused(&server, grant.access_token.as_ref()).await;
}

// A refused token is challenged with the metadata of the MCP server the client reached, by its
// `Host`, where the client finds how to get a new access token.
#[tokio::test]
async fn oauth_challenge_points_at_resource_metadata() {
    let json: JsonOAuthServer = serde_json::from_value(json!({
        "issuer": "https://api.example.com",
        "resources": ["https://api.example.com/mcp", "https://mcp.example.com/mcp"],
    }))
    .expect("Invalid OAuth config");
    let server = server_with(Some(
        OAuthServer::try_from(json).expect("Invalid OAuth server"),
    ))
    .await;
    let user = server
        .signup("OAuth Challenged", "oauth-challenged@example.com")
        .await;
    let grant = grant(&server, &user, "projects:read");
    let mut conn = server.db_conn();
    diesel::update(
        schema::oauth_token::table
            .filter(schema::oauth_token::grant_id.eq(grant_id(&mut conn, &grant))),
    )
    .set(schema::oauth_token::expiration.eq(now()))
    .execute(&mut conn)
    .expect("Failed to expire the tokens");

    for (host, resource) in [
        ("mcp.example.com", "https://mcp.example.com/mcp"),
        ("api.example.com", "https://api.example.com/mcp"),
        ("unknown.example", "https://api.example.com/mcp"),
    ] {
        let resp = server
            .client
            .post(server.api_url("/mcp"))
            .header(HOST, host)
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(grant.access_token.as_ref()),
            )
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": "list_projects", "arguments": {}}
            }))
            .send()
            .await
            .expect("MCP request failed");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_challenge_exposed(resp.headers());
        let challenge = header(resp.headers(), &WWW_AUTHENTICATE);
        let origin = resource.trim_end_matches("/mcp");
        let resource_metadata = format!("{origin}/.well-known/oauth-protected-resource/mcp");
        assert_eq!(
            challenge,
            format!(
                r#"Bearer error="invalid_token", error_description="The access token is invalid", resource_metadata="{resource_metadata}""#
            ),
            "{host}"
        );

        let url = Url::parse(&resource_metadata).expect("Invalid resource metadata URL");
        let metadata: Value = server
            .client
            .get(server.api_url(url.path()))
            .header(HOST, url.host_str().expect("Missing host"))
            .send()
            .await
            .expect("Failed to read the resource metadata")
            .json()
            .await
            .expect("Invalid resource metadata");
        assert_eq!(metadata["resource"], resource, "{host}");
        assert_eq!(
            metadata["authorization_servers"],
            json!(["https://api.example.com"])
        );
    }
}

// A revoked grant takes its access tokens with it
#[tokio::test]
async fn oauth_revoked_grant() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Revoked", "oauth-revoked@example.com")
        .await;
    let grant = grant(&server, &user, "projects:read");
    assert_accepted(&server, &user, grant.access_token.as_ref()).await;

    let mut conn = server.db_conn();
    diesel::update(schema::oauth_grant::table.filter(schema::oauth_grant::uuid.eq(grant.uuid)))
        .set(schema::oauth_grant::revoked.eq(now()))
        .execute(&mut conn)
        .expect("Failed to revoke the grant");

    assert_refused(&server, grant.access_token.as_ref()).await;
}

// An expired grant takes its access tokens with it
#[tokio::test]
async fn oauth_expired_grant() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Lapsed", "oauth-lapsed@example.com")
        .await;
    let grant = grant(&server, &user, "projects:read");
    assert_accepted(&server, &user, grant.access_token.as_ref()).await;

    let mut conn = server.db_conn();
    diesel::update(schema::oauth_grant::table.filter(schema::oauth_grant::uuid.eq(grant.uuid)))
        .set(schema::oauth_grant::expiration.eq(now()))
        .execute(&mut conn)
        .expect("Failed to expire the grant");

    assert_refused(&server, grant.access_token.as_ref()).await;
}

// A token is honored only for a resource the server still serves
#[tokio::test]
async fn oauth_resource_outside_allowlist() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Elsewhere", "oauth-elsewhere@example.com")
        .await;
    let elsewhere: OAuthResource = "https://mcp.example.net/mcp"
        .parse()
        .expect("Invalid resource");
    let grant = seed_oauth_grant(
        &server,
        &user,
        &"projects:read".parse().expect("Invalid scopes"),
        &elsewhere,
        None,
        now(),
    );

    assert_refused(&server, grant.access_token.as_ref()).await;
}

// A locked user's tokens are refused
#[tokio::test]
async fn oauth_locked_user() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Locked", "oauth-locked@example.com")
        .await;
    let grant = grant(&server, &user, "projects:read");
    assert_accepted(&server, &user, grant.access_token.as_ref()).await;

    let mut conn = server.db_conn();
    diesel::update(schema::user::table.filter(schema::user::uuid.eq(user.uuid)))
        .set(schema::user::locked.eq(true))
        .execute(&mut conn)
        .expect("Failed to lock the user");

    assert_refused(&server, grant.access_token.as_ref()).await;
}

// A grant approved with a user key dies when the key is revoked
#[tokio::test]
async fn oauth_bound_key_revoked() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Keyed", "oauth-keyed@example.com")
        .await;
    let key = create_user_key(&server, &user).await;
    let grant = keyed_grant(&server, &user, key);
    assert_accepted(&server, &user, grant.access_token.as_ref()).await;

    let user_slug: &str = user.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/users/{user_slug}/keys/{key}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Failed to revoke the user key");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    assert_refused(&server, grant.access_token.as_ref()).await;
}

// A grant approved with a user key dies when the key expires
#[tokio::test]
async fn oauth_bound_key_expired() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Key Lapsed", "oauth-key-lapsed@example.com")
        .await;
    let key = create_user_key(&server, &user).await;
    let grant = keyed_grant(&server, &user, key);
    assert_accepted(&server, &user, grant.access_token.as_ref()).await;

    let mut conn = server.db_conn();
    diesel::update(schema::user_key::table.filter(schema::user_key::uuid.eq(key)))
        .set(schema::user_key::expiration.eq(now()))
        .execute(&mut conn)
        .expect("Failed to expire the user key");

    assert_refused(&server, grant.access_token.as_ref()).await;
}

// A grant can only be bound to a key of its own user
#[tokio::test]
async fn oauth_bound_key_of_another_user() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Borrower", "oauth-borrower@example.com")
        .await;
    let other = server
        .signup("OAuth Lender", "oauth-lender@example.com")
        .await;
    let key = create_user_key(&server, &other).await;
    let grant = keyed_grant(&server, &user, key);

    assert_refused(&server, grant.access_token.as_ref()).await;
}

// OAuth traffic is charged to its user, once per request whatever its method,
// and a signed-in tool call over its user's limit is refused rather than asked to sign in
#[tokio::test]
async fn oauth_token_charged_per_user() {
    let server = rate_limited_server(json!({"user": {"requests": {"minute": 2}}})).await;
    let user = server
        .signup("OAuth Charged", "oauth-charged@example.com")
        .await;
    let grant = grant(&server, &user, "projects:read");

    let mut statuses = Vec::new();
    for body in [
        tool_call("list_projects", &json!({})),
        tools_list(),
        tool_call("list_projects", &json!({})),
    ] {
        let resp = post(&server, Some(grant.access_token.as_ref()), &body).await;
        statuses.push(resp.status());
    }
    assert_eq!(
        statuses,
        [
            StatusCode::OK,
            StatusCode::OK,
            StatusCode::TOO_MANY_REQUESTS
        ]
    );
}

// The tool calls of a grant are charged to its user alone, never to the project they read,
// whose budget is its keys'
#[tokio::test]
async fn oauth_token_never_charged_per_project() {
    let server = rate_limited_server(json!({"project": {"requests": {"minute": 1}}})).await;
    let user = server
        .signup("OAuth Project", "oauth-project@example.com")
        .await;
    let org = server.create_org(&user, "OAuth Project Org").await;
    let project = server
        .create_project(&user, &org, "OAuth Project Project")
        .await;
    let key = server
        .create_project_key(&user, &project, "oauth-key")
        .await;
    let grant = grant(&server, &user, "projects:read");
    let view_project = tool_call("view_project", &json!({"project": project.slug}));

    let bearers: [&str; 3] = [
        grant.access_token.as_ref(),
        grant.access_token.as_ref(),
        key.key.as_ref(),
    ];
    for bearer in bearers {
        tool_content(post(&server, Some(bearer), &view_project).await).await;
    }
}

// Signed-in traffic never draws on the budget of the address it comes from,
// which the users of a hosted client all share, whatever its credential or method
#[tokio::test]
async fn oauth_signed_in_never_charged_per_ip() {
    let server = rate_limited_server(json!({"public": {"requests": {"minute": 1}}})).await;
    let user = server
        .signup("OAuth Shared", "oauth-shared@example.com")
        .await;
    let org = server.create_org(&user, "OAuth Shared Org").await;
    let project = server
        .create_project(&user, &org, "OAuth Shared Project")
        .await;
    let project_key = server
        .create_project_key(&user, &project, "oauth-key")
        .await;
    let user_key = create_user_key_secret(&server, &user).await;
    let grant = grant(&server, &user, "projects:read");
    let bearers: [&str; 4] = [
        grant.access_token.as_ref(),
        &user.token,
        &user_key,
        project_key.key.as_ref(),
    ];

    for bearer in bearers {
        for body in [tool_call("list_projects", &json!({})), tools_list()] {
            for _ in 0..2 {
                assert_eq!(
                    from_ip(&server, Some(bearer), &body).await.status(),
                    StatusCode::OK
                );
            }
        }
    }
    assert_eq!(
        from_ip(&server, None, &tools_list()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        from_ip(&server, None, &tools_list()).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

// A refused credential is answered with its challenge, never with the address's limit,
// and never draws on the address's budget
#[tokio::test]
async fn oauth_refused_credentials_not_charged_per_ip() {
    let server = rate_limited_server(json!({"public": {"requests": {"minute": 1}}})).await;
    let refused = [
        OAuthAccessToken::generate().to_string(),
        "bencher_run_invalid".to_owned(),
        "bencher_user_invalid".to_owned(),
        "not.a.jwt".to_owned(),
    ];
    let spray = async || {
        for bearer in &refused {
            for body in [tool_call("list_projects", &json!({})), tools_list()] {
                for _ in 0..2 {
                    let resp = from_ip(&server, Some(bearer), &body).await;
                    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{bearer}");
                }
            }
        }
    };

    spray().await;
    assert_eq!(
        from_ip(&server, None, &tools_list()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        from_ip(&server, None, &tools_list()).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    spray().await;
}

// With OAuth unset, even a live OAuth token is just an invalid credential on every method,
// as before OAuth existed, and nothing challenges a client to sign in
#[tokio::test]
async fn oauth_unset_token_is_an_invalid_credential() {
    let server = server_with(None).await;
    let user = server
        .signup("OAuth Dormant", "oauth-dormant@example.com")
        .await;
    let grant = grant(&server, &user, "projects:write");

    let resp = call_tool(
        &server,
        grant.access_token.as_ref(),
        "list_projects",
        &json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(
        resp.headers().get(WWW_AUTHENTICATE).is_none(),
        "Unexpected challenge: {resp:?}"
    );

    let resp = post(&server, Some(grant.access_token.as_ref()), &tools_list()).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(
        resp.headers().get(WWW_AUTHENTICATE).is_none(),
        "Unexpected challenge: {resp:?}"
    );
}

// An anonymous caller is asked to sign in with the scope the tool needs when the tool refuses it,
// and a standard client gets the challenge as an HTTP `401` in place of the tool result
#[tokio::test]
async fn oauth_anonymous_caller_signs_in() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Owner", "oauth-owner@example.com")
        .await;
    let org = server.create_org(&user, "OAuth Owner Org").await;
    let project = server
        .create_project(&user, &org, "OAuth Public Project")
        .await;
    let private = server
        .create_project(&user, &org, "OAuth Hidden Project")
        .await;
    make_private(&server, &private);
    let slug: &str = project.slug.as_ref();

    let resp = post(
        &server,
        None,
        &tool_call(
            "create_testbed",
            &json!({"project": slug, "name": "Anonymous"}),
        ),
    )
    .await;
    assert_sign_in(
        resp,
        "projects:read projects:write",
        "Sign in to Bencher to change projects",
    )
    .await;
    let testbeds = tool_content(
        call_tool(
            &server,
            &user.token,
            "list_testbeds",
            &json!({"project": slug}),
        )
        .await,
    )
    .await;
    assert!(
        !testbeds["data"]
            .as_array()
            .expect("Missing data array")
            .iter()
            .any(|testbed| testbed["name"] == "Anonymous"),
        "The challenged tool ran: {testbeds}"
    );

    let resp = post(
        &server,
        None,
        &tool_call("view_project", &json!({"project": private.slug})),
    )
    .await;
    assert_sign_in(
        resp,
        "projects:read",
        "Sign in to Bencher to read private projects",
    )
    .await;

    // Any other tool error is answered as before, never as a challenge
    let resp = post(
        &server,
        None,
        &tool_call("view_project", &json!({"project": 5})),
    )
    .await;
    assert!(
        resp.headers().get(WWW_AUTHENTICATE).is_none(),
        "Unexpected challenge: {resp:?}"
    );
    let message: Value = resp.json().await.expect("Invalid JSON-RPC response");
    let error = tool_error_result(&message);
    assert!(error.starts_with("400"), "Expected 400 error: {message}");
    assert!(message["result"].get("_meta").is_none(), "{message}");
}

// An anonymous `submit_run` is asked to sign in like every other tool that writes, in either style,
// and creates nothing, even for a run that names no claimed project
#[tokio::test]
async fn oauth_anonymous_submit_run_signs_in() {
    let server = server_with(Some(oauth_server())).await;
    let before = run_rows(&server);
    let submit_run = tool_call("submit_run", &unclaimed_run());

    let resp = post(&server, None, &submit_run).await;
    assert_sign_in(
        resp,
        "projects:read projects:write",
        "Sign in to Bencher to change projects",
    )
    .await;
    let resp = post_as_chatgpt(&server, None, submit_run).await;
    assert_chatgpt_challenge(
        resp,
        &format!(
            r#"Bearer resource_metadata="{RESOURCE_METADATA}", error="insufficient_scope", error_description="Sign in to Bencher to change projects", scope="projects:read projects:write""#
        ),
    )
    .await;

    assert_eq!(run_rows(&server), before);
}

// Without OAuth, an anonymous `submit_run` is refused with a `401` and no challenge,
// and creates nothing
#[tokio::test]
async fn anonymous_submit_run_refused_without_oauth() {
    let server = server_with(None).await;
    let before = run_rows(&server);

    let resp = post(&server, None, &tool_call("submit_run", &unclaimed_run())).await;
    assert!(
        resp.headers().get(WWW_AUTHENTICATE).is_none(),
        "Unexpected challenge: {resp:?}"
    );
    let error = tool_error(resp).await;
    assert!(error.starts_with("401"), "Expected 401 error: {error}");

    assert_eq!(run_rows(&server), before);
}

// A signed-in `submit_run` still runs: an OAuth token that may write, a project key, and a user key
#[tokio::test]
async fn oauth_signed_in_submit_run() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Runner", "oauth-runner@example.com")
        .await;
    let org = server.create_org(&user, "OAuth Runner Org").await;
    let project = server
        .create_v0_project(&user, &org, "OAuth Runner Project")
        .await;
    let key = server
        .create_project_key(&user, &project, "oauth-runner-key")
        .await;
    let grant = grant(&server, &user, "projects:write");
    let slug: &str = project.slug.as_ref();
    let mut run = unclaimed_run();
    run["project"] = json!(slug);

    for bearer in [
        grant.access_token.as_ref(),
        key.key.as_ref(),
        user.token.as_str(),
    ] {
        let report = tool_content(call_tool(&server, bearer, "submit_run", &run).await).await;
        assert_eq!(report["project"]["slug"], slug, "{report}");
    }
    let reports = tool_content(
        call_tool(
            &server,
            &user.token,
            "list_reports",
            &json!({"project": slug}),
        )
        .await,
    )
    .await;
    assert_eq!(reports["total_count"], 3, "{reports}");
}

// The server instructions mention signing in only once OAuth is configured
#[tokio::test]
async fn oauth_instructions_mention_sign_in() {
    let mut instructions = Vec::new();
    for oauth in [None, Some(oauth_server())] {
        let server = server_with(oauth).await;
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test-client", "version": "0.0.0"}
            }
        });
        let message: Value = post(&server, None, &initialize)
            .await
            .json()
            .await
            .expect("Invalid JSON-RPC response");
        instructions.push(message["result"]["instructions"].clone());
    }
    assert!(instructions[0].is_string(), "{instructions:?}");
    assert_ne!(instructions[0], instructions[1]);
}

// A private project and a missing one look the same to an anonymous caller, in either style,
// and both ask the caller to sign in
#[tokio::test]
async fn oauth_private_and_missing_projects_answer_alike() {
    let server = server_with(Some(oauth_server())).await;
    let user = server
        .signup("OAuth Hider", "oauth-hider@example.com")
        .await;
    let org = server.create_org(&user, "OAuth Hider Org").await;
    let private = server
        .create_project(&user, &org, "OAuth Hider Project")
        .await;
    make_private(&server, &private);
    let view = |project: &str| tool_call("view_project", &json!({"project": project}));

    let private_resp = post(&server, None, &view(private.slug.as_ref())).await;
    let missing_resp = post(&server, None, &view("oauth-no-such-project")).await;
    assert_eq!(private_resp.status(), StatusCode::UNAUTHORIZED);
    let (private_answer, missing_answer) = (answer(private_resp).await, answer(missing_resp).await);
    assert_eq!(private_answer, missing_answer);

    let private_resp = post_as_chatgpt(&server, None, view(private.slug.as_ref())).await;
    let missing_resp = post_as_chatgpt(&server, None, view("oauth-no-such-project")).await;
    let (private_answer, missing_answer) = (answer(private_resp).await, answer(missing_resp).await);
    assert_eq!(private_answer, missing_answer);
    let (status, _challenge, body) = private_answer;
    assert_eq!(status, StatusCode::OK);
    let message: Value = serde_json::from_slice(&body).expect("Invalid JSON-RPC response");
    assert!(
        message["result"]["_meta"]["mcp/www_authenticate"].is_array(),
        "Expected a challenge: {message}"
    );
}

// `ChatGPT` reads a challenge from the tool result, recognized by its `openai/` request `_meta`
// keys or else by its `User-Agent`, for sign-in and for more scopes alike, and the tool never runs
#[tokio::test]
async fn oauth_chatgpt_reads_the_challenge_from_the_result() {
    let server = server_with(Some(oauth_server())).await;
    let user = server.signup("OAuth Chat", "oauth-chat@example.com").await;
    let org = server.create_org(&user, "OAuth Chat Org").await;
    let project = server
        .create_project(&user, &org, "OAuth Chat Project")
        .await;
    let slug: &str = project.slug.as_ref();
    let create_testbed = tool_call("create_testbed", &json!({"project": slug, "name": "Chat"}));
    let sign_in = format!(
        r#"Bearer resource_metadata="{RESOURCE_METADATA}", error="insufficient_scope", error_description="Sign in to Bencher to change projects", scope="projects:read projects:write""#
    );

    let resp = post_as_chatgpt(&server, None, create_testbed.clone()).await;
    assert_chatgpt_challenge(resp, &sign_in).await;
    let resp =
        send(mcp_request(&server, None, &create_testbed).header(USER_AGENT, "openai-mcp/1.0.0"))
            .await;
    assert_chatgpt_challenge(resp, &sign_in).await;

    let read = grant(&server, &user, "projects:read");
    let resp = post_as_chatgpt(&server, Some(read.access_token.as_ref()), create_testbed).await;
    assert_chatgpt_challenge(
        resp,
        &format!(
            r#"Bearer resource_metadata="{RESOURCE_METADATA}", error="insufficient_scope", error_description="The access token does not permit this tool", scope="projects:read projects:write""#
        ),
    )
    .await;

    let testbeds = tool_content(
        call_tool(
            &server,
            &user.token,
            "list_testbeds",
            &json!({"project": slug}),
        )
        .await,
    )
    .await;
    assert!(
        !testbeds["data"]
            .as_array()
            .expect("Missing data array")
            .iter()
            .any(|testbed| testbed["name"] == "Chat"),
        "A challenged tool ran: {testbeds}"
    );
}

// An anonymous tool call over its address's limit is asked to sign in for higher limits,
// in the client's style, while every other anonymous message over the limit is refused
#[tokio::test]
async fn oauth_anonymous_over_limit_signs_in() {
    let server = rate_limited_server(json!({"public": {"requests": {"minute": 1}}})).await;
    let user = server.signup("OAuth Busy", "oauth-busy@example.com").await;
    let org = server.create_org(&user, "OAuth Busy Org").await;
    let project = server
        .create_project(&user, &org, "OAuth Busy Project")
        .await;
    let view_project = tool_call("view_project", &json!({"project": project.slug}));

    let resp = from_ip(&server, None, &view_project).await;
    tool_content(resp).await;
    let resp = from_ip(&server, None, &view_project).await;
    assert_sign_in(
        resp,
        "projects:read",
        "Sign in to Bencher for higher request limits",
    )
    .await;
    let mut chatgpt = view_project.clone();
    chatgpt["params"]["_meta"] = json!({"openai/subject": "v1/anonymized-subject"});
    let resp = from_ip(&server, None, &chatgpt).await;
    assert_chatgpt_challenge(
        resp,
        &format!(
            r#"Bearer resource_metadata="{RESOURCE_METADATA}", error="insufficient_scope", error_description="Sign in to Bencher for higher request limits", scope="projects:read""#
        ),
    )
    .await;

    for body in [tools_list(), tool_call("no_such_tool", &json!({}))] {
        assert_eq!(
            from_ip(&server, None, &body).await.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "{body}"
        );
    }
    tool_content(from_ip(&server, Some(&user.token), &view_project).await).await;
}

// The MCP server takes bearer credentials alone, with OAuth configured or not: a valid session
// cookie leaves its caller anonymous.
#[tokio::test]
async fn session_cookie_is_anonymous() {
    for oauth in [Some(oauth_server()), None] {
        let server = server_with(oauth).await;
        let user = server.signup("MCP Cookie", "mcp-cookie@example.com").await;
        let org = server.create_org(&user, "MCP Cookie Org").await;
        let private = server
            .create_project(&user, &org, "MCP Cookie Project")
            .await;
        make_private(&server, &private);
        let session = server.session(&user);
        let view = tool_call("view_project", &json!({"project": private.slug}));

        let anonymous = answer(post(&server, None, &view).await).await;
        let cookie = answer(
            send(
                mcp_request(&server, None, &view)
                    .header(COOKIE, session_cookie(&session))
                    .header("Sec-Fetch-Site", "same-origin"),
            )
            .await,
        )
        .await;
        assert_eq!(cookie, anonymous);
        tool_content(post(&server, Some(&user.token), &view).await).await;
    }
}

// Kills an error in place of a list that was read already, when only the look for the next step fails.
#[tokio::test]
async fn a_failed_look_for_the_next_step_leaves_the_list() {
    let console = Console::start(setup_steps()).await;
    let server = setup_server(console.url(), Some(oauth_server())).await;
    let user = server.signup("MCP Lost", "mcp-lost@example.com").await;
    let list = async || {
        let list = mcp_result(&server, Some(&user.token), &list_projects(&user)).await;
        list["structuredContent"].clone()
    };
    assert!(list().await["next_step"].is_string());

    // The projects go right before that look
    let database = &server.context().database;
    let mut connections = Vec::new();
    for pool in [&database.public_pool, &database.auth_pool] {
        for _ in 0..pool.max_size() {
            connections.push(pool.get().expect("No connection"));
        }
    }
    for conn in &mut connections {
        let mut other = server.db_conn();
        conn.set_instrumentation(move |event: InstrumentationEvent<'_>| {
            if let InstrumentationEvent::StartQuery { query, .. } = event
                && query.to_string().starts_with("SELECT EXISTS")
            {
                let gone = "ALTER TABLE project RENAME TO gone";
                let _renamed = diesel::sql_query(gone).execute(&mut other);
            }
        });
    }
    drop(connections);
    assert_eq!(list().await, json!({"data": [], "total_count": 0}));
    diesel::sql_query("SELECT 1 FROM gone")
        .execute(&mut server.db_conn())
        .expect("The look did not fail");
}

// A signed-in user with no project gets how to set one up, with a user API key and with OAuth: from
// `list_projects`, and below each whole tool error in place of the word on credentials
#[tokio::test]
async fn a_user_with_no_project_gets_the_next_step() {
    let console = Console::start(setup_steps()).await;
    let server = setup_server(console.url(), Some(oauth_server())).await;
    let user = server.signup("MCP New", "mcp-new@example.com").await;
    let grant = grant(&server, &user, "projects:write");
    let next_step = own_next_step("https://api.example.com", &console);
    // What a user with a project gets for the same calls.
    let other = server
        .signup("MCP Settled", "mcp-settled@example.com")
        .await;
    let org = server.create_org(&other, "MCP Settled Org").await;
    server
        .create_project(&other, &org, "MCP Settled Project")
        .await;

    for bearer in [user.token.as_str(), grant.access_token.as_ref()] {
        // `mcp_result` checks the answer against the tool's output schema.
        let list = mcp_result(&server, Some(bearer), &list_projects(&user)).await;
        assert_eq!(
            list["structuredContent"],
            json!({"data": [], "total_count": 0, "next_step": next_step})
        );
        for (_, call) in failed_calls() {
            let today = tool_error(post(&server, Some(&other.token), &call).await).await;
            let error = tool_error(post(&server, Some(bearer), &call).await).await;
            assert_eq!(
                error,
                format!(
                    "{}\n\n{next_step}",
                    today.replace(&format!("\n{BEARER_AUTH_FORMAT}"), "")
                )
            );
        }
        // The docs are for anyone, so a missing page has nothing to do with a project.
        let docs = tool_call("read_docs", &json!({"url": "/docs/no-such-page/"}));
        let error = tool_error(post(&server, Some(bearer), &docs).await).await;
        assert!(!error.contains(&next_step), "{error}");
    }

    // A server that is too busy to answer is no matter of a project.
    server
        .db_conn()
        .batch_execute(
            "CREATE TRIGGER busy BEFORE INSERT ON project BEGIN SELECT RAISE(ABORT, 'database is locked'); END",
        )
        .expect("Failed to keep the server busy");
    let mut run = unclaimed_run();
    run.as_object_mut()
        .expect("The run is an object")
        .remove("project");
    let run = tool_call("submit_run", &run);
    let error = tool_error(post(&server, Some(&user.token), &run).await).await;
    assert!(error.starts_with("503"), "{error}");
    assert!(!error.contains(&next_step), "{error}");
    server
        .db_conn()
        .batch_execute("DROP TRIGGER busy")
        .expect("Failed to let the server go on");

    // A project that is gone is none.
    let org = server.create_org(&user, "MCP New Org").await;
    let project = server.create_project(&user, &org, "MCP Gone").await;
    let missing = missing_project();
    let error = tool_error(post(&server, Some(&user.token), &missing).await).await;
    assert!(!error.contains(&next_step), "{error}");
    let mut conn = server.db_conn();
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::deleted.eq(now()))
        .execute(&mut conn)
        .expect("Failed to delete the project");
    let error = tool_error(post(&server, Some(&user.token), &missing).await).await;
    assert!(error.contains(&next_step), "{error}");
}

// Any other caller gets the same answer as before, byte for byte, and costs the console nothing:
// a user with a project, also one that a teammate made, a project key, and nobody
#[tokio::test]
async fn only_a_user_with_no_project_gets_the_next_step() {
    let console = Console::start(setup_steps()).await;
    let server = setup_server(console.url(), Some(oauth_server())).await;
    let user = server.signup("MCP Lead", "mcp-lead@example.com").await;
    let teammate = server.signup("MCP Mate", "mcp-mate@example.com").await;
    let org = server.create_org(&user, "MCP Lead Org").await;
    let project = server.create_project(&user, &org, "MCP Lead Project").await;
    let key = server
        .create_project_key(&user, &project, "mcp-lead-key")
        .await;
    let mut conn = server.db_conn();
    diesel::insert_into(schema::organization_role::table)
        .values((
            schema::organization_role::user_id.eq(user_id(&mut conn, &teammate)),
            schema::organization_role::organization_id.eq(organization_id(&mut conn, &org)),
            schema::organization_role::role.eq("leader"),
            schema::organization_role::created.eq(now()),
            schema::organization_role::modified.eq(now()),
        ))
        .execute(&mut conn)
        .expect("Failed to add the teammate");

    for user in [&user, &teammate] {
        let list = post(&server, Some(&user.token), &list_projects(user)).await;
        assert_todays_list(list).await;
        for (status, call) in failed_calls() {
            let error = tool_error(post(&server, Some(&user.token), &call).await).await;
            assert!(error.starts_with(status), "{call}: {error}");
            assert_todays_error(&error);
        }
    }
    let error = tool_error(post(&server, Some(key.key.as_ref()), &missing_project()).await).await;
    assert_todays_error(&error);
    for call in [missing_project(), list_projects(&user)] {
        assert_sign_in(
            post(&server, None, &call).await,
            "projects:read",
            "Sign in to Bencher to read private projects",
        )
        .await;
    }
    // No sign-in helps a call with no arguments, and without OAuth there is none to ask for.
    let no_arguments = tool_call("view_project", &json!({}));
    let error = tool_error(post(&server, None, &no_arguments).await).await;
    assert!(error.starts_with("400"), "{error}");
    assert_todays_error(&error);
    let without_oauth = setup_server(console.url(), None).await;
    for (status, call) in [
        ("400", no_arguments),
        ("404", missing_project()),
        ("401", list_projects(&user)),
        ("401", tool_call("submit_run", &json!({}))),
    ] {
        let error = tool_error(post(&without_oauth, None, &call).await).await;
        assert!(error.starts_with(status), "{call}: {error}");
        assert_todays_error(&error);
    }
    assert_eq!(console.requests(), Vec::<String>::new());
}

// A server without OAuth names itself as the request reached it
#[tokio::test]
async fn the_next_step_names_the_server_that_was_reached() {
    let console = Console::start(setup_steps()).await;
    let server = setup_server(console.url(), None).await;
    let user = server.signup("MCP Own", "mcp-own@example.com").await;
    let api = server.api_url("");

    let list = mcp_result(&server, Some(&user.token), &list_projects(&user)).await;

    assert_eq!(
        list["structuredContent"]["next_step"],
        own_next_step(api.trim_end_matches('/'), &console)
    );
}

// The API is deployed before its console, so a console without the setup's steps, or one that
// does not answer, leaves every answer as it was, and the next step comes with the console's own
// deploy
#[tokio::test]
async fn the_next_step_waits_for_the_console() {
    let html = |status| {
        let html = ("content-type", "text/html; charset=utf-8");
        vec![(SETUP_STEPS, Answer::new(status, html, "<!doctype html>"))]
    };
    let console = Console::start(html(404)).await;
    let (_socket, refused) = refused_address();
    let nobody = format!("http://{refused}").parse().expect("Invalid URL");

    let server = setup_server(console.url(), Some(oauth_server())).await;
    let user = server.signup("MCP Early", "mcp-early@example.com").await;
    let alone = setup_server(nobody, Some(oauth_server())).await;
    let stranger = alone.signup("MCP Alone", "mcp-alone@example.com").await;
    // What a user with a project gets for the same calls.
    let other = server.signup("MCP Old", "mcp-old@example.com").await;
    let org = server.create_org(&other, "MCP Old Org").await;
    server.create_project(&other, &org, "MCP Old Project").await;

    for routes in [
        html(404),
        html(200),
        vec![(SETUP_STEPS, Answer::moved("/docs/"))],
    ] {
        console.serve(routes);
        assert_todays_list(post(&server, Some(&user.token), &list_projects(&user)).await).await;
        for (_, call) in failed_calls() {
            let today = answer(post(&server, Some(&other.token), &call).await).await;
            assert_eq!(
                answer(post(&server, Some(&user.token), &call).await).await,
                today
            );
        }
    }
    assert_todays_list(post(&alone, Some(&stranger.token), &list_projects(&stranger)).await).await;
    for (_, call) in failed_calls() {
        let today = answer(post(&server, Some(&other.token), &call).await).await;
        assert_eq!(
            answer(post(&alone, Some(&stranger.token), &call).await).await,
            today
        );
    }

    console.serve(setup_steps());
    let next_step = own_next_step("https://api.example.com", &console);
    let list = mcp_result(&server, Some(&user.token), &list_projects(&user)).await;
    assert_eq!(list["structuredContent"]["next_step"], next_step);
    let error = tool_error(post(&server, Some(&user.token), &missing_project()).await).await;
    assert!(error.contains(&next_step), "{error}");
}

/// Where the console serves a setup's steps, from the release that has the setup on.
const SETUP_STEPS: &str = "/.well-known/agent-skills/bencher/setup.md";

fn setup_steps() -> Vec<Route> {
    vec![(SETUP_STEPS, Answer::markdown("# Set Up a Repository\n"))]
}

async fn setup_server(console_url: Url, oauth: Option<OAuthServer>) -> TestServer {
    TestServer::new_with_options(TestServerOptions {
        clock: Some(Clock::Custom(Arc::new(now))),
        console_url: Some(console_url),
        oauth,
        ..TestServerOptions::default()
    })
    .await
}

/// The next step on a server other than Bencher Cloud, whole.
fn own_next_step(api: &str, console: &Console) -> String {
    let console = console.url().origin().ascii_serialization();
    format!(
        "This account has no project yet. To set one up, open {console}/console/setup and sign in. A coding agent with a shell can do the work: give it the prompt below, or run `bencher init --host {api}` in the repository, and the person approves the setup in the browser.

Set up Bencher for this repository.
1. Install the Bencher plugin. In Claude Code, run:
     claude plugin marketplace add bencherdev/bencher
     claude plugin install bencher@bencher
   If you cannot install plugins, add the Bencher MCP server at {api}/mcp.
   Then run `curl -sSfL {console}{SETUP_STEPS}` and follow what it prints, because this session does not load a new plugin.
2. Install or update the Bencher CLI, and run `bencher init --host {api}`. I approve the setup in the browser.
3. Make the baseline of the default branch.
4. Open one pull request with the benchmarks, the Dockerfile, and the CI workflows, and wait for its check.
Never ask me for a key or a token."
    )
}

/// Signup gives every user an organization of their own, with their UUID.
fn list_projects(user: &TestUser) -> Value {
    tool_call("list_projects", &json!({"organization": user.uuid}))
}

fn missing_project() -> Value {
    tool_call("view_project", &json!({"project": "no-such-project"}))
}

/// The calls of somebody who does not know what to name yet, each with its status.
fn failed_calls() -> [(&'static str, Value); 4] {
    [
        ("404", missing_project()),
        (
            "404",
            tool_call("list_projects", &json!({"organization": "no-such-org"})),
        ),
        ("400", tool_call("list_projects", &json!({}))),
        ("400", tool_call("submit_run", &json!({}))),
    ]
}

/// Assert the list that every user with no project in their organization got before the setup.
async fn assert_todays_list(resp: reqwest::Response) {
    let (status, _challenge, body) = answer(resp).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        String::from_utf8_lossy(&body),
        r#"{"jsonrpc":"2.0","id":42,"result":{"content":[{"type":"text","text":"{\"data\":[],\"total_count\":0}"}],"structuredContent":{"data":[],"total_count":0},"isError":false}}"#
    );
}

/// Assert a tool error from before the setup, whose `401` and `404` say how to send a credential.
fn assert_todays_error(error: &str) {
    assert!(!error.contains("console/setup"), "{error}");
    assert_eq!(
        error.contains(BEARER_AUTH_FORMAT),
        error.starts_with("401") || error.starts_with("404"),
        "{error}"
    );
}

#[expect(clippy::expect_used, reason = "test helper looking up a user")]
fn user_id(conn: &mut diesel::SqliteConnection, user: &TestUser) -> UserId {
    schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::user::id)
        .first(conn)
        .expect("Failed to find the user")
}

#[expect(clippy::expect_used, reason = "test helper looking up an organization")]
fn organization_id(conn: &mut diesel::SqliteConnection, org: &TestOrg) -> OrganizationId {
    schema::organization::table
        .filter(schema::organization::uuid.eq(org.uuid))
        .select(schema::organization::id)
        .first(conn)
        .expect("Failed to find the organization")
}

async fn server_with(oauth: Option<OAuthServer>) -> TestServer {
    TestServer::new_with_options(TestServerOptions {
        clock: Some(Clock::Custom(Arc::new(now))),
        oauth,
        ..TestServerOptions::default()
    })
    .await
}

#[expect(clippy::expect_used, reason = "test helper parsing fixed rate limits")]
async fn rate_limited_server(rate_limiting: Value) -> TestServer {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(rate_limiting).expect("Invalid rate limiting");
    TestServer::new_with_options(TestServerOptions {
        clock: Some(Clock::Custom(Arc::new(now))),
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        oauth: Some(oauth_server()),
        ..TestServerOptions::default()
    })
    .await
}

#[expect(clippy::expect_used, reason = "test helper with a fixed time")]
fn now() -> DateTime {
    DateTime::try_from(NOW).expect("Invalid time")
}

#[expect(clippy::expect_used, reason = "test helper parsing fixed scopes")]
fn grant(server: &TestServer, user: &TestUser, scopes: &str) -> TestOAuthGrant {
    seed_oauth_grant(
        server,
        user,
        &scopes.parse().expect("Invalid scopes"),
        &oauth_resource(),
        None,
        now(),
    )
}

#[expect(clippy::expect_used, reason = "test helper with fixed scopes")]
fn keyed_grant(server: &TestServer, user: &TestUser, key: UserKeyUuid) -> TestOAuthGrant {
    seed_oauth_grant(
        server,
        user,
        &"projects:read".parse().expect("Invalid scopes"),
        &oauth_resource(),
        Some(key),
        now(),
    )
}

async fn create_user_key(server: &TestServer, user: &TestUser) -> UserKeyUuid {
    create_user_key_created(server, user).await.uuid
}

async fn create_user_key_secret(server: &TestServer, user: &TestUser) -> String {
    create_user_key_created(server, user).await.key.to_string()
}

#[expect(clippy::expect_used, reason = "test helper creating a user key")]
async fn create_user_key_created(server: &TestServer, user: &TestUser) -> JsonUserKeyCreated {
    let user_slug: &str = user.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/users/{user_slug}/keys")))
        .headers(server.fresh_session(user))
        .json(&json!({"name": "OAuth Key"}))
        .send()
        .await
        .expect("Failed to create a user key");
    assert_eq!(resp.status(), StatusCode::CREATED);
    resp.json().await.expect("Invalid user key")
}

#[expect(clippy::expect_used, reason = "test helper looking up a grant")]
fn grant_id(conn: &mut diesel::SqliteConnection, grant: &TestOAuthGrant) -> OAuthGrantId {
    schema::oauth_grant::table
        .filter(schema::oauth_grant::uuid.eq(grant.uuid))
        .select(schema::oauth_grant::id)
        .first(conn)
        .expect("Failed to find the grant")
}

async fn call_tool(
    server: &TestServer,
    bearer: &str,
    name: &str,
    arguments: &Value,
) -> reqwest::Response {
    post(server, Some(bearer), &tool_call(name, arguments)).await
}

async fn post(server: &TestServer, bearer: Option<&str>, body: &Value) -> reqwest::Response {
    send(mcp_request(server, bearer, body)).await
}

/// POST from the one address that every rate limited test charges.
async fn from_ip(server: &TestServer, bearer: Option<&str>, body: &Value) -> reqwest::Response {
    send(mcp_request(server, bearer, body).header("X-Forwarded-For", REMOTE_IP)).await
}

/// POST as `ChatGPT` does, marking the tool call with an `openai/` request `_meta` key.
#[expect(
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
async fn post_as_chatgpt(
    server: &TestServer,
    bearer: Option<&str>,
    mut body: Value,
) -> reqwest::Response {
    body["params"]["_meta"] = json!({"openai/subject": "v1/anonymized-subject"});
    post(server, bearer, &body).await
}

fn mcp_request(server: &TestServer, bearer: Option<&str>, body: &Value) -> reqwest::RequestBuilder {
    let mut request = server.client.post(server.api_url("/mcp")).json(body);
    if let Some(bearer) = bearer {
        request = request.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(bearer),
        );
    }
    request
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn send(request: reqwest::RequestBuilder) -> reqwest::Response {
    request.send().await.expect("MCP request failed")
}

fn tool_call(name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
}

fn tools_list() -> Value {
    json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
}

/// Signup gives every user an organization of their own, with their UUID.
async fn assert_accepted(server: &TestServer, user: &TestUser, token: &str) {
    let list_projects = json!({"organization": user.uuid});
    tool_content(call_tool(server, token, "list_projects", &list_projects).await).await;
}

/// Assert a `401` that challenges a client for a new access token, readable by a browser,
/// whatever the method.
async fn assert_refused(server: &TestServer, token: &str) {
    for body in [tool_call("list_projects", &json!({})), tools_list()] {
        let resp = post(server, Some(token), &body).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{token}: {body}");
        let challenge = header(resp.headers(), &WWW_AUTHENTICATE);
        assert!(
            challenge.starts_with(r#"Bearer error="invalid_token""#),
            "Unexpected challenge: {challenge}"
        );
        assert_challenge_exposed(resp.headers());
    }
}

fn assert_challenge_exposed(headers: &HeaderMap) {
    assert_eq!(header(headers, &ACCESS_CONTROL_ALLOW_ORIGIN), "*");
    assert!(
        headers
            .get_all(ACCESS_CONTROL_EXPOSE_HEADERS)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|name| name.trim().eq_ignore_ascii_case("WWW-Authenticate")),
        "WWW-Authenticate is not exposed: {headers:?}"
    );
}

#[expect(clippy::expect_used, reason = "test helper")]
fn header<'h>(headers: &'h HeaderMap, name: &HeaderName) -> &'h str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .expect("Missing header")
}

/// Assert a successful tool call and return its `structuredContent`.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
async fn tool_content(resp: reqwest::Response) -> Value {
    assert_eq!(resp.status(), StatusCode::OK);
    let message: Value = resp.json().await.expect("Invalid JSON-RPC response");
    let result = &message["result"];
    assert_ne!(result["isError"], true, "Unexpected tool error: {message}");
    result["structuredContent"].clone()
}

/// The text of a failed tool call's JSON-RPC response.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
fn tool_error_result(message: &Value) -> &str {
    assert_eq!(
        message["result"]["isError"], true,
        "Expected tool error: {message}"
    );
    message["result"]["content"][0]["text"]
        .as_str()
        .expect("Missing tool error text")
}

/// Assert a failed tool call and return its text content.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
async fn tool_error(resp: reqwest::Response) -> String {
    assert_eq!(resp.status(), StatusCode::OK);
    let message: Value = resp.json().await.expect("Invalid JSON-RPC response");
    let result = &message["result"];
    assert_eq!(result["isError"], true, "Expected tool error: {message}");
    result["content"][0]["text"]
        .as_str()
        .expect("Missing tool error text")
        .to_owned()
}

/// Assert a standard client's challenge to sign in: a `401` without an error code, with a body
/// that says why, readable by a browser.
#[expect(clippy::expect_used, reason = "test helper")]
async fn assert_sign_in(resp: reqwest::Response, scope: &str, description: &str) {
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        header(resp.headers(), &WWW_AUTHENTICATE),
        format!(r#"Bearer resource_metadata="{RESOURCE_METADATA}", scope="{scope}""#)
    );
    assert_challenge_exposed(resp.headers());
    let body: Value = resp.json().await.expect("Invalid error body");
    assert_eq!(
        body,
        json!({"error": "login_required", "error_description": description})
    );
}

/// Assert `ChatGPT`'s challenge: a tool error whose `_meta` carries `challenge`.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
async fn assert_chatgpt_challenge(resp: reqwest::Response, challenge: &str) {
    assert_eq!(resp.status(), StatusCode::OK);
    let message: Value = resp.json().await.expect("Invalid JSON-RPC response");
    let result = &message["result"];
    assert_eq!(result["isError"], true, "{message}");
    assert_eq!(
        result["_meta"]["mcp/www_authenticate"],
        json!([challenge]),
        "{message}"
    );
}

/// What a client can tell apart in a response: everything but the per-request id.
#[expect(clippy::expect_used, reason = "test helper")]
async fn answer(resp: reqwest::Response) -> (StatusCode, Option<String>, Vec<u8>) {
    let status = resp.status();
    let challenge = resp
        .headers()
        .get(WWW_AUTHENTICATE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = resp.bytes().await.expect("Missing body").to_vec();
    (status, challenge, body)
}

/// A run that names a project no one has claimed, which anyone may post to over REST.
fn unclaimed_run() -> Value {
    json!({
        "project": "oauth-unclaimed",
        "context": {"bencher.dev/v0/repo/name": "oauth-unclaimed"},
        "start_time": "2025-01-01T00:00:00Z",
        "end_time": "2025-01-01T00:01:00Z",
        "results": ["{\"oauth_bench\": {\"latency\": {\"value\": 88.0}}}"]
    })
}

/// How many organizations, projects, and reports the server holds.
#[expect(clippy::expect_used, reason = "test helper counting rows")]
fn run_rows(server: &TestServer) -> (i64, i64, i64) {
    let mut conn = server.db_conn();
    let organizations = schema::organization::table
        .count()
        .get_result(&mut conn)
        .expect("Failed to count organizations");
    let projects = schema::project::table
        .count()
        .get_result(&mut conn)
        .expect("Failed to count projects");
    let reports = schema::report::table
        .count()
        .get_result(&mut conn)
        .expect("Failed to count reports");
    (organizations, projects, reports)
}

#[expect(clippy::expect_used, reason = "test helper hiding a project")]
fn make_private(server: &TestServer, project: &TestProject) {
    let mut conn = server.db_conn();
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::visibility.eq(Visibility::Private))
        .execute(&mut conn)
        .expect("Failed to update project visibility");
}
