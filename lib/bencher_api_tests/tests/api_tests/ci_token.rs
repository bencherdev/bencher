#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! What a job's CI token opens. Every operation refuses it but those that a list here names.

use std::{collections::HashSet, fs, path::Path, sync::Arc};

use bencher_api_tests::{
    TestServer, TestServerOptions, TestUser, bearer,
    github::{self, GitHubServer, Issuer, job_claims, key_set},
    helpers::{OAUTH_ISSUER, OAUTH_SIGNING_KEY, seed_oauth_authorization},
};
use bencher_json::{Clock, DateTime, system::config::JsonOAuthServer};
use bencher_schema::context::OAuthServer;
use http::{StatusCode, header::WWW_AUTHENTICATE};
use reqwest::{Method, RequestBuilder};
use serde_json::{Value, json};

/// The operations that take a CI token, for its own project.
pub(super) const ALLOWED: [&str; 11] = [
    "proj_artifact_upload_get",
    "proj_artifact_upload_patch",
    "proj_artifact_upload_post",
    "proj_artifact_upload_put",
    // It archives the branch and changes nothing else of it.
    ARCHIVE,
    "proj_branches_get",
    "proj_job_get",
    // It is good for a push to the project's images alone.
    "proj_registry_credential_post",
    "proj_report_get",
    "project_get",
    "run_post",
];
const ARCHIVE: &str = "proj_branch_patch";

/// The operations that read no credential, so a request with a CI token is one without it.
const NO_CREDENTIAL: [&str; 9] = [
    "bar_get",
    // A job proves itself by the token of GitHub's in the body.
    "proj_ci_token_post",
    "root_server_stats_post",
    "server_health_get",
    "server_root_get",
    "server_spec_get",
    "server_startup_stats_get",
    "server_stats_post",
    "server_version_get",
];

/// The operations that take a credential of their own kind, which a CI token is not.
const OTHER_CREDENTIAL: [&str; 1] = [
    // A runner's key. It is read only once the channel is open, which this request does not do, so
    // the test of the channel's refusals in `api_runners` sends a CI token too.
    "runner_channel",
];

const NOW: DateTime = DateTime::TEST;
const CONSOLE_URL: &str = "https://bencher.example.com";
const REPOSITORY: &str = "octo-cat/hello-world";
const REPOSITORY_ID: u64 = 1_296_269;
const OWNER_ID: u64 = 583_231;
/// An ID of nothing on the server.
const NO_UUID: &str = "0b7f1e9c-52a4-4c0c-9f0e-6b1a0d6f3c11";

/// A job in CI that has just got its token, for a public project.
struct Job {
    server: TestServer,
    user: TestUser,
    organization: String,
    project: String,
    token: String,
}

