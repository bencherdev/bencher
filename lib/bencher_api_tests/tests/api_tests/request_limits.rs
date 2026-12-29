#![cfg(feature = "plus")]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! A request counts toward the request limit of its credential and toward no other: one of a
//! browser session toward the limit that all sessions of its user share, one of any other
//! credential of a user toward the user, a project key's and a CI token's toward the project, and an
//! anonymous one toward its address.
//! The limit of a project's runs is another one, and counts every run in it.

use std::{cell::Cell, ops::Sub};

use bencher_api::api::Api;
use bencher_api_tests::{
    TestServer, TestUser, bearer,
    helpers::{projects, seed_ci_token, seed_cli_grant, seed_token},
};
use bencher_endpoint::Registrar as _;
use bencher_json::{DateTime, RunnerUuid};
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::ApiDescription;
use reqwest::{Method, RequestBuilder, Response, StatusCode, header::HeaderMap};
use serde_json::{Value, json};

use crate::{
    ci_token,
    private_projects::{
        CALLERS, Caller, EXCHANGE, Hidden, QUERY, REGISTRY, fill, names_a_project, registry_routes,
    },
};

/// The address that every request comes from.
const REMOTE_IP: &str = "203.0.113.7";
/// The project that an anonymous run makes, which nobody has claimed.
const UNCLAIMED: &str = "unclaimed-project";

// Walks the API as the server registers it, so an endpoint added later is here too. Kills an
// endpoint that counts a user's request toward the project, one that does not count a job's, and one
// that counts a request twice or toward nobody.
#[tokio::test]
async fn every_endpoint_counts_a_request_toward_its_credential() {
    let limits = Limits::new().await;
    let mut api = ApiDescription::new();
    Api::register(&mut api, false, true).expect("Failed to register the API");
    let router = api.into_router();
    let own = limits.hidden.own.uuid.to_string();
    let private = limits.hidden.private.uuid.to_string();
    let key = bearer(&limits.hidden.key);
    // Some endpoints take no other credential of a user.
    let session = limits.hidden.server.fresh_session(&limits.hidden.outsider);

    let (mut walked, mut open_to_keys, mut open_to_jobs) = (0, 0, 0);
    for (path, method, endpoint) in router.endpoints(None) {
        if path == REGISTRY || !names_a_project(&path) {
            continue;
        }
        walked += 1;
        let method: Method = method.parse().expect("Invalid method");
        let mut bodies = limits.hidden.bodies(&method);
        // Sends the bodies up to the first that counts, and tells which it was. An endpoint refuses
        // a body that it cannot read, and some a key's rename, before it counts the request.
        let ask = async |project: &str, headers: &HeaderMap, bodies: &[Option<Value>]| {
            let url = format!("{}?{QUERY}", fill(&path, project));
            for (sent, body) in bodies.iter().enumerate() {
                let request = limits.hidden.request(&method, &url, headers.clone());
                let counts = limits
                    .count(match body {
                        Some(body) => request.json(body),
                        None => request,
                    })
                    .await;
                if method == Method::DELETE {
                    limits.restore_the_project();
                }
                if counts != Counts::NONE {
                    return (sent, counts);
                }
            }
            (0, Counts::NONE)
        };

        if endpoint.operation_id == EXCHANGE {
            // It reads GitHub's token of a job, and no credential of a user or a project.
            for headers in [&session, &HeaderMap::new(), &key] {
                let (_, counts) = ask(&own, headers, &bodies).await;
                assert_eq!(counts, Counts::ADDRESS, "{method} {path}");
            }
            continue;
        }
        let (sent, counts) = ask(&own, &session, &bodies).await;
        assert_eq!(counts, Counts::SESSION, "{method} {path} by a user");
        bodies.drain(..sent);
        let (_, anonymous) = ask(&own, &HeaderMap::new(), &bodies[..1]).await;
        if anonymous == Counts::NONE {
            // The endpoint takes a user's credential alone, and refuses any other unread.
            let (_, counts) = ask(&own, &key, &bodies[..1]).await;
            assert_eq!(counts, Counts::NONE, "{method} {path} with a project key");
        } else {
            open_to_keys += 1;
            assert_eq!(anonymous, Counts::ADDRESS, "{method} {path} by nobody");
            let (sent, counts) = ask(&own, &key, &bodies).await;
            assert_eq!(counts, Counts::PROJECT, "{method} {path} with its key");
            let (_, counts) = ask(&private, &key, &bodies[sent..=sent]).await;
            assert_eq!(counts, Counts::NONE, "{method} {path} with another's key");
        }

        // The walk removes and replaces the project's CI access too, so each endpoint gets a new one.
        let job = limits.job();
        let expected = if ci_token::ALLOWED.contains(&endpoint.operation_id.as_str()) {
            open_to_jobs += 1;
            Counts::PROJECT
        } else {
            Counts::NONE
        };
        let (_, counts) = ask(&own, &job, &bodies).await;
        assert_eq!(counts, expected, "{method} {path} with a CI token");
        let (_, counts) = ask(&private, &job, &bodies).await;
        assert_eq!(counts, Counts::NONE, "{method} {path} with another's token");
    }
    assert!(walked > 80, "Walked only {walked} endpoints");
    assert!(open_to_keys > 60, "Only {open_to_keys} take a key");
    // A run names its project in its body, so the walk has no path for it.
    assert_eq!(open_to_jobs, ci_token::ALLOWED.len() - 1);
}

