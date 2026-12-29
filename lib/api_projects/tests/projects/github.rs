#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    clippy::too_many_lines,
    reason = "integration test file"
)]
//! Integration tests for a project's linked GitHub repository.

use bencher_api_tests::{
    LogCapture, TestOrg, TestProject, TestServer, TestUser,
    github::{
        GITHUB_APP_SLUG, GITHUB_CLIENT_SECRET, GITHUB_WEBHOOK_SECRET, GitHubServer, Received,
        github_signature,
    },
    helpers::{create_test_report, get_project_id, grant_project_role, setup_approval},
    session_cookie,
};
use std::sync::Arc;

use bencher_json::{
    BenchmarkUuid, BranchUuid, Clock, DateTime, GitHubInstallationId, GitHubInstallationPermission,
    GitHubRepositoryId, Jwt, MeasureUuid, ReportUuid, RepositoryUrl, TestbedUuid,
    project::{
        GitHubLinkStatus, Visibility,
        github::{
            JsonGitHubLinkUrls, JsonGitHubRepositories, JsonLinkedRepository, JsonProjectGitHub,
            LinkedRepositoryReason, LinkedRepositoryStatus, SetupLink,
        },
    },
};
use bencher_rbac::project::Role;
use bencher_schema::{
    model::project::{
        ProjectId,
        ci_access::{CiGrant, InsertCiAccess},
        linked_repository::QueryLinkedRepository,
        project_setup::{QueryProjectSetup, SetupProgress, SetupWanted},
    },
    model::stored_json::StoredJson,
    schema,
};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    SelectableHelper as _,
};
use http::StatusCode;
use reqwest::Method;

/// Long past, so only the server's frozen clock accepts a token issued then.
const NOW: i64 = 1_789_344_000;
const TTL: i64 = 10 * 60;
const DAY: i64 = 24 * 60 * 60;
const INSTALLATION: u64 = 2048;
const REPOSITORY: u64 = 4096;
const CODE: &str = "code-marker";
const USER_TOKEN: &str = "user-token-marker";
const RETURN_URL: &str = "http://localhost:3000/console/github";
/// What the app asks of an installation, which can post a check and a comment and read titles.
const APPROVED: &str =
    r#"{"checks": "write", "contents": "read", "metadata": "read", "pull_requests": "write"}"#;
/// What earlier releases asked of an installation.
const CONTENTS_WRITE: &str = r#"{"contents": "write", "metadata": "read"}"#;

struct Setup {
    server: TestServer,
    log: LogCapture,
    github: GitHubServer,
    /// An organization Leader, who is no server admin.
    leader: TestUser,
    org: TestOrg,
    project: TestProject,
}

/// A server with the GitHub App, whose GitHub answers with `responses` in turn.
async fn setup(responses: Vec<(u16, String)>) -> Setup {
    let github = GitHubServer::start(responses).await;
    let log = LogCapture::default();
    let clock = Clock::Custom(Arc::new(|| at(NOW)));
    let server = TestServer::new_with_github(github.base(), clock, log.logger()).await;
    // The first user is a server admin, who may do anything.
    server.signup("Admin User", "admin@example.com").await;
    let leader = server.signup("Leader User", "leader@example.com").await;
    let org = server.create_org(&leader, "GitHub Org").await;
    let project = server.create_project(&leader, &org, "GitHub Project").await;
    Setup {
        server,
        log,
        github,
        leader,
        org,
        project,
    }
}

// The whole flow: the state the URLs carry exchanges for a grant, and the grant links the
// repository. Kills a state, a grant, or a link for any other user or project; a grant that
// outlives its ten minutes; an install page for any other app; an exchange that drops the return
// page's redirect or the code; a listing that keeps a repository without push or grants one whose
// installation has not approved checks and pull requests write, as one with only the contents
// write of earlier releases has not; and any credential in a log line.
#[tokio::test]
async fn the_link_flow_links_a_pushable_approved_repository() {
    let Setup {
        server,
        log,
        github,
        leader,
        project,
        ..
    } = setup(vec![
        exchanged(),
        installations(&[(INSTALLATION, APPROVED), (8192, CONTENTS_WRITE)]),
        repositories(&[(REPOSITORY, true), (4097, false)]),
        repositories(&[(9999, true)]),
    ])
    .await;

    let urls: JsonGitHubLinkUrls = ok(request(
        &server,
        Method::GET,
        &github_path(&project, "/urls"),
        &leader,
    ))
    .await;
    let state = query(&urls.authorize, "state");
    let exchange: JsonGitHubRepositories =
        ok(
            request(&server, Method::POST, "/v0/github/exchange", &leader)
                .json(&serde_json::json!({ "code": CODE, "state": state })),
        )
        .await;

    assert_eq!(urls.authorize.host_str(), Some("github.com"));
    assert_eq!(query(&urls.authorize, "redirect_uri"), RETURN_URL);
    assert_eq!(
        urls.install.as_str(),
        format!("https://github.com/apps/{GITHUB_APP_SLUG}/installations/new?state={state}")
    );
    let claims = server
        .token_key()
        .validate_github_state(&state.parse().expect("Invalid state"), at(NOW))
        .expect("Invalid state");
    assert_eq!((claims.sub, claims.project), (leader.uuid, project.uuid));
    assert_eq!(claims.exp, NOW + TTL);
    assert_eq!(exchange.project, project.slug);
    let listed: Vec<(String, u64, GitHubInstallationPermission, bool)> = exchange
        .repositories
        .iter()
        .map(|repository| {
            (
                repository.full_name.to_string(),
                u64::from(repository.installation),
                repository.permission,
                repository.grant.is_some(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (
                format!("octo-cat/repo-{REPOSITORY}"),
                INSTALLATION,
                GitHubInstallationPermission::Granted,
                true
            ),
            (
                "octo-cat/repo-9999".to_owned(),
                8192,
                GitHubInstallationPermission::ApprovalRequired,
                false
            ),
        ]
    );
    let unapproved = exchange
        .repositories
        .get(1)
        .expect("No unapproved repository");
    assert_eq!(unapproved.installation_url.as_str(), installation_url(8192));
    let grant = exchange
        .repositories
        .first()
        .and_then(|repository| repository.grant.clone())
        .expect("No grant");
    let claims = server
        .token_key()
        .validate_github_grant(&grant, at(NOW))
        .expect("Invalid grant");
    assert_eq!((claims.sub, claims.project), (leader.uuid, project.uuid));
    assert_eq!(
        (u64::from(claims.installation), u64::from(claims.repository)),
        (INSTALLATION, REPOSITORY)
    );
    assert_eq!(claims.exp, NOW + TTL);

    let link: JsonLinkedRepository = ok(link_request(&server, &project, &leader, &grant)).await;

    assert_eq!(
        link.full_name.to_string(),
        format!("octo-cat/repo-{REPOSITORY}")
    );
    assert_eq!(
        (link.status, link.reason),
        (LinkedRepositoryStatus::Connected, None)
    );
    assert_eq!(link.user.uuid, leader.uuid);
    assert_eq!(link.linked, at(NOW));
    let [exchange, installations, first, second]: [Received; 4] = github
        .received()
        .await
        .try_into()
        .ok()
        .expect("Wrong request count");
    let form = exchange.form();
    assert_eq!(form.get("code").map(String::as_str), Some(CODE));
    assert_eq!(
        form.get("redirect_uri").map(String::as_str),
        Some(RETURN_URL)
    );
    for request in [&installations, &first, &second] {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {USER_TOKEN}").as_str())
        );
    }
    assert_no_credential(&log, &[&state, grant.as_ref()]);
}

/// A server whose GitHub App is on a GitHub Enterprise Server at the fake's root, whose GitHub
/// answers with `responses` in turn.
async fn setup_enterprise(responses: Vec<(u16, String)>) -> Setup {
    let github = GitHubServer::start(responses).await;
    let log = LogCapture::default();
    let clock = Clock::Custom(Arc::new(|| at(NOW)));
    let server = TestServer::new_with_github_enterprise(github.base(), clock, log.logger()).await;
    server.signup("Admin User", "admin@example.com").await;
    let leader = server.signup("Leader User", "leader@example.com").await;
    let org = server.create_org(&leader, "GitHub Org").await;
    let project = server.create_project(&leader, &org, "GitHub Project").await;
    Setup {
        server,
        log,
        github,
        leader,
        org,
        project,
    }
}

// The link flow on GitHub Enterprise Server, licensed. Kills an authorize page, an install page,
// an exchange, or a listing that goes to github.com's layout or misses the root's path, and a
// project URL on github.com for a repository on GitHub Enterprise Server.
#[tokio::test]
async fn the_link_flow_on_github_enterprise_server_stays_on_its_root() {
    let Setup {
        server,
        github,
        leader,
        org,
        project,
        ..
    } = setup_enterprise(vec![
        exchanged(),
        installations(&[(INSTALLATION, APPROVED)]),
        repositories(&[(REPOSITORY, true)]),
    ])
    .await;
    let root = github.base();
    server.license_org(&leader, &org).await;

    let urls: JsonGitHubLinkUrls = ok(request(
        &server,
        Method::GET,
        &github_path(&project, "/urls"),
        &leader,
    ))
    .await;
    let state = query(&urls.authorize, "state");
    let exchange: JsonGitHubRepositories = ok(exchange_request(&server, &leader, &state)).await;
    let grant = exchange
        .repositories
        .first()
        .and_then(|repository| repository.grant.clone())
        .expect("No grant");
    ok::<JsonLinkedRepository>(link_request(&server, &project, &leader, &grant)).await;

    assert_eq!(
        urls.authorize.as_str().split('?').next(),
        Some(format!("{root}/login/oauth/authorize").as_str())
    );
    assert_eq!(
        urls.install.as_str(),
        format!("{root}/github-apps/{GITHUB_APP_SLUG}/installations/new?state={state}")
    );
    assert_eq!(
        url_and_modified(&server, &project).0,
        Some(format!("{root}/octo-cat/repo-{REPOSITORY}"))
    );
    assert_eq!(
        console(&server, &project, &leader)
            .await
            .get("github_repository_url"),
        Some(&serde_json::json!(format!(
            "{root}/octo-cat/repo-{REPOSITORY}"
        )))
    );
    let received = github.received().await;
    let lines: Vec<&str> = received.iter().map(Received::request_line).collect();
    assert_eq!(
        lines,
        [
            "POST /github/login/oauth/access_token HTTP/1.1",
            "GET /github/api/v3/user/installations?per_page=100&page=1 HTTP/1.1",
            "GET /github/api/v3/user/installations/2048/repositories?per_page=100&page=1 HTTP/1.1",
        ]
    );
}

// Kills a link endpoint on GitHub Enterprise Server that answers without an Enterprise license on
// some organization of the server, or that still refuses once one has it, while the webhook,
// which only records GitHub's word, takes a delivery either way.
#[tokio::test]
async fn github_enterprise_server_link_endpoints_need_an_enterprise_license() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup_enterprise(Vec::new()).await;
    insert_link(&server, &project, &leader);

    for response in [
        request(&server, Method::GET, &github_path(&project, ""), &leader),
        request(
            &server,
            Method::GET,
            &github_path(&project, "/urls"),
            &leader,
        ),
        link_request(
            &server,
            &project,
            &leader,
            &grant(
                &server,
                &leader,
                &project,
                at(NOW),
                INSTALLATION,
                REPOSITORY,
            ),
        ),
        exchange_request(
            &server,
            &leader,
            &state(&server, &leader, &project, at(NOW)),
        ),
    ] {
        let response = response.send().await.expect("Request failed");
        assert_refused(
            response,
            StatusCode::PAYMENT_REQUIRED,
            "Enterprise license",
            &[],
        )
        .await;
    }
    assert!(stored(&server, &project).is_some());
    let body = installation_event("suspend", INSTALLATION, None);
    let response = server
        .github_webhook("installation", Some(&github_signature(&body)), &body)
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let other = server.create_org(&leader, "Licensed Org").await;
    server.license_org(&leader, &other).await;
    let linked: JsonProjectGitHub = ok(request(
        &server,
        Method::GET,
        &github_path(&project, ""),
        &leader,
    ))
    .await;
    assert!(linked.linked_repository.is_some());
}

