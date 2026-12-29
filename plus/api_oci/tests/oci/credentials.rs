#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for the credentials with which Docker signs in for one project
//! (POST /v0/projects/{project}/registry/credentials).

use bencher_api_tests::{
    LogCapture, TestClock, TestOrg, TestProject, TestServer, TestServerOptions, TestUser, bearer,
    helpers::{
        grant_organization_role, grant_project_role, projects, seed_ci_token, seed_cli_grant,
        seed_oauth_grant, seed_token, set_visibility, setup_approval,
    },
    oci::{create_oci_manifest, oci_errors},
};
use bencher_json::{
    DateTime, JsonProjectKeyCreated, JsonRegistryCredential, JsonUserKeyCreated, OAuthScopes,
    ProjectKey, ProjectKeyHash, ProjectUuid, project::Visibility, system::config::JsonRateLimiting,
};
use bencher_rbac::{organization::Role, project::Role as ProjectRole};
use bencher_schema::{
    context::RateLimiting,
    model::{
        project::{
            key::QueryProjectKey,
            project_setup::{
                QueryProjectSetup, SetupProgress, SetupRefusal, SetupRequest, SetupWanted,
            },
        },
        stored_json::StoredJson,
    },
};
use bencher_token::OciAction;
use http::{HeaderMap, Method, StatusCode};
use reqwest::{RequestBuilder, Response};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const NOW: DateTime = DateTime::TEST;
const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
const DENIED: (StatusCode, &str) = (StatusCode::FORBIDDEN, "DENIED");
const UNAUTHORIZED: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "UNAUTHORIZED");

/// The credentials that a registry credential can be made with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parent {
    CliGrant,
    UserKey,
    ProjectKey,
    CiAccess,
}

const PARENTS: [Parent; 4] = [
    Parent::CliGrant,
    Parent::UserKey,
    Parent::ProjectKey,
    Parent::CiAccess,
];

/// A made parent: the bearer token that it sends to the REST API, and what ends it.
struct Made {
    token: String,
    end: End,
}

enum End {
    /// A sign-out of the CLI, with its refresh token.
    SignOut(String),
    /// A `DELETE` of this path in a browser session.
    Delete(String),
}

struct Setup {
    server: TestServer,
    clock: TestClock,
    log: LogCapture,
    admin: TestUser,
    /// A leader of the project's organization, beside its creator.
    leader: TestUser,
    creator: TestUser,
    organization: TestOrg,
    project: TestProject,
}

impl Setup {
    async fn new() -> Self {
        Self::with_options(TestServerOptions::default()).await
    }