// Kills a credential of a user that is counted toward nobody, or toward the project it reads, and
// a key, a token, or a grant that spends the limit of its user's browser sessions.
#[tokio::test]
async fn every_credential_of_a_user_counts_toward_the_user() {
    let limits = Limits::new().await;
    let own = &limits.hidden.own.slug;
    for (credential, headers, expected) in limits.user_credentials() {
        for url in [
            &format!("/v0/projects/{own}"),
            &format!("/v0/console/projects/{own}"),
            // It names no project in its path, so the walk skips it.
            "/v0/setups?repository=https://github.com/acme/widgets&repository_id=1",
        ] {
            let request = limits.hidden.request(&Method::GET, url, headers.clone());
            let counts = limits.count(request).await;
            assert_eq!(counts, expected, "GET {url} with {credential}");
        }
    }
}

// Kills a tool that counts a user's call toward the project that it names.
#[tokio::test]
async fn every_mcp_tool_counts_a_call_toward_its_credential() {
    let limits = Limits::new().await;
    let own = limits.hidden.own.uuid.to_string();

    let mut walked = 0;
    for tool in limits.hidden.tools().await {
        if tool.pointer("/inputSchema/properties/project").is_none() {
            continue;
        }
        walked += 1;
        let (tool, mut arguments) = limits.hidden.call(&tool);
        arguments["project"] = json!(own);
        let params = json!({ "name": tool, "arguments": arguments });
        let runs = u64::from(tool == "submit_run");
        for caller in CALLERS {
            let expected = match caller {
                Caller::Nobody => Counts::ADDRESS,
                Caller::Outsider => Counts {
                    project_runs: runs,
                    ..Counts::USER
                },
                // A key's run counts toward the limit of the project's runs alone.
                Caller::Key if runs == 1 => Counts::RUN,
                Caller::Key => Counts::PROJECT,
            };
            let call = limits.hidden.mcp(caller, "tools/call", &params);
            let counts = limits.count(call).await;
            assert_eq!(counts, expected, "{tool} by {caller:?}");
        }
    }
    assert!(walked > 30, "Walked only {walked} tools");
}

// Kills a registry route that counts a user's, an anonymous, or a runner's request toward the
// project.
#[tokio::test]
async fn every_registry_route_counts_a_request_toward_its_credential() {
    let limits = Limits::new().await;
    limits.make_the_unclaimed_project().await;
    let own: &str = limits.hidden.own.slug.as_ref();
    let runner = limits
        .hidden
        .server
        .oci_runner_pull_token(RunnerUuid::new(), own);
    let runner = bearer(&runner);

    for (method, route, _) in registry_routes() {
        // An upload session is its own credential, so its requests count toward the address.
        let is_session = route.starts_with("blobs/uploads/");
        for caller in CALLERS {
            let (project, expected) = match caller {
                // A deletion takes no anonymous token, and refuses one unread.
                Caller::Nobody if method == Method::DELETE => (UNCLAIMED, Counts::NONE),
                Caller::Nobody => (UNCLAIMED, Counts::ADDRESS),
                Caller::Outsider => (own, Counts::USER),
                Caller::Key => (own, Counts::PROJECT),
            };
            let expected = if is_session {
                Counts::ADDRESS
            } else {
                expected
            };
            let request = limits.hidden.registry(caller, &method, project, &route);
            let counts = limits.count(request).await;
            assert_eq!(counts, expected, "{method} {route} by {caller:?}");
        }
        if !is_session {
            let url = format!("/v2/{own}/{route}");
            let request = limits.hidden.request(&method, &url, runner.clone());
            let counts = limits.count(request).await;
            assert_eq!(counts, Counts::NONE, "{method} {route} by a runner");
        }
    }
}