// Unlinking only removes Bencher's own row, so this kills an unlink on GitHub Enterprise Server
// that needs an Enterprise license, which would trap a link once a license lapses.
#[tokio::test]
async fn unlinking_on_github_enterprise_server_needs_no_license() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup_enterprise(Vec::new()).await;
    insert_link(&server, &project, &leader);

    let response = request(&server, Method::DELETE, &github_path(&project, ""), &leader)
        .send()
        .await
        .expect("Request failed");

    let status = response.status();
    assert!(
        status.is_success(),
        "{status}: {}",
        response.text().await.unwrap_or_default()
    );
    assert!(stored(&server, &project).is_none());
}

// Kills a link endpoint on GitHub Enterprise Server that reads the license before it
// authenticates the caller, which tells a caller with no valid token where the server's GitHub is.
#[tokio::test]
async fn github_enterprise_server_link_endpoints_authenticate_first() {
    let Setup {
        server,
        github,
        leader,
        project,
        ..
    } = setup_enterprise(Vec::new()).await;
    let root = github.base().to_string();
    let forged = forged(&leader);
    let anonymous = |method: Method, path: &str| {
        server.client.request(method, server.api_url(path)).header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&forged),
        )
    };

    for response in [
        anonymous(Method::GET, &github_path(&project, "")),
        anonymous(Method::DELETE, &github_path(&project, "")),
        anonymous(Method::GET, &github_path(&project, "/urls")),
        anonymous(Method::PUT, &github_path(&project, "")).json(&serde_json::json!({
            "grant": grant(&server, &leader, &project, at(NOW), INSTALLATION, REPOSITORY),
        })),
        anonymous(Method::POST, "/v0/github/exchange").json(&serde_json::json!({
            "code": CODE,
            "state": state(&server, &leader, &project, at(NOW)),
        })),
    ] {
        let response = response.send().await.expect("Request failed");
        let status = response.status();
        let text = response.text().await.expect("Failed to read the body");
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
        assert!(text.contains("Invalid credential"), "{text}");
        assert!(!text.contains(root.trim_end_matches('/')), "{text}");
    }
}

// Kills a server on GitHub Enterprise Server without an Enterprise license that still offers to
// link a project, on any path that serves the project, and one with the license that does not.
#[tokio::test]
async fn github_enterprise_server_without_a_license_serves_no_link_status() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup_enterprise(Vec::new()).await;
    let report = report(&server, &project);

    let unlicensed = views(&server, &org, &project, report, &leader).await;
    server.license_org(&leader, &org).await;

    for (path, json) in unlicensed.projects() {
        assert!(json.get("github_link").is_none(), "{path}: {json}");
    }
    assert_link_status(
        &server,
        &org,
        &project,
        report,
        &leader,
        GitHubLinkStatus::Unlinked,
    )
    .await;
}

// Kills an exchange that lets one user spend another user's state. The fake GitHub answers
// nothing, so an exchange that reached it first would answer 400.
#[tokio::test]
async fn the_exchange_refuses_another_users_state() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    let maintainer = server
        .signup("Maintainer User", "maintainer@example.com")
        .await;
    grant_project_role(
        &server,
        &maintainer,
        project.slug.as_ref(),
        Role::Maintainer,
    );
    let state = state(&server, &leader, &project, at(NOW));

    let response = exchange_request(&server, &maintainer, &state)
        .send()
        .await
        .expect("Request failed");

    assert_refused(response, StatusCode::FORBIDDEN, "another user", &[&state]).await;
}

// Kills an exchange that accepts a state past its ten minutes, reads the system clock, or repeats
// the state in its refusal.
#[tokio::test]
async fn the_exchange_refuses_a_state_past_its_expiry() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(vec![(503, String::new())]).await;
    let fresh_state = state(&server, &leader, &project, at(NOW - TTL));
    let expired_state = state(&server, &leader, &project, at(NOW - TTL - 1));

    let expired = exchange_request(&server, &leader, &expired_state)
        .send()
        .await
        .expect("Request failed");
    // A fresh state reaches GitHub, which is down.
    let fresh = exchange_request(&server, &leader, &fresh_state)
        .send()
        .await
        .expect("Request failed");

    assert_refused(
        expired,
        StatusCode::BAD_REQUEST,
        "not valid",
        &[&expired_state],
    )
    .await;
    assert_refused(
        fresh,
        StatusCode::BAD_REQUEST,
        "GitHub repositories",
        &[&fresh_state],
    )
    .await;
}

// A Developer may edit a project but not manage it, so this kills `Edit` in place of `Manage`
// and any endpoint that skips the role. The fake GitHub answers nothing, so an exchange that
// reached it would answer 400.
#[tokio::test]
async fn a_caller_without_the_role_is_refused_at_each_endpoint() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    let developer = server
        .signup("Developer User", "developer@example.com")
        .await;
    grant_project_role(&server, &developer, project.slug.as_ref(), Role::Developer);
    let developer_grant = grant(
        &server,
        &developer,
        &project,
        at(NOW),
        INSTALLATION,
        REPOSITORY,
    );
    link(
        &server,
        &project,
        &leader,
        &grant(
            &server,
            &leader,
            &project,
            at(NOW),
            INSTALLATION,
            REPOSITORY,
        ),
    )
    .await;

    for response in [
        request(&server, Method::GET, &github_path(&project, ""), &developer),
        request(
            &server,
            Method::DELETE,
            &github_path(&project, ""),
            &developer,
        ),
        request(
            &server,
            Method::GET,
            &github_path(&project, "/urls"),
            &developer,
        ),
        link_request(&server, &project, &developer, &developer_grant),
        exchange_request(
            &server,
            &developer,
            &state(&server, &developer, &project, at(NOW)),
        ),
    ] {
        let response = response.send().await.expect("Request failed");
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    assert!(stored(&server, &project).is_some());
}

// A link opens a lasting channel out of the project, so a browser session links only within 10
// minutes of signing in; an unlink only closes it, so a stale session unlinks.
// Kills a link a stolen stale cookie can make, and an unlink that asks for a fresh sign-in.
#[tokio::test]
async fn a_link_needs_a_fresh_sign_in_and_an_unlink_does_not() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    let stale = server.session_at(&leader, at(NOW - TTL - 1));
    let from_stale = |method| {
        server
            .client
            .request(method, server.api_url(&github_path(&project, "")))
            .header("Cookie", session_cookie(&stale))
            .header("Sec-Fetch-Site", "same-origin")
    };
    let grant = grant(
        &server,
        &leader,
        &project,
        at(NOW),
        INSTALLATION,
        REPOSITORY,
    );

    let response = from_stale(Method::PUT)
        .json(&serde_json::json!({ "grant": grant }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let refusal: serde_json::Value = response.json().await.expect("Invalid body");
    assert_eq!(refusal["error_code"], "fresh_sign_in");
    assert!(stored(&server, &project).is_none());

    link(&server, &project, &leader, &grant).await;
    let response = from_stale(Method::DELETE)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(stored(&server, &project).is_none());
}

// Kills a `PUT` that adds a link beside the old one or keeps the old one, and a `DELETE` that
// leaves the link or fails without one.
#[tokio::test]
async fn a_put_replaces_the_link_and_a_delete_removes_it() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    let maintainer = server
        .signup("Maintainer User", "maintainer@example.com")
        .await;
    grant_project_role(
        &server,
        &maintainer,
        project.slug.as_ref(),
        Role::Maintainer,
    );
    link(
        &server,
        &project,
        &leader,
        &grant(
            &server,
            &leader,
            &project,
            at(NOW),
            INSTALLATION,
            REPOSITORY,
        ),
    )
    .await;

    let replaced = link(
        &server,
        &project,
        &maintainer,
        &grant(&server, &maintainer, &project, at(NOW), INSTALLATION, 4097),
    )
    .await;
    let got: JsonProjectGitHub = ok(request(
        &server,
        Method::GET,
        &github_path(&project, ""),
        &leader,
    ))
    .await;

    assert_eq!(replaced.full_name.to_string(), "octo-cat/repo-4097");
    assert_eq!(replaced.user.uuid, maintainer.uuid);
    let got = got.linked_repository.expect("No link");
    assert_eq!(got.full_name.to_string(), "octo-cat/repo-4097");
    assert_eq!(got.user.uuid, maintainer.uuid);
    assert_eq!(
        u64::from(stored(&server, &project).expect("No link").repository_id),
        4097
    );

    for _ in 0..2 {
        let response = request(&server, Method::DELETE, &github_path(&project, ""), &leader)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    let got: JsonProjectGitHub = ok(request(
        &server,
        Method::GET,
        &github_path(&project, ""),
        &leader,
    ))
    .await;
    assert!(got.linked_repository.is_none());
}

// Kills a `PUT` that leaves a project with no URL without one, overwrites a URL already set, or
// bumps `modified` for a URL it left alone, and a `DELETE` that clears the URL.
#[tokio::test]
async fn a_put_sets_a_missing_project_url_and_a_delete_keeps_it() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let homepage = server
        .create_project(&leader, &org, "Homepage Project")
        .await;
    let set_url = "https://example.com/homepage";
    let mut conn = server.db_conn();
    for (project, url) in [(&project, None), (&homepage, Some(set_url))] {
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set((
                schema::project::url.eq(url),
                schema::project::modified.eq(at(NOW - TTL)),
            ))
            .execute(&mut conn)
            .expect("Failed to reset the project");
    }

    for (project, repository) in [(&project, REPOSITORY), (&homepage, 4097)] {
        link(
            &server,
            project,
            &leader,
            &grant(&server, &leader, project, at(NOW), INSTALLATION, repository),
        )
        .await;
    }

    let github_url = format!("https://github.com/octo-cat/repo-{REPOSITORY}");
    assert_eq!(
        url_and_modified(&server, &project),
        (Some(github_url.clone()), at(NOW))
    );
    assert_eq!(
        url_and_modified(&server, &homepage),
        (Some(set_url.to_owned()), at(NOW - TTL))
    );

    // A second link keeps the URL the first one set.
    link(
        &server,
        &project,
        &leader,
        &grant(&server, &leader, &project, at(NOW), INSTALLATION, 4098),
    )
    .await;
    let response = request(&server, Method::DELETE, &github_path(&project, ""), &leader)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        url_and_modified(&server, &project),
        (Some(github_url), at(NOW))
    );
}