    async fn with_options(options: TestServerOptions) -> Self {
        let clock = TestClock::new(NOW);
        let log = LogCapture::default();
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(clock.clock()),
            log: Some(log.logger()),
            ..options
        })
        .await;
        // The first user is the server's admin, whose power would hide a missing check.
        let admin = server.signup("Admin User", "admin@example.com").await;
        let creator = server.signup("Creator User", "creator@example.com").await;
        let leader = server.signup("Leader User", "leader@example.com").await;
        let organization = server.create_org(&creator, "Registry Org").await;
        grant_organization_role(&server, &leader, &organization, Role::Leader);
        let project = server
            .create_project(&creator, &organization, "Registry Project")
            .await;
        Self {
            server,
            clock,
            log,
            admin,
            leader,
            creator,
            organization,
            project,
        }
    }

    fn slug(&self) -> &str {
        self.project.slug.as_ref()
    }

    /// A parent for the project, of the leader when it is a user's. A key lasts `ttl` seconds.
    async fn make(&self, parent: Parent, ttl: u32) -> Made {
        let new_key = json!({ "name": "registry", "ttl": ttl });
        match parent {
            Parent::CliGrant => {
                let grant = seed_cli_grant(
                    &self.server,
                    &self.leader,
                    &scopes("user"),
                    None,
                    self.now(),
                );
                Made {
                    token: grant.access_token.as_ref().to_owned(),
                    end: End::SignOut(grant.refresh_token.as_ref().to_owned()),
                }
            },
            Parent::UserKey => {
                let path = format!("/v0/users/{}/keys", self.leader.slug);
                let key: JsonUserKeyCreated = self.created(&path, &new_key).await;
                Made {
                    token: key.key.as_ref().to_owned(),
                    end: End::Delete(format!("{path}/{}", key.uuid)),
                }
            },
            Parent::ProjectKey => {
                let path = format!("/v0/projects/{}/keys", self.slug());
                let key: JsonProjectKeyCreated = self.created(&path, &new_key).await;
                Made {
                    token: key.key.as_ref().to_owned(),
                    end: End::Delete(format!("{path}/{}", key.uuid)),
                }
            },
            Parent::CiAccess => {
                let token = seed_ci_token(&self.server, self.project.uuid, self.leader.uuid);
                Made {
                    token: token.as_ref().to_owned(),
                    end: End::Delete(format!("/v0/projects/{}/ci", self.slug())),
                }
            },
        }
    }

    async fn created<T>(&self, path: &str, body: &Value) -> T
    where
        T: DeserializeOwned,
    {
        let response = send(
            self.server
                .client
                .post(self.server.api_url(path))
                .headers(self.server.fresh_session(&self.leader))
                .json(body),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED, "{path}");
        response.json().await.expect("Invalid body")
    }

    async fn end(&self, end: &End) {
        let client = &self.server.client;
        let request = match end {
            End::SignOut(token) => client
                .post(self.server.api_url("/oauth/revoke"))
                .form(&[("token", token.as_str()), ("client_id", "bencher_cli")]),
            End::Delete(path) => client
                .delete(self.server.api_url(path))
                .headers(self.server.fresh_session(&self.leader)),
        };
        let status = send(request).await.status();
        assert!(status.is_success(), "{status}");
    }

    fn now(&self) -> DateTime {
        self.clock.now()
    }

    /// Ask for a registry credential for `project`.
    async fn ask(&self, headers: HeaderMap, project: &str) -> Response {
        let path = format!("/v0/projects/{project}/registry/credentials");
        send(
            self.server
                .client
                .post(self.server.api_url(&path))
                .headers(headers),
        )
        .await
    }

    /// A registry credential for the project.
    async fn credential(&self, token: &str) -> JsonRegistryCredential {
        let response = self.ask(bearer(token), self.slug()).await;
        let status = response.status();
        let body = response.text().await.expect("Failed to read the body");
        assert_eq!(status, StatusCode::CREATED, "{body}");
        serde_json::from_str(&body).expect("Invalid registry credential")
    }

    /// The password of a registry credential, made with a parent that nothing ends.
    async fn password(&self) -> String {
        let made = self.make(Parent::ProjectKey, u32::MAX).await;
        self.credential(&made.token).await.password.into()
    }

    /// Ask for a registry token as Docker does, by GET, or by the POST of a newer Docker.
    async fn sign_in(&self, by: &Method, username: &str, password: &str, scope: &str) -> Response {
        let url = self.server.api_url("/v0/auth/oci/token");
        send(if *by == Method::GET {
            self.server
                .client
                .get(url)
                .query(&[("service", "localhost"), ("scope", scope)])
                .basic_auth(username, Some(password))
        } else {
            self.server.client.post(url).form(&[
                ("grant_type", "password"),
                ("service", "localhost"),
                ("client_id", "docker"),
                ("username", username),
                ("password", password),
                ("scope", scope),
            ])
        })
        .await
    }

    /// The status of a sign-in for a push to the project, and its error's code.
    async fn sign_in_status(&self, password: &str) -> (StatusCode, String) {
        let scope = push_scope(self.slug());
        answer(
            self.sign_in(&Method::GET, self.slug(), password, &scope)
                .await,
        )
        .await
    }

    /// The registry token of a sign-in that the server takes.
    async fn registry_token(&self, password: &str, scope: &str) -> String {
        let response = self
            .sign_in(&Method::GET, self.slug(), password, scope)
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{scope}");
        token(response, "/token").await
    }

    /// Send a request to the registry.
    async fn registry(&self, method: Method, path: &str, token: &str) -> Response {
        let url = self.server.api_url(&format!("/v2/{path}"));
        send(
            self.server
                .client
                .request(method, url)
                .headers(bearer(token)),
        )
        .await
    }

    /// Push an image with the tag `v1`, and return the digests of its layer and its manifest.
    async fn push(&self, repository: &str, token: &str) -> (String, String) {
        let config = self.server.upload_blob(repository, token, b"{}").await;
        let layer = self.server.upload_blob(repository, token, b"layer").await;
        let response = send(
            self.server
                .client
                .put(
                    self.server
                        .api_url(&format!("/v2/{repository}/manifests/v1")),
                )
                .headers(bearer(token))
                .header("Content-Type", MANIFEST)
                .body(create_oci_manifest(&config, &layer)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED, "{repository}");
        let manifest = response
            .headers()
            .get("docker-content-digest")
            .and_then(|digest| digest.to_str().ok())
            .expect("No digest")
            .to_owned();
        (layer, manifest)
    }

    /// A server whose people and projects have few requests a minute, and the setup of the project,
    /// which the leader approved.
    async fn limited() -> (Self, QueryProjectSetup) {
        let few = json!({ "requests": { "minute": 8 } });
        let rate_limiting: JsonRateLimiting =
            serde_json::from_value(json!({ "user": few, "project": few }))
                .expect("Invalid rate limits");
        let options = TestServerOptions {
            rate_limiting: Some(RateLimiting::from(rate_limiting)),
            ..TestServerOptions::default()
        };
        let setup = Box::pin(Self::with_options(options)).await;
        let approval = setup_approval(
            &setup.server,
            &setup.project,
            &setup.leader,
            Some(REPOSITORY),
        );
        (setup, approval)
    }

    fn write(&self, approval: &QueryProjectSetup) {
        approval
            .replace(&mut self.server.db_conn())
            .expect("Failed to write the setup");
    }

    fn stored(&self, approval: &QueryProjectSetup) -> QueryProjectSetup {
        QueryProjectSetup::get(&mut self.server.db_conn(), approval.project_id)
            .expect("Failed to read the setup")
            .expect("No setup")
    }

    /// Send the request of a push until its credential has no more of them.
    async fn spend(&self, method: &Method, path: &str, token: &str) {
        let mut is_refused = false;
        for _ in 0..16 {
            let status = self.registry(method.clone(), path, token).await.status();
            is_refused |= status == StatusCode::TOO_MANY_REQUESTS;
        }
        assert!(is_refused, "{method} {path} spends no request");
    }

    /// The ID of the setup's key, whose secret is this one.
    fn key_id(&self, approval: &QueryProjectSetup, key: &str) -> SetupProgress {
        let key: ProjectKey = key.parse().expect("Invalid key");
        let conn = &mut self.server.db_conn();
        let key = QueryProjectKey::from_hash(conn, &ProjectKeyHash::from(&key), NOW);
        SetupProgress {
            project_key_id: Some(key.expect("No key").id),
            ..approval.progress.clone()
        }
    }
}