// Kills a token endpoint that hands out tokens without counting the user or the project whose key
// asks for one.
#[tokio::test]
async fn a_registry_token_counts_toward_the_credential_it_is_made_with() {
    let limits = Limits::new().await;
    let own: &str = limits.hidden.own.slug.as_ref();
    let email = limits.hidden.outsider.email.as_ref();
    let token = seed_token(
        &limits.hidden.server,
        &limits.hidden.outsider,
        "Registry Token",
    );
    let url = format!("/v0/auth/oci/token?scope=repository:{own}:push");
    for (name, password, expected) in [
        (email, limits.hidden.outsider.token.as_str(), Counts::USER),
        (email, token.token.as_ref(), Counts::USER),
        (own, limits.hidden.key.as_str(), Counts::PROJECT),
    ] {
        let request = limits
            .hidden
            .request(&Method::GET, &url, HeaderMap::new())
            .basic_auth(name, Some(password));
        assert_eq!(limits.count(request).await, expected, "a token for {name}");
    }
}

// Docker holds a registry credential in place of the one that it was made with. Kills a person's push
// that counts toward the project, a push of the project's own that counts toward a person, and a
// request with either that counts twice or toward nobody.
#[tokio::test]
async fn a_registry_credential_counts_as_the_credential_it_is_made_with() {
    let limits = Limits::new().await;
    let Hidden { outsider, own, .. } = &limits.hidden;
    let own: &str = own.slug.as_ref();
    let ask = |method: &Method, path: &str, headers: HeaderMap| {
        limits.hidden.request(method, path, headers)
    };

    for (parent, headers, expected) in [
        ("a user key", bearer(&outsider.token), Counts::USER),
        (
            "the CLI's grant",
            bearer(&limits.cli_grant(outsider)),
            Counts::USER,
        ),
        (
            "the project's key",
            bearer(&limits.hidden.key),
            Counts::PROJECT,
        ),
        ("a CI token", limits.job(), Counts::PROJECT),
    ] {
        let path = format!("/v0/projects/{own}/registry/credentials");
        let (made, counts) = limits.send(ask(&Method::POST, &path, headers)).await;
        assert_eq!(counts, expected, "a credential by {parent}");
        let password = field(made, "password").await;

        let path = format!("/v0/auth/oci/token?scope=repository:{own}:pull,push");
        let sign_in = ask(&Method::GET, &path, HeaderMap::new()).basic_auth(own, Some(password));
        let (signed_in, counts) = limits.send(sign_in).await;
        assert_eq!(counts, expected, "a sign-in by {parent}");
        let token = bearer(&field(signed_in, "token").await);

        let counts = limits.count(ask(&Method::GET, "/v2/", token.clone())).await;
        assert_eq!(counts, expected, "GET /v2/ by {parent}");
        for (method, route, _) in registry_routes() {
            let expected = if route.starts_with("blobs/uploads/") {
                // An upload session is its own credential.
                Counts::ADDRESS
            } else if method == Method::DELETE {
                // The token is for a push, so a deletion refuses it unread.
                Counts::NONE
            } else {
                expected
            };
            let request = ask(&method, &format!("/v2/{own}/{route}"), token.clone());
            let counts = limits.count(request).await;
            assert_eq!(counts, expected, "{method} {route} by {parent}");
        }
    }
}