// Kills a `PUT` that skips the grant's project, its expiry, or its user, any of which lets a
// caller link a repository that their own GitHub token never showed they can push to, and a
// refusal that repeats the grant.
#[tokio::test]
async fn a_put_refuses_a_grant_for_another_project_user_or_time() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let other_project = server.create_project(&leader, &org, "Other Project").await;
    let maintainer = server
        .signup("Maintainer User", "maintainer@example.com")
        .await;
    grant_project_role(
        &server,
        &maintainer,
        project.slug.as_ref(),
        Role::Maintainer,
    );

    for (caller, grant, status, message) in [
        (
            &leader,
            grant(
                &server,
                &leader,
                &other_project,
                at(NOW),
                INSTALLATION,
                REPOSITORY,
            ),
            StatusCode::FORBIDDEN,
            "another project",
        ),
        (
            &maintainer,
            grant(
                &server,
                &leader,
                &project,
                at(NOW),
                INSTALLATION,
                REPOSITORY,
            ),
            StatusCode::FORBIDDEN,
            "another user",
        ),
        (
            &leader,
            grant(
                &server,
                &leader,
                &project,
                at(NOW - TTL - 1),
                INSTALLATION,
                REPOSITORY,
            ),
            StatusCode::BAD_REQUEST,
            "not valid",
        ),
        (
            &leader,
            state(&server, &leader, &project, at(NOW))
                .parse()
                .expect("Invalid state"),
            StatusCode::BAD_REQUEST,
            "not valid",
        ),
    ] {
        let response = link_request(&server, &project, caller, &grant)
            .send()
            .await
            .expect("Request failed");
        assert_refused(response, status, message, &[grant.as_ref()]).await;
    }
    assert!(stored(&server, &project).is_none());
    link(
        &server,
        &project,
        &leader,
        &grant(
            &server,
            &leader,
            &project,
            at(NOW - TTL),
            INSTALLATION,
            REPOSITORY,
        ),
    )
    .await;
}

// Kills a server without the app that serves any link endpoint, refuses without naming the token
// that still works, or writes a delivery it cannot verify. The forged token kills a link endpoint
// that authenticates the caller before it looks for the app.
#[tokio::test]
async fn a_server_without_the_app_refuses_links_and_ignores_deliveries() {
    let server = TestServer::new().await;
    server.signup("Admin User", "admin@example.com").await;
    let leader = server.signup("Leader User", "leader@example.com").await;
    let org = server.create_org(&leader, "GitHub Org").await;
    let project = server.create_project(&leader, &org, "GitHub Project").await;
    insert_link(&server, &project, &leader);
    let forger = TestUser {
        uuid: leader.uuid,
        name: leader.name.clone(),
        slug: leader.slug.clone(),
        email: leader.email.clone(),
        token: forged(&leader),
    };

    for response in [&leader, &forger].into_iter().flat_map(|user| {
        [
            request(&server, Method::GET, &github_path(&project, ""), user),
            request(&server, Method::DELETE, &github_path(&project, ""), user),
            request(&server, Method::GET, &github_path(&project, "/urls"), user),
            request(&server, Method::PUT, &github_path(&project, ""), user).json(
                &serde_json::json!({
                    "grant": grant(&server, &leader, &project, at(NOW), INSTALLATION, REPOSITORY),
                }),
            ),
            exchange_request(&server, user, &state(&server, &leader, &project, at(NOW))),
        ]
    }) {
        let response = response.send().await.expect("Request failed");
        assert_refused(response, StatusCode::NOT_FOUND, "has no GitHub App", &[]).await;
    }
    let body = installation_event("deleted", INSTALLATION, None);
    let response = server
        .github_webhook("installation", Some(&github_signature(&body)), &body)
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let link = stored(&server, &project).expect("No link");
    assert_eq!(link.status, LinkedRepositoryStatus::Connected);
}

// Kills a status or a full name served by a server that cannot link, so no surface ever asks for a
// link it cannot make.
#[tokio::test]
async fn a_server_without_the_app_serves_no_link_status() {
    let server = TestServer::new().await;
    server.signup("Admin User", "admin@example.com").await;
    let leader = server.signup("Leader User", "leader@example.com").await;
    let org = server.create_org(&leader, "GitHub Org").await;
    let project = server.create_project(&leader, &org, "GitHub Project").await;
    insert_link(&server, &project, &leader);
    let report = report(&server, &project);

    let views = views(&server, &org, &project, report, &leader).await;

    for (path, json) in views.projects() {
        assert!(json.get("github_link").is_none(), "{path}: {json}");
    }
    for field in ["github_repository", "github_repository_url"] {
        assert!(
            views.console.get(field).is_none(),
            "{field}: {}",
            views.console
        );
    }
}

// Kills a status that ignores the link, calls no link unlinked, or reads a disconnected link as
// connected, on any path that serves the project, and a project or report that carries the
// repository's full name.
#[tokio::test]
async fn every_path_serves_the_project_with_its_link_status() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let report = report(&server, &project);
    // A URL of its own, so a link leaves the repository's name out of the project.
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::url.eq("https://example.com/homepage"))
        .execute(&mut server.db_conn())
        .expect("Failed to set the project URL");

    assert_link_status(
        &server,
        &org,
        &project,
        report,
        &leader,
        GitHubLinkStatus::Unlinked,
    )
    .await;
    link(
        &server,
        &project,
        &leader,
        &grant(
            &server,
            &leader,
            &project,
            at(NOW),
            INSTALLATION,
            REPOSITORY,
        ),
    )
    .await;
    assert_link_status(
        &server,
        &org,
        &project,
        report,
        &leader,
        GitHubLinkStatus::Connected,
    )
    .await;
    let body = installation_event("deleted", INSTALLATION, None);
    let response = server
        .github_webhook("installation", Some(&github_signature(&body)), &body)
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_link_status(
        &server,
        &org,
        &project,
        report,
        &leader,
        GitHubLinkStatus::Disconnected,
    )
    .await;
}

/// Every path serves the project with `expected`, and neither the project nor its report names
/// the repository.
async fn assert_link_status(
    server: &TestServer,
    org: &TestOrg,
    project: &TestProject,
    report: ReportUuid,
    user: &TestUser,
    expected: GitHubLinkStatus,
) {
    let views = views(server, org, project, report, user).await;
    for (path, json) in views.projects() {
        let status: Option<GitHubLinkStatus> = json
            .get("github_link")
            .map(|status| serde_json::from_value(status.clone()).expect("Invalid status"));
        assert_eq!(status, Some(expected), "{path}: {json}");
    }
    for (path, json) in [("project", &views.project), ("report", &views.report)] {
        assert!(!json.to_string().contains("octo-cat"), "{path}: {json}");
    }
}

// Kills a project that a create, an update, or the perf query returns as a server without the
// app would build it.
#[tokio::test]
async fn every_write_and_the_perf_query_return_the_link_status() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let org_slug: &str = org.slug.as_ref();
    let slug: &str = project.slug.as_ref();

    let created: serde_json::Value = ok(request(
        &server,
        Method::POST,
        &format!("/v0/organizations/{org_slug}/projects"),
        &leader,
    )
    .json(&serde_json::json!({ "name": "Created Project" })))
    .await;
    link(
        &server,
        &project,
        &leader,
        &grant(
            &server,
            &leader,
            &project,
            at(NOW),
            INSTALLATION,
            REPOSITORY,
        ),
    )
    .await;
    let updated: serde_json::Value = ok(request(
        &server,
        Method::PATCH,
        &format!("/v0/projects/{slug}"),
        &leader,
    )
    .json(&serde_json::json!({ "name": "Renamed Project" })))
    .await;
    let perf: serde_json::Value = ok(request(
        &server,
        Method::GET,
        &format!(
            "/v0/projects/{slug}/perf?branches={}&testbeds={}&benchmarks={}&measures={}",
            BranchUuid::new(),
            TestbedUuid::new(),
            BenchmarkUuid::new(),
            MeasureUuid::new(),
        ),
        &leader,
    ))
    .await;

    for (path, json, expected) in [
        ("created", &created, "unlinked"),
        ("updated", &updated, "connected"),
        ("perf", &perf["project"], "connected"),
    ] {
        assert_eq!(
            json.get("github_link"),
            Some(&serde_json::json!(expected)),
            "{path}: {json}"
        );
    }
}