async fn send(request: RequestBuilder) -> Response {
    request.send().await.expect("Request failed")
}

/// The token in the body of a sign-in.
async fn token(response: Response, pointer: &str) -> String {
    let body: Value = response.json().await.expect("Invalid body");
    body.pointer(pointer)
        .and_then(Value::as_str)
        .expect("No token")
        .to_owned()
}

/// The status of the registry's answer, and its error's code, if it is one.
async fn answer(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let code = if status.is_success() {
        String::new()
    } else {
        oci_errors(response)
            .await
            .into_iter()
            .map(|(code, _message)| code)
            .collect()
    };
    (status, code)
}

/// The status and the code of an answer of the REST API or of the MCP server.
async fn refusal(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    let code = body.get("error_code").and_then(Value::as_str);
    (status, code.unwrap_or_default().to_owned())
}

fn is(answer: &(StatusCode, String), expected: (StatusCode, &str)) -> bool {
    (answer.0, answer.1.as_str()) == expected
}

fn scopes(scopes: &str) -> OAuthScopes {
    scopes.parse().expect("Invalid scopes")
}

fn push_scope(repository: &str) -> String {
    format!("repository:{repository}:pull,push")
}

// Kills a parent whose credential pushes nothing, one that reads nothing back for the push, a
// credential for another project, a registry with no port, and a password in the server's log.
#[tokio::test]
async fn each_parent_pushes_an_image() {
    let setup = Setup::new().await;
    for parent in PARENTS {
        let made = setup.make(parent, u32::MAX).await;
        let JsonRegistryCredential {
            registry,
            username,
            password,
            creation,
            expiration,
        } = setup.credential(&made.token).await;
        assert_eq!(registry.as_ref(), "localhost:6610");
        assert_eq!(username, setup.project.slug);
        assert_eq!(creation, setup.now());
        assert_eq!(expiration.timestamp() - creation.timestamp(), 30 * 60);

        let password = String::from(password);
        for (by, pointer) in [(Method::GET, "/token"), (Method::POST, "/access_token")] {
            // A project has any number of repositories.
            let repository = format!(
                "{username}/{}-{}",
                format!("{parent:?}").to_ascii_lowercase(),
                by.as_str().to_ascii_lowercase()
            );
            let response = setup
                .sign_in(&by, username.as_ref(), &password, &push_scope(&repository))
                .await;
            assert_eq!(response.status(), StatusCode::OK, "{parent:?} {by}");
            let token = token(response, pointer).await;

            let ping = setup.registry(Method::GET, "", &token).await;
            assert_eq!(ping.status(), StatusCode::OK, "{parent:?} {by}");
            let (layer, manifest) = setup.push(&repository, &token).await;
            // Docker asks for what the registry has before it pushes it.
            for path in [
                format!("{repository}/blobs/{layer}"),
                format!("{repository}/manifests/{manifest}"),
            ] {
                let head = setup.registry(Method::HEAD, &path, &token).await;
                assert_eq!(head.status(), StatusCode::OK, "{parent:?} {by} {path}");
            }

            let log = setup.log.lines().join("\n");
            assert!(!log.contains(&password), "{parent:?} {by}");
            assert!(!log.contains(&token), "{parent:?} {by}");
        }
    }
    setup.server.close().await;
}

// Kills a token that deletes what it pushed, or what another credential did.
#[tokio::test]
async fn a_push_token_deletes_nothing() {
    let setup = Setup::new().await;
    let slug = setup.slug();
    let password = setup.password().await;
    let token = setup.registry_token(&password, &push_scope(slug)).await;
    let (layer, manifest) = setup.push(slug, &token).await;
    let own = setup
        .server
        .oci_pull_push_token(&setup.leader, &setup.project);

    // The tag goes first, as the manifest takes its tags with it.
    for path in [
        format!("{slug}/manifests/v1"),
        format!("{slug}/manifests/{manifest}"),
        format!("{slug}/blobs/{layer}"),
    ] {
        let refused = answer(setup.registry(Method::DELETE, &path, &token).await).await;
        assert!(is(&refused, DENIED), "{path}: {refused:?}");
        let kept = setup.registry(Method::HEAD, &path, &token).await;
        assert_eq!(kept.status(), StatusCode::OK, "{path}");
        let deleted = setup.registry(Method::DELETE, &path, &own).await;
        assert_eq!(deleted.status(), StatusCode::ACCEPTED, "{path}");
    }
    setup.server.close().await;
}