// Kills a limit that counts only the sign-ins that get a token, so that nothing limits the refused
// ones, and a refused sign-in with a person's credential that counts toward the project.
#[tokio::test]
async fn a_refused_registry_sign_in_counts_toward_its_credential() {
    let limits = Limits::new().await;
    let Hidden { outsider, own, .. } = &limits.hidden;
    let own: &str = own.slug.as_ref();
    let password = async |headers: HeaderMap| {
        let path = format!("/v0/projects/{own}/registry/credentials");
        let request = limits.hidden.request(&Method::POST, &path, headers);
        field(limits.send(request).await.0, "password").await
    };
    let sign_in = async |password: &str, name: &str, scope: &str| {
        let path = format!("/v0/auth/oci/token?scope=repository:{scope}");
        let request = limits
            .hidden
            .request(&Method::GET, &path, HeaderMap::new())
            .basic_auth(name, Some(password));
        let (response, counts) = limits.send(request).await;
        (response.status(), counts)
    };
    let of_the_user = password(bearer(&outsider.token)).await;
    let of_the_project = password(bearer(&limits.hidden.key)).await;
    let push = format!("{own}:pull,push");

    for (parent, password, counts) in [
        ("a user key", &of_the_user, Counts::USER),
        ("the project's key", &of_the_project, Counts::PROJECT),
    ] {
        for (name, scope, status) in [
            (UNCLAIMED, push.as_str(), StatusCode::UNAUTHORIZED),
            (own, "unclaimed-project:pull,push", StatusCode::FORBIDDEN),
            (own, &format!("{own}:pull"), StatusCode::FORBIDDEN),
        ] {
            let refused = sign_in(password, name, scope).await;
            assert_eq!(refused, (status, counts), "{name} for {scope} by {parent}");
        }
    }
    limits.remove_the_roles();
    let refused = sign_in(&of_the_user, own, &push).await;
    assert_eq!(refused, (StatusCode::FORBIDDEN, Counts::USER), "no role");
}

// The limit of a project's runs counts each run in it, whoever sends it. Kills a run that counts a
// user's request toward the project's keys too, and one that no longer counts a user's run.
#[tokio::test]
async fn a_run_counts_toward_the_runs_of_its_project_whoever_sends_it() {
    let limits = Limits::new().await;
    limits.make_the_unclaimed_project().await;
    let own = limits.hidden.own.uuid.to_string();

    for (credential, headers, counts_toward) in limits.user_credentials() {
        let counts = limits.count(limits.run(&own, headers)).await;
        let expected = Counts {
            project_runs: 1,
            ..counts_toward
        };
        assert_eq!(counts, expected, "a run with {credential}");
    }
    for (credential, headers) in [
        ("the project's key", bearer(&limits.hidden.key)),
        ("a CI token", limits.job()),
    ] {
        let counts = limits.count(limits.run(&own, headers)).await;
        assert_eq!(counts, Counts::RUN, "a run with {credential}");
    }
    let nobody = limits.run(UNCLAIMED, HeaderMap::new());
    let expected = Counts {
        address: 1,
        ..Counts::RUN
    };
    assert_eq!(limits.count(nobody).await, expected, "a run by nobody");
}

/// A server whose limits nobody reaches, and which tells what each of them counted.
struct Limits {
    /// The outsider leads the project `own`, so nothing there refuses them.
    hidden: Hidden,
    /// What the limits counted up to the last look.
    counted: Cell<Counts>,
}

impl Limits {
    async fn new() -> Self {
        let hidden = Hidden::new().await;
        let counted = Cell::new(Counts::of(&hidden.server));
        Self { hidden, counted }
    }

    /// Each credential of a user that the REST API takes, and what its request counts toward.
    fn user_credentials(&self) -> [(&'static str, HeaderMap, Counts); 4] {
        let Hidden {
            server, outsider, ..
        } = &self.hidden;
        let token = seed_token(server, outsider, "REST Token");
        let grant = self.cli_grant(outsider);
        [
            ("a user key", bearer(&outsider.token), Counts::USER),
            ("a user token", bearer(token.token.as_ref()), Counts::USER),
            ("a session", server.fresh_session(outsider), Counts::SESSION),
            ("the CLI's grant", bearer(&grant), Counts::USER),
        ]
    }

    /// A new CI token of the outsider's project, in place of its other ones.
    fn job(&self) -> HeaderMap {
        let Hidden {
            server,
            outsider,
            own,
            ..
        } = &self.hidden;
        bearer(seed_ci_token(server, own.uuid, outsider.uuid).as_ref())
    }

    /// The access token of a sign-in with the Bencher CLI.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn cli_grant(&self, user: &TestUser) -> String {
        let scopes = "user".parse().expect("Invalid scopes");
        let grant = seed_cli_grant(&self.hidden.server, user, &scopes, None, DateTime::now());
        grant.access_token.to_string()
    }