// A failed read of the link is the server's fault, so this kills mapping its error to a 404 that
// says the project's link does not exist.
#[tokio::test]
async fn a_failed_link_read_is_a_server_error() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    let slug: &str = project.slug.as_ref();
    diesel::sql_query("DROP TABLE linked_repository")
        .execute(&mut server.db_conn())
        .expect("Failed to drop the link table");

    for path in [format!("/v0/projects/{slug}"), console_path(&project)] {
        let response = request(&server, Method::GET, &path, &leader)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}"
        );
    }
}

// A public project shows its repository to every signed in reader, so this kills a full name
// that needs a role, or that a disconnected link hides, and a private project's bootstrap that
// opens to a reader who is not a member.
#[tokio::test]
async fn the_bootstrap_names_the_repository_to_every_reader() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let private = server
        .create_project(&leader, &org, "Private Project")
        .await;
    let reader = server.signup("Reader User", "reader@example.com").await;
    let full_name = format!("octo-cat/repo-{REPOSITORY}");
    for project in [&project, &private] {
        link(
            &server,
            project,
            &leader,
            &grant(&server, &leader, project, at(NOW), INSTALLATION, REPOSITORY),
        )
        .await;
    }
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(private.uuid)))
        .set(schema::project::visibility.eq(Visibility::Private))
        .execute(&mut server.db_conn())
        .expect("Failed to make the project private");

    let connected = console(&server, &project, &reader).await;
    let body = installation_event("deleted", INSTALLATION, None);
    let response = server
        .github_webhook("installation", Some(&github_signature(&body)), &body)
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let disconnected = console(&server, &project, &reader).await;
    let refused = request(&server, Method::GET, &console_path(&private), &reader)
        .send()
        .await
        .expect("Request failed");

    for json in [&connected, &disconnected] {
        assert_eq!(
            json.get("github_repository").and_then(|name| name.as_str()),
            Some(full_name.as_str()),
            "{json}"
        );
        assert_eq!(
            json.get("github_repository_url")
                .and_then(|url| url.as_str()),
            Some(format!("https://github.com/{full_name}").as_str()),
            "{json}"
        );
    }
    assert_eq!(
        disconnected
            .get("project")
            .and_then(|project| project.get("github_link")),
        Some(&serde_json::json!("disconnected"))
    );
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        console(&server, &private, &leader)
            .await
            .get("github_repository")
            .and_then(|name| name.as_str()),
        Some(full_name.as_str())
    );
}

// Kills a webhook that writes before it checks the signature, accepts a delivery with no
// signature or one by any other secret, or answers a well-signed body it cannot parse with 401.
#[tokio::test]
async fn a_bad_delivery_is_refused_before_any_write() {
    let Setup {
        server,
        log,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    link(
        &server,
        &project,
        &leader,
        &grant(
            &server,
            &leader,
            &project,
            at(NOW),
            INSTALLATION,
            REPOSITORY,
        ),
    )
    .await;
    let body = installation_event("deleted", INSTALLATION, None);
    let forged = github_signature(&installation_event("deleted", 1, None));
    let unparsable = r#"{"action": "deleted"}"#;
    let signed = github_signature(unparsable);

    for (body, signature, status) in [
        (body.as_str(), None, StatusCode::UNAUTHORIZED),
        (
            body.as_str(),
            Some(forged.as_str()),
            StatusCode::UNAUTHORIZED,
        ),
        (body.as_str(), Some("sha256=00"), StatusCode::UNAUTHORIZED),
        (unparsable, Some(signed.as_str()), StatusCode::BAD_REQUEST),
    ] {
        let response = server.github_webhook("installation", signature, body).await;
        assert_eq!(response.status(), status, "{body} {signature:?}");
    }

    let link = stored(&server, &project).expect("No link");
    assert_eq!(link.status, LinkedRepositoryStatus::Connected);
    assert_no_credential(&log, &[]);
}

// Kills each transition: the wrong end state or reason, a transition on any other installation,
// a suspension that overwrites another reason, an uninstall that keeps one, an unsuspend that
// reconnects a link it did not disconnect, needs the repositories named, or ignores the ones it
// names, a reconnect that keeps the old installation or ignores which repositories it names, and
// a replay that changes anything.
#[tokio::test]
async fn each_delivery_moves_every_link_it_names() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    // Two projects may link one repository, and every delivery moves both.
    let twin = server.create_project(&leader, &org, "Twin Project").await;
    for project in [&project, &twin] {
        link(
            &server,
            project,
            &leader,
            &grant(&server, &leader, project, at(NOW), INSTALLATION, REPOSITORY),
        )
        .await;
    }
    let disconnected = |reason| (LinkedRepositoryStatus::Disconnected, Some(reason));
    let connected = (LinkedRepositoryStatus::Connected, None);

    for (event, body, expected, installation) in [
        (
            "installation",
            installation_event("suspend", 1, None),
            connected,
            INSTALLATION,
        ),
        (
            "installation_repositories",
            repositories_event("removed", 1, &[], &[REPOSITORY]),
            connected,
            INSTALLATION,
        ),
        (
            "installation",
            installation_event("suspend", INSTALLATION, None),
            disconnected(LinkedRepositoryReason::Suspended),
            INSTALLATION,
        ),
        (
            "installation",
            installation_event("unsuspend", INSTALLATION, None),
            connected,
            INSTALLATION,
        ),
        (
            "installation_repositories",
            repositories_event("removed", INSTALLATION, &[], &[4097, REPOSITORY]),
            disconnected(LinkedRepositoryReason::Removed),
            INSTALLATION,
        ),
        (
            "installation",
            installation_event("suspend", INSTALLATION, None),
            disconnected(LinkedRepositoryReason::Removed),
            INSTALLATION,
        ),
        (
            "installation",
            installation_event("unsuspend", INSTALLATION, None),
            disconnected(LinkedRepositoryReason::Removed),
            INSTALLATION,
        ),
        (
            "installation",
            installation_event("deleted", INSTALLATION, None),
            disconnected(LinkedRepositoryReason::Uninstalled),
            INSTALLATION,
        ),
        (
            "installation_repositories",
            repositories_event("added", 8192, &[4097, REPOSITORY], &[]),
            connected,
            8192,
        ),
        (
            "installation",
            installation_event("suspend", 8192, None),
            disconnected(LinkedRepositoryReason::Suspended),
            8192,
        ),
        (
            "installation",
            installation_event("unsuspend", 1, None),
            disconnected(LinkedRepositoryReason::Suspended),
            8192,
        ),
        (
            "installation",
            installation_event("deleted", 8192, Some(&[REPOSITORY])),
            disconnected(LinkedRepositoryReason::Uninstalled),
            8192,
        ),
        (
            "installation",
            installation_event("unsuspend", 8192, None),
            disconnected(LinkedRepositoryReason::Uninstalled),
            8192,
        ),
        (
            "installation",
            installation_event("created", 9999, Some(&[4097])),
            disconnected(LinkedRepositoryReason::Uninstalled),
            8192,
        ),
        (
            "installation",
            installation_event("created", 9999, Some(&[4097, REPOSITORY])),
            connected,
            9999,
        ),
        (
            "installation",
            installation_event("new_permissions_accepted", 9999, None),
            connected,
            9999,
        ),
        (
            "ping",
            r#"{"zen": "Design for failure."}"#.to_owned(),
            connected,
            9999,
        ),
        (
            "installation_repositories",
            repositories_event("removed", 9999, &[], &[REPOSITORY]),
            disconnected(LinkedRepositoryReason::Removed),
            9999,
        ),
        (
            "installation",
            installation_event("unsuspend", 9999, Some(&[REPOSITORY])),
            connected,
            9999,
        ),
    ] {
        // GitHub may deliver twice, and the second must change nothing.
        for _ in 0..2 {
            let response = server
                .github_webhook(event, Some(&github_signature(&body)), &body)
                .await;
            assert_eq!(response.status(), StatusCode::ACCEPTED, "{body}");
            for project in [&project, &twin] {
                let link = stored(&server, project).expect("No link");
                assert_eq!((link.status, link.reason), expected, "{body}");
                assert_eq!(u64::from(link.installation_id), installation, "{body}");
            }
        }
    }
}

// A repository moves to another installation with an `added` there and a `removed` here, which
// GitHub may deliver in either order. Kills a reconnect that skips a link still connected.
#[tokio::test]
async fn a_repository_added_elsewhere_before_its_removal_stays_connected() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    link(
        &server,
        &project,
        &leader,
        &grant(
            &server,
            &leader,
            &project,
            at(NOW),
            INSTALLATION,
            REPOSITORY,
        ),
    )
    .await;

    for body in [
        repositories_event("added", 8192, &[REPOSITORY], &[]),
        repositories_event("removed", INSTALLATION, &[], &[REPOSITORY]),
    ] {
        let response = server
            .github_webhook(
                "installation_repositories",
                Some(&github_signature(&body)),
                &body,
            )
            .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED, "{body}");
    }

    let link = stored(&server, &project).expect("No link");
    assert_eq!(
        (link.status, link.reason),
        (LinkedRepositoryStatus::Connected, None)
    );
    assert_eq!(u64::from(link.installation_id), 8192);
}

// Two projects link two repositories in one installation, so this kills a removal that
// disconnects every link on the installation, and a lookup, a lookup for the mint, or an unlink
// that reaches another project's link.
#[tokio::test]
async fn each_project_keeps_its_own_link_in_a_shared_installation() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let other = server.create_project(&leader, &org, "Other Project").await;
    for (project, repository) in [(&project, REPOSITORY), (&other, 4097)] {
        link(
            &server,
            project,
            &leader,
            &grant(&server, &leader, project, at(NOW), INSTALLATION, repository),
        )
        .await;
    }
    let body = repositories_event("removed", INSTALLATION, &[], &[REPOSITORY]);

    let response = server
        .github_webhook(
            "installation_repositories",
            Some(&github_signature(&body)),
            &body,
        )
        .await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let mut conn = server.db_conn();
    for (project, repository, connected) in
        [(&project, REPOSITORY, None), (&other, 4097, Some(4097))]
    {
        let got: JsonProjectGitHub = ok(request(
            &server,
            Method::GET,
            &github_path(project, ""),
            &leader,
        ))
        .await;
        let project_id = stored(&server, project).expect("No link").project_id;
        let mint = QueryLinkedRepository::get_connected(&mut conn, project_id)
            .expect("Failed to read the link");

        assert_eq!(
            got.linked_repository
                .expect("No link")
                .full_name
                .to_string(),
            format!("octo-cat/repo-{repository}")
        );
        assert_eq!(mint.map(|link| u64::from(link.repository_id)), connected);
    }

    let response = request(&server, Method::DELETE, &github_path(&project, ""), &leader)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(stored(&server, &project).is_none());
    assert!(stored(&server, &other).is_some());
}