// Kills a pull with no push, a username or a repository of another project at the sign-in, and a
// token that reaches another project's repositories.
#[tokio::test]
async fn a_credential_is_for_pushes_to_its_own_project() {
    let setup = Setup::new().await;
    let slug = setup.slug();
    let other = setup
        .server
        .create_project(&setup.creator, &setup.organization, "Other Project")
        .await;
    let other = other.slug.as_ref();
    let password = setup.password().await;

    for (username, scope, expected) in [
        (slug, format!("repository:{slug}:pull"), DENIED),
        (slug, push_scope(other), DENIED),
        (slug, push_scope("no-such-project"), DENIED),
        (other, push_scope(slug), UNAUTHORIZED),
        (other, push_scope(other), UNAUTHORIZED),
        (setup.leader.email.as_ref(), push_scope(slug), UNAUTHORIZED),
    ] {
        for by in [Method::GET, Method::POST] {
            let response = setup.sign_in(&by, username, &password, &scope).await;
            // The two forms of the endpoint differ in the shape of an error, and not in its status.
            assert_eq!(response.status(), expected.0, "{by} {username} {scope}");
            if by == Method::GET {
                let refused = answer(response).await;
                assert!(is(&refused, expected), "{username} {scope}: {refused:?}");
            }
        }
    }

    // The project's UUID names it too.
    let uuid = setup.project.uuid.to_string();
    let response = setup
        .sign_in(&Method::GET, &uuid, &password, &push_scope(&uuid))
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let token = setup.registry_token(&password, &push_scope(slug)).await;
    for (method, path) in [
        (Method::POST, format!("{other}/blobs/uploads")),
        (Method::PUT, format!("{other}/manifests/v1")),
        (Method::GET, format!("{other}/tags/list")),
        (Method::DELETE, format!("{other}/manifests/v1")),
        (Method::POST, "no-such-project/blobs/uploads".to_owned()),
    ] {
        let refused = answer(setup.registry(method, &path, &token).await).await;
        assert!(is(&refused, DENIED), "{path}: {refused:?}");
    }
    assert!(
        projects(&setup.server)
            .iter()
            .all(|(slug, _)| slug != "no-such-project")
    );
    setup.server.close().await;
}

// Kills a token or a password that goes on to the project which takes a renamed project's slug.
#[tokio::test]
async fn a_credential_does_not_follow_the_slug_to_another_project() {
    let setup = Setup::new().await;
    let slug = setup.slug();
    let password = setup.password().await;
    let token = setup.registry_token(&password, &push_scope(slug)).await;
    let (layer, _) = setup.push(slug, &token).await;
    let response = send(
        setup
            .server
            .client
            .patch(setup.server.api_url(&format!("/v0/projects/{slug}")))
            .headers(setup.server.fresh_session(&setup.creator))
            .json(&json!({ "name": "Renamed Project", "slug": "renamed-project" })),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let heir = setup
        .server
        .create_project(&setup.creator, &setup.organization, "Registry Project")
        .await;
    let heir: &str = heir.slug.as_ref();
    assert_eq!(heir, slug);

    for (method, path) in [
        (Method::POST, format!("{slug}/blobs/uploads")),
        (Method::HEAD, format!("{slug}/blobs/{layer}")),
        (Method::GET, format!("{slug}/tags/list")),
        (Method::PUT, format!("{slug}/manifests/v1")),
    ] {
        let response = setup.registry(method.clone(), &path, &token).await;
        assert_eq!(response.status(), DENIED.0, "{method} {path}");
        // An answer to HEAD has no body
        if method != Method::HEAD {
            let refused = answer(response).await;
            assert!(is(&refused, DENIED), "{method} {path}: {refused:?}");
        }
    }
    let refused = setup.sign_in_status(&password).await;
    assert!(is(&refused, UNAUTHORIZED), "{refused:?}");
    // The project itself has the credential still, by its new name
    let scope = push_scope("renamed-project");
    let response = setup
        .sign_in(&Method::GET, "renamed-project", &password, &scope)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    setup.server.close().await;
}

// `docker login` asks for no repository. Kills a login that is refused, and a token that can do
// more than the sign-in asked for.
#[tokio::test]
async fn a_sign_in_gives_no_more_than_it_asks_for() {
    let setup = Setup::new().await;
    let slug = setup.slug();
    let password = setup.password().await;
    let login = send(
        setup
            .server
            .client
            .get(setup.server.api_url("/v0/auth/oci/token"))
            .query(&[("service", "localhost")])
            .basic_auth(slug, Some(&password)),
    )
    .await;
    assert_eq!(login.status(), StatusCode::OK);
    let login = token(login, "/token").await;
    let push = setup
        .registry_token(&password, &format!("repository:{slug}:push"))
        .await;

    for (token, can_push) in [(login, false), (push, true)] {
        let open = setup.registry(Method::GET, "", &token).await;
        assert_eq!(open.status(), StatusCode::OK, "{can_push}");
        let uploads = format!("{slug}/blobs/uploads");
        let upload = answer(setup.registry(Method::POST, &uploads, &token).await).await;
        if can_push {
            assert_eq!(upload.0, StatusCode::ACCEPTED, "{upload:?}");
        } else {
            assert!(is(&upload, DENIED), "{upload:?}");
        }
        let tags = format!("{slug}/tags/list");
        let tags = answer(setup.registry(Method::GET, &tags, &token).await).await;
        assert!(is(&tags, DENIED), "{can_push}: {tags:?}");
    }
    setup.server.close().await;
}

// Docker keeps the password in its own config. Kills a REST endpoint or an MCP server that takes
// it, or the registry's token, as a bearer, a registry that takes the password with no sign-in, and
// a sign-in with a registry token, which would never end.
#[tokio::test]
async fn nothing_but_the_registry_s_sign_in_takes_the_password() {
    const INVALID: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "invalid_credential");
    let setup = Setup::new().await;
    let Setup {
        server, project, ..
    } = &setup;
    let password = setup.password().await;
    let token = setup
        .registry_token(&password, &push_scope(setup.slug()))
        .await;
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let run = json!({
        "project": project.slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-07-11T06:00:00Z",
        "end_time": "2024-07-11T06:01:00Z",
        "results": ["{}"],
    });
    let upload = json!({ "iteration": 0, "path": "out.txt", "size": 1 });
    let report = "0b7f1e9c-52a4-4c0c-9f0e-6b1a0d6f3c11";
    let path = |path: &str| server.api_url(&format!("/v0/projects/{}{path}", project.slug));

    for secret in [&password, &token] {
        for (what, request) in [
            ("project", server.client.get(path(""))),
            ("keys", server.client.get(path("/keys"))),
            (
                "credential",
                server.client.post(path("/registry/credentials")),
            ),
            (
                "upload",
                server
                    .client
                    .post(path(&format!("/reports/{report}/uploads")))
                    .json(&upload),
            ),
            (
                "run",
                server.client.post(server.api_url("/v0/run")).json(&run),
            ),
            (
                "mcp",
                server.client.post(server.api_url("/mcp")).json(&ping),
            ),
        ] {
            let refused = refusal(send(request.headers(bearer(secret))).await).await;
            assert!(is(&refused, INVALID), "{what}: {refused:?}");
        }
    }

    let refused = answer(setup.registry(Method::GET, "", &password).await).await;
    assert!(is(&refused, UNAUTHORIZED), "{refused:?}");
    let refused = setup.sign_in_status(&token).await;
    assert!(is(&refused, UNAUTHORIZED), "{refused:?}");
    setup.server.close().await;
}