    fn run(&self, project: &str, headers: HeaderMap) -> RequestBuilder {
        let body = json!({
            "project": project,
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2026-01-01T00:00:00Z",
            "end_time": "2026-01-01T00:00:00Z",
            "results": [r#"{"bench": {"latency": {"value": 1.0}}}"#],
            // The server names a project that it makes from the context.
            "context": { "bencher.dev/v0/repo/name": project },
        });
        self.hidden
            .request(&Method::POST, "/v0/run", headers)
            .json(&body)
    }

    async fn make_the_unclaimed_project(&self) {
        self.count(self.run(UNCLAIMED, HeaderMap::new())).await;
        assert!(
            projects(&self.hidden.server)
                .iter()
                .any(|(project, _)| project == UNCLAIMED),
            "the run made no project"
        );
    }

    /// Bring the outsider's project back, since the walk sends its deletion too.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn restore_the_project(&self) {
        diesel::update(
            schema::project::table.filter(schema::project::uuid.eq(self.hidden.own.uuid)),
        )
        .set(schema::project::deleted.eq(None::<DateTime>))
        .execute(&mut self.hidden.server.db_conn())
        .expect("Failed to restore the project");
    }

    /// Take every role from every user.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn remove_the_roles(&self) {
        let mut conn = self.hidden.server.db_conn();
        diesel::delete(schema::project_role::table)
            .execute(&mut conn)
            .expect("Failed to remove the project roles");
        diesel::delete(schema::organization_role::table)
            .execute(&mut conn)
            .expect("Failed to remove the organization roles");
    }

    /// Send the request, and tell what the limits counted for it.
    async fn count(&self, request: RequestBuilder) -> Counts {
        let (_, counts) = self.send(request).await;
        counts
    }

    /// The answer to the request, and what the limits counted for it.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn send(&self, request: RequestBuilder) -> (Response, Counts) {
        let response = request
            .header("X-Forwarded-For", REMOTE_IP)
            .send()
            .await
            .expect("Request failed");
        let counted = Counts::of(&self.hidden.server);
        (response, counted - self.counted.replace(counted))
    }
}

/// The text of the field in the answer's body.
#[expect(clippy::expect_used, reason = "test helper")]
async fn field(response: Response, name: &str) -> String {
    let body: Value = response.json().await.expect("Failed to parse the body");
    body.get(name)
        .and_then(Value::as_str)
        .expect("No such field")
        .to_owned()
}

/// How many requests, and runs, the limits counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counts {
    address: u64,
    user: u64,
    session: u64,
    project: u64,
    project_runs: u64,
}

impl Counts {
    const NONE: Self = Self {
        address: 0,
        user: 0,
        session: 0,
        project: 0,
        project_runs: 0,
    };
    const ADDRESS: Self = Self {
        address: 1,
        ..Self::NONE
    };
    const USER: Self = Self {
        user: 1,
        ..Self::NONE
    };
    const SESSION: Self = Self {
        session: 1,
        ..Self::NONE
    };
    const PROJECT: Self = Self {
        project: 1,
        ..Self::NONE
    };
    const RUN: Self = Self {
        project_runs: 1,
        ..Self::NONE
    };

    /// What the limits of the server counted since it started.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn of(server: &TestServer) -> Self {
        let limits = server
            .context()
            .rate_limiting
            .snapshot_json()
            .expect("Failed to read the limits");
        // Each limit holds a list of (time, count) for each user, project, or address.
        let count = |limit: &str| {
            limits
                .pointer(&format!("/{limit}/day/events"))
                .and_then(Value::as_object)
                .expect("No such limit")
                .values()
                .filter_map(Value::as_array)
                .flatten()
                .filter_map(|bucket| bucket.get(1)?.as_u64())
                .sum()
        };
        Self {
            address: count("public/requests"),
            user: count("user/requests"),
            session: count("user/session_requests"),
            project: count("project/requests"),
            project_runs: count("project/runs"),
        }
    }
}

impl Sub for Counts {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        let Self {
            address,
            user,
            session,
            project,
            project_runs,
        } = self;
        Self {
            address: address - rhs.address,
            user: user - rhs.user,
            session: session - rhs.session,
            project: project - rhs.project,
            project_runs: project_runs - rhs.project_runs,
        }
    }
}