// Kills a trip that forgets or makes up that it started at the setup page, an install page and an
// authorize page that disagree on it, and a grant from such a trip that links nothing.
#[tokio::test]
async fn a_trip_from_the_setup_page_says_so_when_it_returns() {
    let trips = [("", false), ("?setup=false", false), ("?setup=true", true)];
    let answers = trips.iter().flat_map(|_| {
        [
            exchanged(),
            installations(&[(INSTALLATION, APPROVED)]),
            repositories(&[(REPOSITORY, true)]),
        ]
    });
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(answers.collect()).await;

    for (trip, is_setup) in trips {
        let urls: JsonGitHubLinkUrls = ok(request(
            &server,
            Method::GET,
            &github_path(&project, &format!("/urls{trip}")),
            &leader,
        ))
        .await;
        let state = query(&urls.authorize, "state");
        assert_eq!(query(&urls.install, "state"), state, "{trip}");
        let exchange: serde_json::Value = ok(exchange_request(&server, &leader, &state)).await;
        assert_eq!(
            exchange.get("setup"),
            Some(&serde_json::json!(is_setup)),
            "{trip}"
        );
        let grant = exchange
            .pointer("/repositories/0/grant")
            .and_then(|grant| grant.as_str())
            .expect("No grant")
            .parse()
            .expect("Invalid grant");
        let linked = link(&server, &project, &leader, &grant).await;
        assert_eq!(linked.status, LinkedRepositoryStatus::Connected, "{trip}");
    }
}

// Kills a request that an API key can make, or a user who cannot manage the project, or one with a
// state of somebody else, of another project, past its ten minutes, or that is none, and a refusal
// that writes or that repeats the state. Kills one that a Maintainer cannot make, that keeps what
// GitHub said before it, or that changes another project's setup, and one for a project that nobody
// set up.
#[tokio::test]
async fn an_install_request_needs_a_session_and_a_manager_of_the_project() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let other = server.create_project(&leader, &org, "Other Project").await;
    let bare = server.create_project(&leader, &org, "Bare Project").await;
    let developer = server
        .signup("Developer User", "developer@example.com")
        .await;
    let maintainer = server
        .signup("Maintainer User", "maintainer@example.com")
        .await;
    grant_project_role(&server, &developer, project.slug.as_ref(), Role::Developer);
    grant_project_role(
        &server,
        &maintainer,
        project.slug.as_ref(),
        Role::Maintainer,
    );
    let before = |project| QueryProjectSetup {
        install_requested: Some(at(NOW - DAY)),
        installed: Some(at(NOW - DAY + 1)),
        ..approval(&server, project, &leader)
    };
    for project in [&project, &other] {
        write_setup(&server, &before(project));
    }
    let started = |user, project| state(&server, user, project, at(NOW));
    let own = started(&leader, &project);

    let by_key = request(
        &server,
        Method::POST,
        &install_request_path(&project),
        &leader,
    )
    .json(&serde_json::json!({ "state": own }));
    let by_session = |user, project, state: &str| install_request(&server, project, user, state);
    let grant = grant(
        &server,
        &leader,
        &project,
        at(NOW),
        INSTALLATION,
        REPOSITORY,
    );
    for (case, request, status, code) in [
        (
            "an API key",
            by_key,
            StatusCode::FORBIDDEN,
            "session_required",
        ),
        (
            "a Developer",
            by_session(&developer, &project, &started(&developer, &project)),
            StatusCode::FORBIDDEN,
            "permission_denied",
        ),
        (
            "a state of somebody else",
            by_session(&maintainer, &project, &own),
            StatusCode::FORBIDDEN,
            "github_grant_mismatch",
        ),
        (
            "a state of another project",
            by_session(&leader, &project, &started(&leader, &other)),
            StatusCode::FORBIDDEN,
            "github_grant_mismatch",
        ),
        (
            "an old state",
            by_session(
                &leader,
                &project,
                &state(&server, &leader, &project, at(NOW - TTL - 1)),
            ),
            StatusCode::BAD_REQUEST,
            "github_grant_invalid",
        ),
        (
            "a grant",
            by_session(&leader, &project, grant.as_ref()),
            StatusCode::BAD_REQUEST,
            "github_grant_invalid",
        ),
        (
            "no setup",
            by_session(&leader, &bare, &started(&leader, &bare)),
            StatusCode::NOT_FOUND,
            "project_setup_not_found",
        ),
    ] {
        let response = request.send().await.expect("Request failed");
        let actual = response.status();
        let text = response.text().await.expect("Failed to read the body");
        let refusal: serde_json::Value = serde_json::from_str(&text).expect("Invalid body");
        assert_eq!(actual, status, "{case}: {text}");
        assert_eq!(refusal["error_code"], code, "{case}: {text}");
        assert!(!text.contains(&own), "{case}: {text}");
        assert_eq!(stored_setup(&server, &project), Some(before(&project)));
    }
    assert_eq!(stored_setup(&server, &bare), None);

    for user in [&leader, &maintainer] {
        write_setup(&server, &before(&project));
        accepted(by_session(user, &project, &started(user, &project))).await;
        assert_eq!(
            stored_setup(&server, &project),
            Some(QueryProjectSetup {
                install_requested: Some(at(NOW)),
                installed: None,
                modified: at(NOW),
                ..before(&project)
            })
        );
    }
    assert_eq!(stored_setup(&server, &other), Some(before(&other)));
}

// Kills a request that erases what GitHub said since the trip started: a return page that sends it
// again after the delivery, and an administrator who was faster than the return. Kills one that
// keeps what GitHub said before the trip, and one that keeps it from the same second only.
#[tokio::test]
async fn an_install_request_keeps_what_github_said_since_the_trip_started() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let waiting = Waiting {
        repository_id: Some(REPOSITORY),
        has_no_request: true,
        ..Waiting::default()
    };
    let written = wait_for_administrator(&server, &project, &leader, waiting);
    let started = state(&server, &leader, &project, at(NOW - 2));
    let request = || accepted(install_request(&server, &project, &leader, &started));
    let body = installation_event("created", INSTALLATION, Some(&[REPOSITORY]));
    let expected = QueryProjectSetup {
        install_requested: Some(at(NOW)),
        installed: Some(at(NOW)),
        modified: at(NOW),
        ..written.clone()
    };

    request().await;
    deliver(&server, "installation", &body).await;
    request().await;
    assert_eq!(stored_setup(&server, &project), Some(expected.clone()));

    write_setup(&server, &written);
    deliver(&server, "installation", &body).await;
    request().await;
    assert_eq!(stored_setup(&server, &project), Some(expected.clone()));

    let other = server.create_project(&leader, &org, "Other Project").await;
    for (installed, stays) in [(NOW - 3, false), (NOW - 2, true), (NOW - 1, true)] {
        write_setup(
            &server,
            &QueryProjectSetup {
                installed: Some(at(installed)),
                ..approval(&server, &other, &leader)
            },
        );
        let started = state(&server, &leader, &other, at(NOW - 2));
        accepted(install_request(&server, &other, &leader, &started)).await;
        let stored = stored_setup(&server, &other).and_then(|setup| setup.installed);
        assert_eq!(stored, stays.then(|| at(installed)), "{installed}");
    }
}

/// What a project has beside its setup, which waits for an administrator.
#[derive(Debug, Clone, Copy, Default)]
struct Waiting {
    /// The ID of its repository, if anyone knows it.
    repository_id: Option<u64>,
    link: Option<LinkedRepositoryStatus>,
    has_no_request: bool,
    is_marked: bool,
}

// One delivery names the repository of every project here. Kills a mark by the repository's name, a
// mark of a setup whose project has a link, one of another repository, and one that a second
// delivery moves.
// Kills a setup that is not marked before its request arrives, one that is marked only while its
// project has CI access, and a webhook that makes a link.
#[tokio::test]
async fn a_delivery_marks_each_setup_that_waits_for_its_repository() {
    let Setup {
        server,
        leader,
        org,
        ..
    } = setup(Vec::new()).await;
    let known = Waiting {
        repository_id: Some(REPOSITORY),
        ..Waiting::default()
    };
    let marked = at(NOW);
    let cases = [
        ("Known", known, Some(marked)),
        (
            "Marked",
            Waiting {
                is_marked: true,
                ..known
            },
            Some(at(NOW - 1)),
        ),
        (
            "No request",
            Waiting {
                has_no_request: true,
                ..known
            },
            Some(marked),
        ),
        // Its name is the one in the delivery
        ("No ID", Waiting::default(), None),
        (
            "Another repository",
            Waiting {
                repository_id: Some(4097),
                ..known
            },
            None,
        ),
        (
            "Connected",
            Waiting {
                link: Some(LinkedRepositoryStatus::Connected),
                ..known
            },
            None,
        ),
        (
            "Disconnected",
            Waiting {
                link: Some(LinkedRepositoryStatus::Disconnected),
                ..known
            },
            None,
        ),
    ];
    let mut projects = Vec::new();
    for (name, waiting, installed) in cases {
        let project = server.create_project(&leader, &org, name).await;
        let written = wait_for_administrator(&server, &project, &leader, waiting);
        let modified = if installed == Some(marked) {
            marked
        } else {
            written.modified
        };
        let expected = QueryProjectSetup {
            installed,
            modified,
            ..written
        };
        projects.push((name, project, waiting.link, expected));
    }

    // More repositories than one query takes, the one that matters last
    let many: Vec<u64> = (10_000..11_024).chain([REPOSITORY]).collect();
    for body in [
        repositories_event("added", 8192, &many, &[]),
        repositories_event("added", 8192, &[REPOSITORY], &[]),
    ] {
        deliver(&server, "installation_repositories", &body).await;
        for (name, project, link, expected) in &projects {
            assert_eq!(
                stored_setup(&server, project).as_ref(),
                Some(expected),
                "{name}"
            );
            assert_eq!(stored(&server, project).is_some(), link.is_some(), "{name}");
        }
    }
}