// Kills a password that outlives what it was made with: a sign-out of the CLI, a revoked key, and a
// CI access that a person removed. The registry token of before lasts its 5 minutes.
#[tokio::test]
async fn a_parent_that_ends_stops_the_next_sign_in() {
    let setup = Setup::new().await;
    for parent in PARENTS {
        let made = setup.make(parent, u32::MAX).await;
        // Another one of its kind, of the same person or project, says nothing for it.
        if parent != Parent::CiAccess {
            setup.make(parent, u32::MAX).await;
        }
        let password = String::from(setup.credential(&made.token).await.password);
        let signed_in = setup.sign_in_status(&password).await;
        assert!(is(&signed_in, (StatusCode::OK, "")), "{parent:?}");

        setup.end(&made.end).await;

        let refused = setup.sign_in_status(&password).await;
        assert!(is(&refused, UNAUTHORIZED), "{parent:?}: {refused:?}");
    }
    setup.server.close().await;
}

// Kills a password that outlives its key by the clock alone.
#[tokio::test]
async fn a_key_that_expires_stops_the_next_sign_in() {
    const TTL: u32 = 10 * 60;
    for parent in [Parent::UserKey, Parent::ProjectKey] {
        let setup = Setup::new().await;
        let made = setup.make(parent, TTL).await;
        let password = String::from(setup.credential(&made.token).await.password);
        setup.clock.advance(i64::from(TTL) - 1);
        let signed_in = setup.sign_in_status(&password).await;
        assert!(is(&signed_in, (StatusCode::OK, "")), "{parent:?}");

        setup.clock.advance(1);

        let refused = setup.sign_in_status(&password).await;
        assert!(is(&refused, UNAUTHORIZED), "{parent:?}: {refused:?}");
        setup.server.close().await;
    }
}

// Kills a sign-in of the CLI that outlives the key it was approved with.
#[tokio::test]
async fn a_cli_sign_in_ends_with_the_key_that_approved_it() {
    let setup = Setup::new().await;
    let path = format!("/v0/users/{}/keys", setup.leader.slug);
    let key: JsonUserKeyCreated = setup.created(&path, &json!({ "name": "approver" })).await;
    let grant = seed_cli_grant(
        &setup.server,
        &setup.leader,
        &scopes("user"),
        Some(key.uuid),
        setup.now(),
    );
    let credential = setup.credential(grant.access_token.as_ref()).await;
    let password = String::from(credential.password);
    let signed_in = setup.sign_in_status(&password).await;
    assert!(is(&signed_in, (StatusCode::OK, "")));

    setup
        .end(&End::Delete(format!("{path}/{}", key.uuid)))
        .await;

    let refused = setup.sign_in_status(&password).await;
    assert!(is(&refused, UNAUTHORIZED), "{refused:?}");
    setup.server.close().await;
}

// Kills a password that a person keeps when they lose their role or their account, one of the
// project's own that ends with the person who made it, and a refusal that tells a private project
// from a deleted one.
#[tokio::test]
async fn a_person_who_loses_the_project_stops_their_own_sign_ins() {
    for (is_locked, visibility) in [
        (true, Visibility::Public),
        (false, Visibility::Public),
        (false, Visibility::Private),
    ] {
        let setup = Setup::new().await;
        set_visibility(&setup.server, &setup.project, visibility);
        let mut passwords = Vec::new();
        for parent in PARENTS {
            let made = setup.make(parent, u32::MAX).await;
            passwords.push((
                parent,
                String::from(setup.credential(&made.token).await.password),
            ));
        }
        let Setup {
            server,
            admin,
            leader,
            creator,
            organization,
            ..
        } = &setup;

        let request = if is_locked {
            server
                .client
                .patch(server.api_url(&format!("/v0/users/{}", leader.slug)))
                .headers(server.fresh_session(admin))
                .json(&json!({ "locked": true }))
        } else {
            let path = format!(
                "/v0/organizations/{}/members/{}",
                organization.slug, leader.slug
            );
            server
                .client
                .delete(server.api_url(&path))
                .headers(server.fresh_session(creator))
        };
        let status = send(request).await.status();
        assert!(status.is_success(), "{status}");

        for (parent, password) in passwords {
            let expected = match parent {
                Parent::ProjectKey | Parent::CiAccess => (StatusCode::OK, ""),
                Parent::CliGrant | Parent::UserKey if is_locked || !visibility.is_public() => {
                    UNAUTHORIZED
                },
                Parent::CliGrant | Parent::UserKey => DENIED,
            };
            let signed_in = setup.sign_in_status(&password).await;
            assert!(
                is(&signed_in, expected),
                "{parent:?} {visibility:?}: {signed_in:?}"
            );
        }
        setup.server.close().await;
    }
}