impl Job {
    async fn new(oauth: bool) -> Self {
        let issuer = Issuer::new("key");
        let github = GitHubServer::start(vec![
            key_set(&[issuer.jwk()]),
            (404, r#"{"message": "Not Found"}"#.to_owned()),
        ])
        .await;
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(Clock::Custom(Arc::new(|| NOW))),
            console_url: Some(CONSOLE_URL.parse().expect("Invalid console URL")),
            github_actions: Some(Arc::new(github::actions(github.base()))),
            oauth: oauth.then(openid_provider),
            cloud_routes: true,
            ..TestServerOptions::default()
        })
        .await;
        // A server admin, whose power the token must not have.
        let user = server.signup("Admin User", "admin@example.com").await;
        let organization = server.create_org(&user, "CI Org").await;
        let project = server
            .create_project(&user, &organization, "CI Project")
            .await;
        let path = format!("/v0/projects/{}/ci", project.slug);
        let (status, body) = answer(
            server
                .client
                .put(server.api_url(&path))
                .headers(server.fresh_session(&user))
                .json(&json!({
                    "repository": REPOSITORY,
                    "repository_id": REPOSITORY_ID,
                    "owner_id": OWNER_ID,
                })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let claims = job_claims(server.context().github_actions.issuer(), CONSOLE_URL, NOW);
        let (status, body) = answer(
            server
                .client
                .post(server.api_url(&format!("{path}/tokens")))
                .json(&json!({ "token": issuer.token(&claims) })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let body: Value = serde_json::from_str(&body).expect("Invalid body");
        Self {
            user,
            organization: organization.slug.to_string(),
            project: project.slug.to_string(),
            token: text(&body, "/token").expect("No token").to_owned(),
            server,
        }
    }

    /// The path's parameter for the token's own project, or a valid one that names nothing.
    fn path_param(&self, name: &str) -> String {
        match name {
            "project" => self.project.clone(),
            "organization" => self.organization.clone(),
            "user" => self.user.slug.to_string(),
            "permission" => "view".to_owned(),
            "benchmark" | "branch" | "measure" | "runner" | "spec" | "testbed" => {
                "no-such-slug".to_owned()
            },
            _ => NO_UUID.to_owned(),
        }
    }

    /// The request that the published operation takes, with no credential.
    fn request(&self, operation: &Operation) -> RequestBuilder {
        let Operation {
            id,
            method,
            path,
            parameters,
        } = operation;
        let mut path = path.clone();
        let mut query = Vec::new();
        for parameter in parameters {
            let name = text(parameter, "/name").expect("No name");
            if text(parameter, "/in") == Some("path") {
                path = path.replace(&format!("{{{name}}}"), &self.path_param(name));
            } else if parameter.get("required") == Some(&Value::Bool(true)) {
                let value = match text(parameter, "/schema/type") {
                    Some("integer" | "number") => "0",
                    Some(_) => NO_UUID,
                    // The one named type of a required query parameter is a boolean's.
                    None => "true",
                };
                query.push((name, value));
            }
        }
        let request = self
            .server
            .client
            .request(method.clone(), self.server.api_url(&path))
            .query(&query);
        if *method == Method::GET {
            request
        } else if id == ARCHIVE {
            request.json(&json!({ "archived": true }))
        } else {
            request.json(&json!({}))
        }
    }
}

/// An OAuth server that signs ID tokens, so every route of OAuth reads its credential.
fn openid_provider() -> OAuthServer {
    let config = json!({ "issuer": OAUTH_ISSUER, "signing_key": OAUTH_SIGNING_KEY });
    serde_json::from_value::<JsonOAuthServer>(config)
        .expect("Invalid OAuth config")
        .try_into()
        .expect("Invalid OAuth server")
}

/// A published operation, as the API's own spec has it.
struct Operation {
    id: String,
    method: Method,
    path: String,
    parameters: Vec<Value>,
}

/// Every published operation but the `OPTIONS` ones.
fn operations() -> Vec<Operation> {
    let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../services/api/openapi.json");
    let spec = fs::read_to_string(spec).expect("Failed to read the spec");
    let spec: Value = serde_json::from_str(&spec).expect("Invalid spec");
    let paths = spec
        .get("paths")
        .and_then(Value::as_object)
        .expect("No paths");
    paths
        .iter()
        .flat_map(|(path, methods)| {
            let methods = methods.as_object().expect("No methods");
            methods
                .iter()
                .filter(|(method, _)| *method != "options")
                .map(|(method, operation)| Operation {
                    id: text(operation, "/operationId")
                        .expect("No operation ID")
                        .to_owned(),
                    method: method.to_uppercase().parse().expect("Invalid method"),
                    path: path.clone(),
                    parameters: operation
                        .get("parameters")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                })
        })
        .collect()
}

async fn answer(request: RequestBuilder) -> (StatusCode, String) {
    let response = request.send().await.expect("Request failed");
    let status = response.status();
    let body = response.text().await.expect("Failed to read the body");
    (status, body)
}

fn text<'v>(value: &'v Value, pointer: &str) -> Option<&'v str> {
    value.pointer(pointer).and_then(Value::as_str)
}

/// The code of a refusal: the API's own, the registry's, or OAuth's.
fn error_code(body: &str) -> String {
    let body: Value = serde_json::from_str(body).unwrap_or_default();
    ["/error_code", "/errors/0/code", "/error"]
        .into_iter()
        .find_map(|pointer| text(&body, pointer))
        .unwrap_or_default()
        .to_owned()
}

// Kills an operation, new or old, that takes a CI token without a word here about why, one that
// reads its request before it refuses the token, and a list that names no operation, or one twice.
#[tokio::test]
async fn an_operation_refuses_a_ci_token_unless_it_is_listed() {
    let job = Job::new(false).await;
    let operations = operations();
    let published: HashSet<_> = operations
        .iter()
        .map(|operation| operation.id.as_str())
        .collect();
    let mut listed = HashSet::new();
    for id in ALLOWED
        .iter()
        .chain(&NO_CREDENTIAL)
        .chain(&OTHER_CREDENTIAL)
    {
        assert!(published.contains(id), "No operation is ({id})");
        assert!(listed.insert(*id), "({id}) is listed twice");
    }

    let mut strays = Vec::new();
    for operation in &operations {
        let id = operation.id.as_str();
        let (status, body) = answer(job.request(operation).headers(bearer(&job.token))).await;
        let refused =
            status == StatusCode::FORBIDDEN && error_code(&body) == "ci_token_not_allowed";
        let as_listed = if NO_CREDENTIAL.contains(&id) {
            let (without, _) = answer(job.request(operation)).await;
            status == without
        } else if OTHER_CREDENTIAL.contains(&id) {
            !refused && !status.is_success()
        } else {
            refused != ALLOWED.contains(&id)
        };
        if !as_listed {
            strays.push(format!("{id}: {status} {}", error_code(&body)));
        }
    }

    assert!(
        strays.is_empty(),
        "Operations that answer a CI token in another way than their list says:\n{}",
        strays.join("\n")
    );
    job.server.close().await;
}

// The same for the routes that the API's spec leaves out, which each answer in their own way. Kills
// one that takes the token, and an MCP refusal that asks a job to sign in.
#[tokio::test]
async fn an_unpublished_route_refuses_a_ci_token() {
    const NOT_ALLOWED: (StatusCode, &str) = (StatusCode::FORBIDDEN, "ci_token_not_allowed");
    // Docker asks for a registry token when it sees this answer.
    const NO_REGISTRY_TOKEN: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "UNAUTHORIZED");
    const NOT_CONFIGURED: (StatusCode, &str) = (StatusCode::NOT_FOUND, "oauth_not_configured");
    const NO_CODE: (StatusCode, &str) = (StatusCode::OK, "");
    // Every credential that cannot approve an app gets this one answer.
    const NO_APPROVER: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "invalid_credential");
    for oauth in [true, false] {
        let job = Job::new(oauth).await;
        let Job {
            server, project, ..
        } = &job;
        let authorization = seed_oauth_authorization(server, NOW);
        let authorization = format!("/v0/oauth/authorizations/{authorization}");
        let get = |path: &str| server.client.get(server.api_url(path));
        let post = |path: &str, body: &Value| server.client.post(server.api_url(path)).json(body);
        let console = |page: &str| get(&format!("/v0/console/projects/{project}{page}"));
        let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
        let user_info = if oauth {
            (StatusCode::UNAUTHORIZED, "invalid_token")
        } else {
            NOT_CONFIGURED
        };

        for (route, request, expected) in [
            ("mcp", post("/mcp", &ping), NOT_ALLOWED),
            ("registry", get("/v2/"), NO_REGISTRY_TOKEN),
            ("user info", get("/oauth/userinfo"), user_info),
            // The page of a request to connect is open to anyone who has its address.
            ("view a request", get(&authorization), NO_CODE),
            (
                "answer a request",
                post(&authorization, &json!({ "approve": true })),
                NO_APPROVER,
            ),
            (
                "setup options",
                get(&format!("{authorization}/setup")),
                NOT_ALLOWED,
            ),
            (
                "new code",
                server
                    .client
                    .post(server.api_url(&format!("{authorization}/code"))),
                NOT_ALLOWED,
            ),
            ("console project", console(""), NOT_ALLOWED),
            ("console runs", console("/runs"), NOT_ALLOWED),
            ("console alerts", console("/alerts"), NOT_ALLOWED),
            ("console plots", console("/plots"), NOT_ALLOWED),
        ] {
            let response = request
                .headers(bearer(&job.token))
                .send()
                .await
                .expect("Request failed");
            let status = response.status();
            let is_challenged = response.headers().contains_key(WWW_AUTHENTICATE);
            let body = response.text().await.expect("Failed to read the body");
            let what = format!("{route} with OAuth {oauth}: {body}");
            assert_eq!((status, error_code(&body).as_str()), expected, "{what}");
            // Only a client of the registry or of an app gets a new token on its own.
            let has_challenge = matches!(expected.1, "UNAUTHORIZED" | "invalid_token");
            assert_eq!(is_challenged, has_challenge, "{what}");
        }

        let scope = format!("repository:{project}:pull,push");
        let login = get("/v0/auth/oci/token")
            .query(&[("service", "registry"), ("scope", scope.as_str())])
            .basic_auth(project, Some(&job.token));
        let (status, body) = answer(login).await;
        assert_eq!(
            (status, error_code(&body).as_str()),
            NO_REGISTRY_TOKEN,
            "{body}"
        );
        job.server.close().await;
    }
}