// Kills a mark that knows the repositories of github.com alone.
#[tokio::test]
async fn a_delivery_of_github_enterprise_server_marks_a_setup() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup_enterprise(Vec::new()).await;
    let waiting = Waiting {
        repository_id: Some(REPOSITORY),
        ..Waiting::default()
    };
    wait_for_administrator(&server, &project, &leader, waiting);

    let body = installation_event("created", INSTALLATION, Some(&[REPOSITORY]));
    deliver(&server, "installation", &body).await;

    let installed = stored_setup(&server, &project).and_then(|setup| setup.installed);
    assert_eq!(installed, Some(at(NOW)));
}

// Kills a mark that outlives the app's hold on the repository, and one that ends with a delivery
// that says nothing of the repository. Kills an end that also ends the wait for the administrator,
// and one that writes to a setup with no mark.
#[tokio::test]
async fn a_delivery_that_takes_the_repository_away_ends_the_mark() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    let marked = Waiting {
        repository_id: Some(REPOSITORY),
        is_marked: true,
        ..Waiting::default()
    };
    let written = wait_for_administrator(&server, &project, &leader, marked);
    let ended = QueryProjectSetup {
        installed: None,
        modified: at(NOW),
        ..written.clone()
    };
    let unmarked = QueryProjectSetup {
        installed: None,
        ..written.clone()
    };
    let installation = |action, repositories: Option<&[u64]>| {
        let body = installation_event(action, INSTALLATION, repositories);
        ("installation", body)
    };
    let removed = |removed: &[u64]| {
        let body = repositories_event("removed", INSTALLATION, &[], removed);
        ("installation_repositories", body)
    };

    for ((event, body), is_ended) in [
        (installation("deleted", Some(&[4097, REPOSITORY])), true),
        (installation("suspend", Some(&[4097, REPOSITORY])), true),
        (removed(&[4097, REPOSITORY]), true),
        (installation("deleted", Some(&[4097])), false),
        (installation("deleted", None), false),
        (installation("suspend", Some(&[4097])), false),
        (removed(&[4097]), false),
    ] {
        write_setup(&server, &written);
        deliver(&server, event, &body).await;
        let expected = if is_ended { &ended } else { &written };
        assert_eq!(
            stored_setup(&server, &project).as_ref(),
            Some(expected),
            "{body}"
        );

        write_setup(&server, &unmarked);
        deliver(&server, event, &body).await;
        let stored = stored_setup(&server, &project);
        assert_eq!(stored.as_ref(), Some(&unmarked), "with no mark: {body}");
    }
}

// Kills a link that leaves the wait for the app behind, so that an unlink brings it back, and one
// that ends the wait of another project.
#[tokio::test]
async fn a_link_ends_the_wait_for_the_app() {
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(Vec::new()).await;
    let other = server.create_project(&leader, &org, "Other Project").await;
    let link_it = || async {
        let grant = grant(
            &server,
            &leader,
            &project,
            at(NOW),
            INSTALLATION,
            REPOSITORY,
        );
        link(&server, &project, &leader, &grant).await;
    };
    let requested = Some(at(NOW - 2));
    let installed = Some(at(NOW - 1));
    let waits = |project, install_requested, installed| QueryProjectSetup {
        install_requested,
        installed,
        ..approval(&server, project, &leader)
    };
    write_setup(&server, &waits(&other, requested, installed));

    for (install_requested, installed) in
        [(requested, None), (None, installed), (requested, installed)]
    {
        write_setup(&server, &waits(&project, install_requested, installed));
        link_it().await;
        let linked = QueryProjectSetup {
            repository_id: Some(REPOSITORY.try_into().expect("Invalid repository")),
            modified: at(NOW),
            ..waits(&project, None, None)
        };
        assert_eq!(stored_setup(&server, &project), Some(linked.clone()));
        let unlinked = request(&server, Method::DELETE, &github_path(&project, ""), &leader)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(unlinked.status(), StatusCode::NO_CONTENT);
        // The app held the repository of the link
        let unlinked = QueryProjectSetup {
            installed: Some(at(NOW)),
            ..linked
        };
        assert_eq!(stored_setup(&server, &project), Some(unlinked));
    }
    assert_eq!(
        stored_setup(&server, &other),
        Some(waits(&other, requested, installed))
    );
}

// Kills a delivery that says an installation holds the repository and marks nothing, and one that
// marks although it says that none does, or names other repositories or none.
#[tokio::test]
async fn only_a_delivery_that_brings_the_repository_marks_a_setup() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    let waiting = Waiting {
        repository_id: Some(REPOSITORY),
        ..Waiting::default()
    };
    let written = wait_for_administrator(&server, &project, &leader, waiting);
    let repository = Some([REPOSITORY].as_slice());

    for (event, body, is_marked) in [
        (
            "installation",
            installation_event("created", INSTALLATION, repository),
            true,
        ),
        (
            "installation",
            installation_event("unsuspend", INSTALLATION, repository),
            true,
        ),
        (
            "installation_repositories",
            repositories_event("added", INSTALLATION, &[REPOSITORY], &[]),
            true,
        ),
        (
            "installation",
            installation_event("created", INSTALLATION, Some(&[4097])),
            false,
        ),
        (
            "installation",
            installation_event("created", INSTALLATION, None),
            false,
        ),
        (
            "installation",
            installation_event("suspend", INSTALLATION, repository),
            false,
        ),
        (
            "installation",
            installation_event("deleted", INSTALLATION, repository),
            false,
        ),
        (
            "installation_repositories",
            repositories_event("removed", INSTALLATION, &[], &[REPOSITORY]),
            false,
        ),
    ] {
        write_setup(&server, &written);
        deliver(&server, event, &body).await;
        let installed = stored_setup(&server, &project).and_then(|setup| setup.installed);
        assert_eq!(installed, is_marked.then(|| at(NOW)), "{body}");
        assert!(stored(&server, &project).is_none(), "{body}");
    }
}

// Nobody knew the ID of the private repository, so no delivery can find its setup.
// Kills a link that needs the mark, and one that leaves the setup waiting for an administrator.
#[tokio::test]
async fn a_setup_with_no_id_links_without_the_mark() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(vec![
        exchanged(),
        installations(&[(INSTALLATION, APPROVED)]),
        repositories(&[(REPOSITORY, true)]),
    ])
    .await;
    write_setup(&server, &approval(&server, &project, &leader));
    let state = state(&server, &leader, &project, at(NOW));
    accepted(install_request(&server, &project, &leader, &state)).await;
    let body = installation_event("created", INSTALLATION, Some(&[REPOSITORY]));
    deliver(&server, "installation", &body).await;
    let waiting = stored_setup(&server, &project).expect("No setup");
    assert_eq!(
        (waiting.install_requested, waiting.installed),
        (Some(at(NOW)), None)
    );

    let exchange: JsonGitHubRepositories = ok(exchange_request(&server, &leader, &state)).await;
    let grant = exchange
        .repositories
        .first()
        .and_then(|repository| repository.grant.clone())
        .expect("No grant");
    let linked = link(&server, &project, &leader, &grant).await;

    assert_eq!(linked.status, LinkedRepositoryStatus::Connected);
    let linked = QueryProjectSetup {
        repository_id: Some(REPOSITORY.try_into().expect("Invalid repository")),
        install_requested: None,
        ..waiting
    };
    assert_eq!(stored_setup(&server, &project), Some(linked));
}

// The mint holds the link it read while GitHub answers, so this kills a write-back of the full name
// or a disconnect that lands on a link replaced since, on another installation or with another
// repository, a disconnect that overwrites another reason, a lookup that hands the mint a
// disconnected link, and a `GET` that hides a disconnected link or its reason.
#[tokio::test]
async fn the_mint_hooks_touch_only_the_link_they_read() {
    let Setup {
        server,
        leader,
        project,
        ..
    } = setup(Vec::new()).await;
    let mut conn = server.db_conn();
    let project_id = schema::project::table
        .filter(schema::project::uuid.eq(project.uuid))
        .select(schema::project::id)
        .first(&mut conn)
        .expect("No project");
    let renamed = "octo-cat/renamed".parse().expect("Invalid name");
    link(
        &server,
        &project,
        &leader,
        &grant(
            &server,
            &leader,
            &project,
            at(NOW),
            INSTALLATION,
            REPOSITORY,
        ),
    )
    .await;
    let read = QueryLinkedRepository::get_connected(&mut conn, project_id)
        .expect("Failed to read the link")
        .expect("No connected link");

    // Each replacement differs from the read in one key only.
    for (installation, repository) in [(8192, REPOSITORY), (INSTALLATION, 4097)] {
        link(
            &server,
            &project,
            &leader,
            &grant(
                &server,
                &leader,
                &project,
                at(NOW),
                installation,
                repository,
            ),
        )
        .await;

        assert!(
            !read
                .write_full_name(&mut conn, server.context().github_actions.host(), &renamed)
                .expect("Failed to write"),
            "{installation} {repository}"
        );
        assert!(
            !read
                .disconnect(&mut conn, LinkedRepositoryReason::Removed, at(NOW))
                .expect("Failed to write"),
            "{installation} {repository}"
        );
    }
    let replaced = stored(&server, &project).expect("No link");
    assert_eq!(replaced.full_name.to_string(), "octo-cat/repo-4097");
    assert_eq!(replaced.status, LinkedRepositoryStatus::Connected);

    assert!(
        replaced
            .write_full_name(&mut conn, server.context().github_actions.host(), &renamed)
            .expect("Failed to write")
    );
    assert!(
        replaced
            .disconnect(&mut conn, LinkedRepositoryReason::Uninstalled, at(NOW))
            .expect("Failed to write")
    );
    assert!(
        !replaced
            .disconnect(&mut conn, LinkedRepositoryReason::Removed, at(NOW))
            .expect("Failed to write")
    );
    let disconnected = stored(&server, &project).expect("No link");
    assert_eq!(disconnected.full_name, renamed);
    assert_eq!(
        (disconnected.status, disconnected.reason),
        (
            LinkedRepositoryStatus::Disconnected,
            Some(LinkedRepositoryReason::Uninstalled)
        )
    );
    assert!(
        QueryLinkedRepository::get_connected(&mut conn, project_id)
            .expect("Failed to read the link")
            .is_none()
    );
    let got: JsonProjectGitHub = ok(request(
        &server,
        Method::GET,
        &github_path(&project, ""),
        &leader,
    ))
    .await;
    let got = got.linked_repository.expect("No link");
    assert_eq!(
        (got.status, got.reason),
        (
            LinkedRepositoryStatus::Disconnected,
            Some(LinkedRepositoryReason::Uninstalled)
        )
    );
}