// Kills a password that works past its 30 minutes, and a registry token past its 5.
#[tokio::test]
async fn a_password_lasts_30_minutes_and_a_token_5() {
    let setup = Setup::new().await;
    let password = setup.password().await;
    setup.clock.advance(30 * 60);
    let token = setup
        .registry_token(&password, &push_scope(setup.slug()))
        .await;
    setup.clock.advance(1);
    let refused = setup.sign_in_status(&password).await;
    assert!(is(&refused, UNAUTHORIZED), "{refused:?}");

    // A push goes on with its token.
    setup.clock.advance(5 * 60 - 1);
    let ping = setup.registry(Method::GET, "", &token).await;
    assert_eq!(ping.status(), StatusCode::OK);
    setup.clock.advance(1);
    let refused = answer(setup.registry(Method::GET, "", &token).await).await;
    assert!(is(&refused, UNAUTHORIZED), "{refused:?}");
    setup.server.close().await;
}

// Kills a credential for a request with none, for a credential that would outlive its use here, and
// for one of another project or with no right to create there.
#[tokio::test]
async fn a_credential_needs_a_parent_that_can_push() {
    let setup = Setup::new().await;
    let slug = setup.slug();
    let Setup {
        server,
        creator,
        organization,
        leader,
        ..
    } = &setup;
    let other = server
        .create_project(creator, organization, "Other Project")
        .await;
    let other = other.slug.as_ref();
    let stranger = server.signup("Stranger User", "stranger@example.com").await;
    let stranger = seed_cli_grant(server, &stranger, &scopes("user"), None, setup.now());
    let viewer = server.signup("Viewer User", "viewer@example.com").await;
    grant_project_role(server, &viewer, slug, ProjectRole::Viewer);
    let viewer = seed_cli_grant(server, &viewer, &scopes("user"), None, setup.now());
    let app = seed_oauth_grant(
        server,
        leader,
        &scopes("projects:write"),
        &"http://localhost:6610/mcp"
            .parse()
            .expect("Invalid resource"),
        None,
        setup.now(),
    );
    let key = setup.make(Parent::ProjectKey, u32::MAX).await;
    let job = setup.make(Parent::CiAccess, u32::MAX).await;
    let ci_token = job.token.as_str();

    for (what, headers, project, expected) in [
        (
            "nobody",
            HeaderMap::new(),
            slug,
            (StatusCode::UNAUTHORIZED, "authentication_required"),
        ),
        (
            "a browser session",
            server.fresh_session(leader),
            slug,
            (StatusCode::UNAUTHORIZED, "token_not_accepted"),
        ),
        (
            "a user API token",
            bearer(seed_token(server, leader, "old").token.as_ref()),
            slug,
            (StatusCode::FORBIDDEN, "api_token_not_allowed"),
        ),
        (
            "an outside app",
            bearer(app.access_token.as_ref()),
            slug,
            (StatusCode::UNAUTHORIZED, "token_not_accepted"),
        ),
        (
            "a stranger",
            bearer(stranger.access_token.as_ref()),
            slug,
            (StatusCode::FORBIDDEN, "permission_denied"),
        ),
        (
            "someone who may only view the project",
            bearer(viewer.access_token.as_ref()),
            slug,
            (StatusCode::FORBIDDEN, "permission_denied"),
        ),
        (
            "another project's key",
            bearer(&key.token),
            other,
            (StatusCode::FORBIDDEN, "permission_denied"),
        ),
        (
            "another project's job",
            bearer(ci_token),
            other,
            (StatusCode::FORBIDDEN, "permission_denied"),
        ),
        (
            "a job of a project that is not there",
            bearer(ci_token),
            "no-such-project",
            (StatusCode::NOT_FOUND, "project_not_found"),
        ),
    ] {
        let refused = refusal(setup.ask(headers, project).await).await;
        assert!(is(&refused, expected), "{what}: {refused:?}");
    }
    assert!(
        projects(server)
            .iter()
            .all(|(slug, _)| slug != "no-such-project")
    );
    setup.server.close().await;
}