/// A request from `user`.
fn request(
    server: &TestServer,
    method: Method,
    path: &str,
    user: &TestUser,
) -> reqwest::RequestBuilder {
    server.client.request(method, server.api_url(path)).header(
        bencher_json::AUTHORIZATION,
        bencher_json::bearer_header(&user.token),
    )
}

/// The user's key with its last character changed: it parses, and it never authenticates.
fn forged(user: &TestUser) -> String {
    let (key, last) = user.token.split_at(user.token.len() - 1);
    let other = if last == "A" { "B" } else { "A" };
    format!("{key}{other}")
}

/// A link from the console, in a session `user` signed in to now, as a link needs.
fn link_request(
    server: &TestServer,
    project: &TestProject,
    user: &TestUser,
    grant: &Jwt,
) -> reqwest::RequestBuilder {
    server
        .client
        .request(Method::PUT, server.api_url(&github_path(project, "")))
        .headers(server.fresh_session(user))
        .json(&serde_json::json!({ "grant": grant }))
}

fn exchange_request(server: &TestServer, user: &TestUser, state: &str) -> reqwest::RequestBuilder {
    request(server, Method::POST, "/v0/github/exchange", user)
        .json(&serde_json::json!({ "code": CODE, "state": state }))
}

async fn link(
    server: &TestServer,
    project: &TestProject,
    user: &TestUser,
    grant: &Jwt,
) -> JsonLinkedRepository {
    ok(link_request(server, project, user, grant)).await
}

/// Which repository of [`LISTED`] a project of [`what_a_link_to_each_repository_would_do`] has.
#[derive(Debug, Clone, Copy)]
enum Held {
    Nothing,
    Link(u64),
    Access(u64),
}

/// The repositories that GitHub offers: the setup's own, the holder while that one waits, and a
/// third.
const LISTED: [u64; 3] = [REPOSITORY, 4097, 4098];

// Kills a page that links another repository than the setup's own with no question, one that asks
// for the own one or for the holder, a link that the server would refuse and that the page offers,
// a rename that hides the own one, and a new repository that takes its place by its old name.
#[tokio::test]
async fn what_a_link_to_each_repository_would_do() {
    use Held::{Access, Link, Nothing};
    use SetupLink::{Change, Own, Refused};

    let [own, holder, _] = LISTED;
    let own_url = format!("https://github.com/octo-cat/repo-{own}");
    let holder_url = format!("https://github.com/octo-cat/repo-{holder}");
    let changes = [Some(Own), Some(Change), Some(Change)];
    let cases = [
        (None, None, false, Nothing, [None; 3]),
        (
            None,
            None,
            false,
            Access(own),
            [None, Some(Refused), Some(Refused)],
        ),
        (Some(&own_url), None, false, Nothing, changes),
        // The approval has the name that the repository of another ID has now
        (Some(&holder_url), Some(own), false, Nothing, changes),
        (Some(&own_url), Some(own), false, Link(own), changes),
        (
            Some(&own_url),
            Some(own),
            false,
            Access(own),
            [Some(Own), Some(Refused), Some(Refused)],
        ),
        (
            Some(&holder_url),
            Some(holder),
            true,
            Link(holder),
            [Some(Change), None, Some(Change)],
        ),
        (
            Some(&holder_url),
            Some(holder),
            true,
            Access(holder),
            [Some(Refused), None, Some(Refused)],
        ),
        (
            Some(&"https://gitlab.com/octo-cat/repo-4096".to_owned()),
            None,
            false,
            Nothing,
            [None; 3],
        ),
    ];
    let answers = (0..=cases.len()).flat_map(|_| {
        [
            exchanged(),
            installations(&[(INSTALLATION, APPROVED)]),
            repositories(&LISTED.map(|id| (id, true))),
        ]
    });
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = setup(answers.collect()).await;
    let links = async |project: &TestProject| {
        let state = state(&server, &leader, project, at(NOW));
        let exchange: JsonGitHubRepositories = ok(exchange_request(&server, &leader, &state)).await;
        exchange
            .repositories
            .iter()
            .map(|repository| repository.link)
            .collect::<Vec<_>>()
    };

    for (index, (repository, repository_id, waits, held, expected)) in cases.into_iter().enumerate()
    {
        let project = server
            .create_project(&leader, &org, &format!("Links {index}"))
            .await;
        if let Some(repository) = repository {
            let approval = setup_approval(&server, &project, &leader, Some(repository));
            let wanted = SetupWanted {
                repository: own_url.parse().expect("Invalid repository"),
                repository_id: Some(own.try_into().expect("Invalid ID")),
                owner_id: Some(1u64.try_into().expect("Invalid ID")),
                default_branch: None,
                directory: None,
                push: None,
            };
            QueryProjectSetup {
                repository_id: repository_id.map(|id| id.try_into().expect("Invalid ID")),
                wanted: waits.then_some(StoredJson(wanted)),
                ..approval
            }
            .replace(&mut server.db_conn())
            .expect("Failed to write the setup");
        }
        hold(&server, &leader, &project, held);
        assert_eq!(links(&project).await, expected, "{repository:?} {held:?}");
    }

    // A checkout with no remote takes the first repository that is linked
    setup_approval(&server, &project, &leader, None)
        .replace(&mut server.db_conn())
        .expect("Failed to write the setup");
    assert_eq!(links(&project).await, [None; 3], "no repository");
}

fn hold(server: &TestServer, leader: &TestUser, project: &TestProject, held: Held) {
    let repository = match held {
        Held::Nothing => return,
        Held::Link(repository) => {
            let name = format!("octo-cat/repo-{repository}");
            server.link_repository(project, leader, INSTALLATION, repository, &name);
            return;
        },
        Held::Access(repository) => repository,
    };
    let conn = &mut server.db_conn();
    let grant = CiGrant {
        user_id: schema::user::table
            .filter(schema::user::uuid.eq(leader.uuid))
            .select(schema::user::id)
            .first(conn)
            .expect("No user"),
        issuer: server.context().github_actions.issuer().clone(),
        repository_id: repository.try_into().expect("Invalid ID"),
        owner_id: 1u64.try_into().expect("Invalid ID"),
        full_name: format!("octo-cat/repo-{repository}")
            .parse()
            .expect("Invalid name"),
    };
    let project_id = project_id(server, project);
    diesel::insert_into(schema::ci_access::table)
        .values(InsertCiAccess::new(project_id, grant, None, at(NOW)))
        .execute(conn)
        .expect("Failed to insert the access");
}

/// The body of a successful response.
async fn ok<T>(request: reqwest::RequestBuilder) -> T
where
    T: serde::de::DeserializeOwned,
{
    let response = request.send().await.expect("Request failed");
    let status = response.status();
    let text = response.text().await.expect("Failed to read the body");
    assert!(status.is_success(), "{status}: {text}");
    serde_json::from_str(&text).expect("Failed to parse the body")
}

/// The refusal names why, and repeats none of the `credentials` the request carried.
async fn assert_refused(
    response: reqwest::Response,
    status: StatusCode,
    message: &str,
    credentials: &[&str],
) {
    let actual = response.status();
    let text = response.text().await.expect("Failed to read the body");
    assert_eq!(actual, status, "{text}");
    assert!(text.contains(message), "{message} not in {text}");
    for credential in [CODE, USER_TOKEN].iter().chain(credentials) {
        assert!(!text.contains(credential), "{credential} in {text}");
    }
}

/// The project as each path that serves it serves it to `user`.
struct Views {
    project: serde_json::Value,
    listed: serde_json::Value,
    report: serde_json::Value,
    reports: serde_json::Value,
    console: serde_json::Value,
}

impl Views {
    /// The project JSON from each path, by the path's name.
    fn projects(&self) -> [(&'static str, &serde_json::Value); 5] {
        [
            ("project", &self.project),
            ("listed", &self.listed),
            ("report", report_project(&self.report)),
            ("reports", report_project(&self.reports)),
            ("console", console_project(&self.console)),
        ]
    }
}

/// The project on its own, in its organization's list, in `report` on its own and in the
/// project's list, and in the console bootstrap.
async fn views(
    server: &TestServer,
    org: &TestOrg,
    project: &TestProject,
    report: ReportUuid,
    user: &TestUser,
) -> Views {
    let slug: &str = project.slug.as_ref();
    let org_slug: &str = org.slug.as_ref();
    let listed: Vec<serde_json::Value> = ok(request(
        server,
        Method::GET,
        &format!("/v0/organizations/{org_slug}/projects"),
        user,
    ))
    .await;
    let listed = listed
        .into_iter()
        .find(|json| json.get("uuid") == Some(&serde_json::json!(project.uuid)))
        .expect("Project not listed");
    let reports: Vec<serde_json::Value> = ok(request(
        server,
        Method::GET,
        &format!("/v0/projects/{slug}/reports"),
        user,
    ))
    .await;
    let reports = reports
        .into_iter()
        .find(|json| json.get("uuid") == Some(&serde_json::json!(report)))
        .expect("Report not listed");
    Views {
        project: ok(request(
            server,
            Method::GET,
            &format!("/v0/projects/{slug}"),
            user,
        ))
        .await,
        listed,
        report: ok(request(
            server,
            Method::GET,
            &format!("/v0/projects/{slug}/reports/{report}"),
            user,
        ))
        .await,
        reports,
        console: console(server, project, user).await,
    }
}

async fn console(server: &TestServer, project: &TestProject, user: &TestUser) -> serde_json::Value {
    ok(request(server, Method::GET, &console_path(project), user)).await
}

/// A report on `project`, written straight to the database.
fn report(server: &TestServer, project: &TestProject) -> ReportUuid {
    let report_id = create_test_report(server, get_project_id(server, project.slug.as_ref()));
    schema::report::table
        .filter(schema::report::id.eq(report_id))
        .select(schema::report::uuid)
        .first(&mut server.db_conn())
        .expect("No report")
}

fn console_path(project: &TestProject) -> String {
    let project: &str = project.slug.as_ref();
    format!("/v0/console/projects/{project}")
}

fn report_project(report: &serde_json::Value) -> &serde_json::Value {
    report.get("project").expect("No project in the report")
}

fn console_project(console: &serde_json::Value) -> &serde_json::Value {
    console.get("project").expect("No project in the bootstrap")
}

/// The project's URL and when it was last modified, as stored.
fn url_and_modified(server: &TestServer, project: &TestProject) -> (Option<String>, DateTime) {
    schema::project::table
        .filter(schema::project::uuid.eq(project.uuid))
        .select((schema::project::url, schema::project::modified))
        .first(&mut server.db_conn())
        .expect("No project")
}

fn github_path(project: &TestProject, rest: &str) -> String {
    let project: &str = project.slug.as_ref();
    format!("/v0/projects/{project}/github{rest}")
}

fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).expect("Invalid timestamp")
}

fn query(url: &url::Url, key: &str) -> String {
    url.query_pairs()
        .find_map(|(k, v)| (k == key).then(|| v.into_owned()))
        .expect("No such query pair")
}

/// A state that `user` started for `project` at `issued`.
fn state(server: &TestServer, user: &TestUser, project: &TestProject, issued: DateTime) -> String {
    server
        .token_key()
        .new_github_state(issued, 10 * 60, user.uuid, project.uuid, false)
        .expect("Failed to create a state")
        .into()
}

/// A grant that `user` got for `project` at `issued`, for a repository in an installation.
fn grant(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    issued: DateTime,
    installation: u64,
    repository: u64,
) -> Jwt {
    let key = server.token_key();
    let state = key
        .validate_github_state(
            &state(server, user, project, issued)
                .parse()
                .expect("Invalid state"),
            issued,
        )
        .expect("Invalid state");
    key.new_github_grant(
        issued,
        10 * 60,
        &state,
        GitHubInstallationId::try_from(installation).expect("Invalid installation"),
        GitHubRepositoryId::try_from(repository).expect("Invalid repository"),
        format!("octo-cat/repo-{repository}")
            .parse()
            .expect("Invalid name"),
    )
    .expect("Failed to create a grant")
}

fn install_request_path(project: &TestProject) -> String {
    format!("/v0/projects/{}/setup/install-request", project.slug)
}

/// What the console sends, in a session of `user`, when GitHub says that an administrator must
/// approve the app.
fn install_request(
    server: &TestServer,
    project: &TestProject,
    user: &TestUser,
    state: &str,
) -> reqwest::RequestBuilder {
    server
        .client
        .request(Method::POST, server.api_url(&install_request_path(project)))
        .headers(server.fresh_session(user))
        .json(&serde_json::json!({ "state": state }))
}

async fn accepted(request: reqwest::RequestBuilder) {
    let response = request.send().await.expect("Request failed");
    let status = response.status();
    let text = response.text().await.expect("Failed to read the body");
    assert_eq!(status, StatusCode::ACCEPTED, "{text}");
}

async fn deliver(server: &TestServer, event: &str, body: &str) {
    let signature = github_signature(body);
    let response = server.github_webhook(event, Some(&signature), body).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED, "{body}");
}

fn project_id(server: &TestServer, project: &TestProject) -> ProjectId {
    schema::project::table
        .filter(schema::project::uuid.eq(project.uuid))
        .select(schema::project::id)
        .first(&mut server.db_conn())
        .expect("No project")
}

/// An approval by `user`, 10 days ago, of the repository by its name in every delivery.
fn approval(server: &TestServer, project: &TestProject, user: &TestUser) -> QueryProjectSetup {
    let url: RepositoryUrl = format!("https://github.com/octo-cat/repo-{REPOSITORY}")
        .parse()
        .expect("Invalid repository");
    let user_id = schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::user::id)
        .first(&mut server.db_conn())
        .expect("No user");
    let approved = at(NOW - 10 * DAY);
    QueryProjectSetup {
        project_id: project_id(server, project),
        repository: Some(url.key()),
        repository_url: Some(url),
        repository_id: None,
        default_branch: None,
        directory: None,
        push: None,
        agent: None,
        user_id,
        grant_id: None,
        wanted: None,
        install_requested: None,
        installed: None,
        approved,
        progress: SetupProgress::start(approved),
        modified: approved,
    }
}

fn write_setup(server: &TestServer, setup: &QueryProjectSetup) {
    setup
        .replace(&mut server.db_conn())
        .expect("Failed to write the setup");
}

fn stored_setup(server: &TestServer, project: &TestProject) -> Option<QueryProjectSetup> {
    QueryProjectSetup::get(&mut server.db_conn(), project_id(server, project))
        .expect("Failed to read the setup")
}

/// Write the setup of a project and what `waiting` has beside it.
fn wait_for_administrator(
    server: &TestServer,
    project: &TestProject,
    user: &TestUser,
    waiting: Waiting,
) -> QueryProjectSetup {
    let Waiting {
        repository_id,
        link,
        has_no_request,
        is_marked,
    } = waiting;
    let setup = approval(server, project, user);
    let setup = QueryProjectSetup {
        repository_id: repository_id.map(|id| id.try_into().expect("Invalid repository")),
        install_requested: (!has_no_request).then(|| at(NOW - 2)),
        installed: is_marked.then(|| at(NOW - 1)),
        ..setup
    };
    write_setup(server, &setup);
    if let Some(status) = link {
        insert_link(server, project, user);
        diesel::update(
            schema::linked_repository::table
                .filter(schema::linked_repository::project_id.eq(setup.project_id)),
        )
        .set((
            schema::linked_repository::status.eq(status),
            schema::linked_repository::repository_id
                .eq(GitHubRepositoryId::try_from(4097).expect("Invalid repository")),
        ))
        .execute(&mut server.db_conn())
        .expect("Failed to change the link");
    }
    setup
}

fn stored(server: &TestServer, project: &TestProject) -> Option<QueryLinkedRepository> {
    schema::linked_repository::table
        .inner_join(schema::project::table)
        .filter(schema::project::uuid.eq(project.uuid))
        .select(QueryLinkedRepository::as_select())
        .first(&mut server.db_conn())
        .optional()
        .expect("Failed to read the link")
}

/// A link written straight to the database, for a server that serves no link endpoint.
fn insert_link(server: &TestServer, project: &TestProject, user: &TestUser) {
    let mut conn = server.db_conn();
    let project_id = schema::project::table
        .filter(schema::project::uuid.eq(project.uuid))
        .select(schema::project::id)
        .first(&mut conn)
        .expect("No project");
    let user_id = schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::user::id)
        .first(&mut conn)
        .expect("No user");
    QueryLinkedRepository::connected(
        project_id,
        GitHubInstallationId::try_from(INSTALLATION).expect("Invalid installation"),
        GitHubRepositoryId::try_from(REPOSITORY).expect("Invalid repository"),
        format!("octo-cat/repo-{REPOSITORY}")
            .parse()
            .expect("Invalid name"),
        user_id,
        at(NOW),
    )
    .replace(&mut conn)
    .expect("Failed to write the link");
}

/// No line the server logged holds the webhook secret, the client secret, the user's GitHub
/// token, the code, or any of `tokens`.
fn assert_no_credential(log: &LogCapture, tokens: &[&str]) {
    let lines = log.lines();
    // The server logs every request it answers, so a missing line would hide nothing.
    assert!(
        lines.iter().any(|line| line.contains("/v0/")),
        "no request lines in {lines:?}"
    );
    for marker in [
        GITHUB_WEBHOOK_SECRET,
        GITHUB_CLIENT_SECRET,
        USER_TOKEN,
        CODE,
    ]
    .iter()
    .chain(tokens)
    {
        for line in &lines {
            assert!(!line.contains(marker), "{marker} in {line}");
        }
    }
}

fn exchanged() -> (u16, String) {
    (
        200,
        format!(r#"{{"access_token": "{USER_TOKEN}", "token_type": "bearer", "scope": ""}}"#),
    )
}

fn installation_url(id: u64) -> String {
    format!("https://github.com/settings/installations/{id}")
}

/// One page of installations, each with the permissions it has granted.
fn installations(installations: &[(u64, &str)]) -> (u16, String) {
    let installations: Vec<String> = installations
        .iter()
        .map(|(id, permissions)| {
            format!(
                r#"{{"id": {id}, "html_url": "{}", "suspended_at": null, "permissions": {permissions}}}"#,
                installation_url(*id)
            )
        })
        .collect();
    (
        200,
        format!(
            r#"{{"total_count": 0, "installations": [{}]}}"#,
            installations.join(", ")
        ),
    )
}

/// One page of repositories, each with whether the user can push to it.
fn repositories(repositories: &[(u64, bool)]) -> (u16, String) {
    let repositories: Vec<String> = repositories
        .iter()
        .map(|(id, push)| {
            format!(
                r#"{{"id": {id}, "name": "repo-{id}", "full_name": "octo-cat/repo-{id}", "owner": {{"login": "octo-cat", "id": 1}}, "permissions": {{"push": {push}, "pull": true}}}}"#
            )
        })
        .collect();
    (
        200,
        format!(
            r#"{{"total_count": 0, "repositories": [{}]}}"#,
            repositories.join(", ")
        ),
    )
}

fn repository_list(ids: &[u64]) -> String {
    let repositories: Vec<String> = ids
        .iter()
        .map(|id| {
            format!(r#"{{"id": {id}, "name": "repo-{id}", "full_name": "octo-cat/repo-{id}"}}"#)
        })
        .collect();
    format!("[{}]", repositories.join(", "))
}

fn installation_event(action: &str, installation: u64, repositories: Option<&[u64]>) -> String {
    let repositories =
        repositories.map_or_default(|ids| format!(r#""repositories": {}, "#, repository_list(ids)));
    format!(
        r#"{{"action": "{action}", "installation": {{"id": {installation}}}, {repositories}"sender": {{"login": "octo-cat"}}}}"#
    )
}

fn repositories_event(action: &str, installation: u64, added: &[u64], removed: &[u64]) -> String {
    format!(
        r#"{{"action": "{action}", "installation": {{"id": {installation}}}, "repository_selection": "selected", "repositories_added": {}, "repositories_removed": {}, "requester": null, "sender": {{"login": "octo-cat"}}}}"#,
        repository_list(added),
        repository_list(removed)
    )
}