// Kills an endpoint or a push that claims a project that nobody owns, and a CLI sign-in that has
// the power of a server admin with no admin grant, when it asks or at a later sign-in.
#[tokio::test]
async fn a_credential_claims_no_project() {
    let setup = Setup::new().await;
    let Setup { server, admin, .. } = &setup;
    let slug = "nobodys-project";
    let anonymous = server.oci_public_token(slug, &[OciAction::Push]);
    server.upload_blob(slug, &anonymous, b"first").await;
    let organization = projects(server)
        .into_iter()
        .find_map(|(project, organization)| (project == slug).then_some(organization))
        .expect("No project");
    let is_claimed = async || {
        let path = format!("/v0/organizations/{organization}/members");
        let request = server.client.get(server.api_url(&path));
        let members: Vec<Value> = send(request.headers(server.fresh_session(admin)))
            .await
            .json()
            .await
            .expect("Invalid members");
        !members.is_empty()
    };

    for (user, scope) in [(&setup.leader, "user"), (admin, "user")] {
        let grant = seed_cli_grant(server, user, &scopes(scope), None, setup.now());
        let refused = refusal(setup.ask(bearer(grant.access_token.as_ref()), slug).await).await;
        assert!(
            is(&refused, (StatusCode::FORBIDDEN, "permission_denied")),
            "{refused:?}"
        );
    }

    let grant = seed_cli_grant(server, admin, &scopes("user admin"), None, setup.now());
    let response = setup.ask(bearer(grant.access_token.as_ref()), slug).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let credential: JsonRegistryCredential = response.json().await.expect("Invalid credential");
    let response = setup
        .sign_in(
            &Method::GET,
            slug,
            credential.password.as_ref(),
            &push_scope(slug),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    setup.push(slug, &token(response, "/token").await).await;
    assert!(!is_claimed().await);
    setup.server.close().await;
}

// Kills a password with the power of a server admin whose sign-in of the CLI did not ask for it.
#[tokio::test]
async fn a_password_has_no_more_power_than_its_sign_in() {
    let setup = Setup::new().await;
    let Setup {
        server,
        admin,
        creator,
        organization,
        ..
    } = &setup;
    grant_organization_role(server, admin, organization, Role::Leader);
    let mut passwords = Vec::new();
    for (scope, expected) in [("user", DENIED), ("user admin", (StatusCode::OK, ""))] {
        let grant = seed_cli_grant(server, admin, &scopes(scope), None, setup.now());
        let credential = setup.credential(grant.access_token.as_ref()).await;
        passwords.push((scope, String::from(credential.password), expected));
    }

    let path = format!(
        "/v0/organizations/{}/members/{}",
        organization.slug, admin.slug
    );
    let removal = server
        .client
        .delete(server.api_url(&path))
        .headers(server.fresh_session(creator));
    let status = send(removal).await.status();
    assert!(status.is_success(), "{status}");

    for (scope, password, expected) in passwords {
        let signed_in = setup.sign_in_status(&password).await;
        assert!(is(&signed_in, expected), "{scope}: {signed_in:?}");
    }
    setup.server.close().await;
}

// Kills a sign-in or a push by the project's own credential that its limit does not stop.
#[tokio::test]
async fn a_sign_in_and_a_push_count_as_the_project_s_requests() {
    // The request for the credential, 2 sign-ins, and 1 request to the registry.
    let limits: JsonRateLimiting =
        serde_json::from_value(json!({ "project": { "requests": { "minute": 4 } } }))
            .expect("Invalid rate limiting");
    let setup = Setup::with_options(TestServerOptions {
        rate_limiting: Some(RateLimiting::from(limits)),
        ..TestServerOptions::default()
    })
    .await;
    let token = seed_ci_token(&setup.server, setup.project.uuid, setup.leader.uuid);
    let password = String::from(setup.credential(token.as_ref()).await.password);
    let push = push_scope(setup.slug());
    let token = setup.registry_token(&password, &push).await;
    setup.registry_token(&password, &push).await;
    let ping = setup.registry(Method::GET, "", &token).await;
    assert_eq!(ping.status(), StatusCode::OK);

    let limited = setup.sign_in_status(&password).await;
    assert_eq!(limited.0, StatusCode::TOO_MANY_REQUESTS);
    let limited = setup.registry(Method::GET, "", &token).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    setup.server.close().await;
}

// A project that is deleted ends every password for it.
#[tokio::test]
async fn a_deleted_project_stops_the_next_sign_in() {
    let setup = Setup::new().await;
    let mut passwords = Vec::new();
    for parent in PARENTS {
        let made = setup.make(parent, u32::MAX).await;
        passwords.push(String::from(setup.credential(&made.token).await.password));
    }
    let uuid: ProjectUuid = setup.project.uuid;
    let path = setup.server.api_url(&format!("/v0/projects/{uuid}"));
    let status = send(
        setup
            .server
            .client
            .delete(path)
            .headers(setup.server.fresh_session(&setup.creator)),
    )
    .await
    .status();
    assert!(status.is_success(), "{status}");

    for password in passwords {
        let scope = push_scope(&uuid.to_string());
        let response = setup
            .sign_in(&Method::GET, &uuid.to_string(), &password, &scope)
            .await;
        let refused = answer(response).await;
        assert!(is(&refused, UNAUTHORIZED), "{refused:?}");
    }
    setup.server.close().await;
}

/// The repository of the CI access that a test makes.
const REPOSITORY: &str = "https://github.com/acme/widgets";

/// The setup once it has kept a push that was refused for its project's limit, and nothing else has
/// changed.
fn with_refused_push(approval: &QueryProjectSetup, at: DateTime) -> QueryProjectSetup {
    QueryProjectSetup {
        progress: SetupProgress {
            refusal: Some(StoredJson(SetupRefusal {
                request: SetupRequest::Push,
                code: "rate_limited".to_owned(),
                at,
                repository: None,
            })),
            ..approval.progress.clone()
        },
        modified: at,
        ..approval.clone()
    }
}

// Kills a refused push of the setup's own credential, with a registry credential or with its key alone,
// that is not kept, and one of another member, another key, or the repository that holds the project
// that is.
#[tokio::test]
async fn a_refused_push_of_the_setup_is_kept() {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Of {
        TheSetup,
        /// Another person approved the setup, and it has another key.
        Another,
    }

    let path = |setup: &Setup| format!("{}/blobs/uploads", setup.slug());
    for of in [Of::TheSetup, Of::Another] {
        for parent in PARENTS {
            for by_itself in [false, true] {
                // The access of another repository means that the setup's own waits, as below
                let is_held = of == Of::Another && parent == Parent::CiAccess;
                if is_held || (by_itself && parent != Parent::ProjectKey) {
                    continue;
                }
                let case = format!("{of:?} {parent:?} {by_itself}");
                let (setup, mut approval) = Setup::limited().await;
                let made = setup.make(parent, u32::MAX).await;
                if parent == Parent::ProjectKey && of == Of::TheSetup {
                    approval.progress = setup.key_id(&approval, &made.token);
                }
                if of == Of::Another {
                    let creator = &setup.creator;
                    approval =
                        setup_approval(&setup.server, &setup.project, creator, Some(REPOSITORY));
                }
                let password = if by_itself {
                    made.token
                } else {
                    setup.credential(&made.token).await.password.into()
                };
                let scope = push_scope(setup.slug());
                let token = setup.registry_token(&password, &scope).await;
                setup.write(&approval);
                setup.clock.advance(1);

                setup.spend(&Method::POST, &path(&setup), &token).await;

                let expected = if of == Of::TheSetup {
                    with_refused_push(&approval, setup.now())
                } else {
                    approval.clone()
                };
                assert_eq!(setup.stored(&approval), expected, "{case}");
            }
        }
    }

    // The repository of the job holds the project, and another one waits for it
    let (setup, approval) = Setup::limited().await;
    let waits = QueryProjectSetup {
        wanted: Some(StoredJson(SetupWanted {
            repository: "https://github.com/acme/new".parse().expect("Invalid URL"),
            repository_id: None,
            owner_id: None,
            default_branch: None,
            directory: None,
            push: None,
        })),
        ..approval
    };
    let made = setup.make(Parent::CiAccess, u32::MAX).await;
    let password: String = setup.credential(&made.token).await.password.into();
    let scope = push_scope(setup.slug());
    let token = setup.registry_token(&password, &scope).await;
    setup.write(&waits);
    setup.spend(&Method::POST, &path(&setup), &token).await;
    assert_eq!(setup.stored(&waits), waits);
}

// Kills a request of a push whose refusal is not kept, a delete that is, and a refusal that only the
// image protocol has a code for.
#[tokio::test]
async fn each_request_of_a_push_can_be_refused() {
    let digest = format!("sha256:{}", "a".repeat(64));
    for (method, path, is_kept) in [
        (Method::HEAD, format!("blobs/{digest}"), true),
        (Method::GET, "tags/list".to_owned(), true),
        (Method::POST, "blobs/uploads".to_owned(), true),
        (Method::PUT, "manifests/v1".to_owned(), true),
        (Method::DELETE, format!("blobs/{digest}"), false),
    ] {
        let (setup, mut approval) = Setup::limited().await;
        let made = setup.make(Parent::ProjectKey, u32::MAX).await;
        approval.progress = setup.key_id(&approval, &made.token);
        let scope = push_scope(setup.slug());
        let token = setup.registry_token(&made.token, &scope).await;
        setup.write(&approval);
        let path = format!("{}/{path}", setup.slug());

        // A blob that is not there, or a manifest with no body
        let response = setup.registry(method.clone(), &path, &token).await;
        if method != Method::POST && method != Method::GET {
            assert!(response.status().is_client_error(), "{method}");
        }
        assert_eq!(setup.stored(&approval), approval, "{method}");

        setup.spend(&method, &path, &token).await;
        let expected = if is_kept {
            with_refused_push(&approval, setup.now())
        } else {
            approval.clone()
        };
        assert_eq!(setup.stored(&approval), expected, "{method}");
    }
}

// The bytes of a project's images have a limit of their own, by the day. Kills a chunk of a layer whose
// refusal is not kept.
#[tokio::test]
async fn a_push_over_the_daily_limit_is_kept() {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(json!({ "oci_bandwidth": { "free": 1 } }))
            .expect("Invalid rate limits");
    let setup = Setup::with_options(TestServerOptions {
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    })
    .await;
    let approval = setup_approval(&setup.server, &setup.project, &setup.leader, None);
    setup.write(&approval);
    let made = setup.make(Parent::UserKey, u32::MAX).await;
    let password: String = setup.credential(&made.token).await.password.into();
    let scope = push_scope(setup.slug());
    let token = setup.registry_token(&password, &scope).await;
    let uploads = format!("{}/blobs/uploads", setup.slug());
    let started = setup.registry(Method::POST, &uploads, &token).await;
    let location = started
        .headers()
        .get("location")
        .and_then(|location| location.to_str().ok())
        .expect("No upload");
    let chunk = || {
        send(
            setup
                .server
                .client
                .patch(setup.server.api_url(location))
                .headers(bearer(&token))
                .body("layer"),
        )
    };
    assert_eq!(chunk().await.status(), StatusCode::ACCEPTED);
    assert_eq!(setup.stored(&approval).progress.refusal, None);
    assert_eq!(answer(chunk().await).await.1, "TOOMANYREQUESTS");
    let refusal = setup.stored(&approval).progress.refusal;
    let (request, code) = refusal
        .map(|StoredJson(refusal)| (refusal.request, refusal.code))
        .expect("No refusal");
    assert_eq!(
        (request, code.as_str()),
        (SetupRequest::Push, "bandwidth_limit")
    );
}
