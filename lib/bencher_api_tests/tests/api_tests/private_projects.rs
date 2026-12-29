#![cfg(feature = "plus")]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! A private project answers a caller without access exactly as a project that does not exist, on
//! every endpoint that takes a project: the same status, headers, and body, but for the name that
//! the caller sent and the request ID.

use std::sync::Arc;

use bencher_api::api::Api;
use bencher_api_tests::{
    TestProject, TestServer, TestServerOptions, TestUser, bearer, github,
    helpers::{github_client, projects, set_visibility},
};
use bencher_endpoint::Registrar as _;
use bencher_json::{ProjectKeyUuid, ProjectUuid, project::Visibility};
use bencher_schema::{model::organization::OrganizationId, schema};
use bencher_token::{OciAction, RegistryParent};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::ApiDescription;
use reqwest::{
    Method, RequestBuilder, StatusCode,
    header::{CONTENT_LENGTH, DATE, HeaderMap},
};
use serde_json::{Value, json};

/// The path variable that names a project.
const PROJECT: &str = "project";
/// Every other path variable of the API. None of them names a project.
const OTHERS: [&str; 28] = [
    "alert",
    "artifact",
    "authorization",
    "benchmark",
    "branch",
    "changepoint",
    "grant",
    "invite",
    "job",
    "key",
    "measure",
    "metric",
    "organization",
    "permission",
    "plot",
    "provider",
    "report",
    "runner",
    "server",
    "spec",
    "sso",
    "testbed",
    "threshold",
    "token",
    "upload",
    "user",
    "variant",
    "version",
];
/// The registry's endpoints hide each route in 1 path variable, so
/// [`the_registry_answers_for_a_private_project_as_for_a_missing_one`] names them.
pub(super) const REGISTRY: &str = "/v2/{name}/{path}";
/// The endpoint that says whether the caller has a permission, which is a "no" in place of an error.
const ALLOWED: &str = "proj_allowed_get";
/// The endpoint that gives a job a token. It reads GitHub's token of the job before it looks for the
/// project, and `a_project_that_gives_no_access_looks_like_none` in `api_projects` sends it one.
pub(super) const EXCHANGE: &str = "proj_ci_token_post";
/// The code of the answer for a missing project.
const NOT_FOUND: &str = "project_not_found";
/// The digest of an empty JSON object, which no project holds.
const DIGEST: &str = "sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
/// Names nothing in any project.
const NOTHING: &str = "00000000-0000-4000-8000-000000000000";
/// What each query needs to parse, all of it on every request.
pub(super) const QUERY: &str = "branches=00000000-0000-4000-8000-000000000000\
    &testbeds=00000000-0000-4000-8000-000000000000\
    &benchmarks=00000000-0000-4000-8000-000000000000\
    &measures=00000000-0000-4000-8000-000000000000\
    &offset=0";

// Walks the API as the server registers it, so an endpoint added later is here too. Kills an
// endpoint that refuses a caller without access in its own words, or that looks a project up and
// says so before it checks the caller.
#[tokio::test]
async fn every_endpoint_answers_for_a_private_project_as_for_a_missing_one() {
    let hidden = Hidden::new().await;
    let mut api = ApiDescription::new();
    Api::register(&mut api, false, true).expect("Failed to register the API");
    let router = api.into_router();

    let mut walked = 0;
    for (path, method, endpoint) in router.endpoints(None) {
        if path == REGISTRY || !names_a_project(&path) {
            continue;
        }
        walked += 1;
        let method: Method = method.parse().expect("Invalid method");
        let bodies = hidden.bodies(&method);
        for name in hidden.names() {
            let mut answers = Vec::new();
            for (caller, body) in CALLERS
                .into_iter()
                .flat_map(|caller| bodies.iter().map(move |body| (caller, body)))
            {
                let what = format!("{method} {path} by {caller:?}");
                let answer = name.answer(what, |project| {
                    let url = format!("{}?{QUERY}", fill(&path, project));
                    let request = hidden.request(&method, &url, hidden.headers(caller));
                    match body {
                        Some(body) => request.json(body),
                        None => request,
                    }
                });
                answers.push(answer.await);
            }
            assert!(
                [ALLOWED, EXCHANGE].contains(&endpoint.operation_id.as_str())
                    || answers.iter().any(|answer| answer.body.contains(NOT_FOUND)),
                "{method} {path} never looked for the project, so give `QUERY` or `Hidden::body` \
                 what it needs to parse: {answers:#?}"
            );
        }
    }
    assert!(walked > 80, "Walked only {walked} endpoints");
}

// Kills a tool whose text tells a private project from a missing one.
#[tokio::test]
async fn every_mcp_tool_answers_for_a_private_project_as_for_a_missing_one() {
    let hidden = Hidden::new().await;
    let mut walked = 0;
    for tool in hidden.tools().await {
        if tool.pointer("/inputSchema/properties/project").is_none() {
            continue;
        }
        walked += 1;
        let (tool, arguments) = hidden.call(&tool);
        let mut answers = Vec::new();
        for name in hidden.names() {
            for caller in CALLERS {
                let answer = name.answer(format!("{tool} by {caller:?}"), |project| {
                    let mut arguments = arguments.clone();
                    arguments[PROJECT] = json!(project);
                    let params = json!({ "name": tool, "arguments": arguments });
                    hidden.mcp(caller, "tools/call", &params)
                });
                answers.push(answer.await);
            }
        }
        assert!(
            answers
                .iter()
                .any(|answer| answer.body.contains("Project may be private")),
            "{tool} never looked for the project, so give `Hidden::body` what it needs to parse: \
             {answers:#?}"
        );
    }
    assert!(walked > 30, "Walked only {walked} tools");
}

// A run that would not make a missing project, as its name is a UUID, or it says no context to name
// the project by, or its key is bound to a project. Kills a run that tells a private project from a
// missing one, and one that makes a project for the asking.
#[tokio::test]
async fn a_run_answers_for_a_private_project_as_for_a_missing_one() {
    let hidden = Hidden::new().await;
    let before = projects(&hidden.server).len();
    for name in hidden.names() {
        for caller in CALLERS {
            for target in [Target::Project, Target::ProjectInContext, Target::Image] {
                if matches!(target, Target::ProjectInContext) && name.makes_a_project(caller) {
                    continue;
                }
                let answer = name
                    .answer(format!("a run of {target:?} by {caller:?}"), |project| {
                        hidden.run(caller, target, project)
                    })
                    .await;
                assert!(answer.status.is_client_error(), "{answer:?}");
            }
        }
    }
    assert_eq!(
        projects(&hidden.server).len(),
        before,
        "a run made a project"
    );
}

// A run that would make a project of a free name cannot make one of a taken name, so it says that
// the name is taken. Kills an answer that holds more of the private project than the name that the
// caller sent, and a run that makes a project beside it.
#[tokio::test]
async fn a_run_that_would_make_the_private_project_says_only_that_its_name_is_taken() {
    let hidden = Hidden::new().await;
    let before = projects(&hidden.server).len();
    hidden.assert_a_run_says_only_that_the_name_is_taken().await;
    assert_eq!(
        projects(&hidden.server).len(),
        before,
        "a run made a project"
    );
}

// A private project whose organization has no member takes no run and no push, answers as any other
// private project, and its organization stays without a member.
#[tokio::test]
async fn a_private_project_without_members_is_open_to_nobody() {
    let hidden = Hidden::new().await;
    hidden.remove_the_members();
    for name in hidden.names() {
        for caller in CALLERS {
            let run = name.answer(format!("a run by {caller:?}"), |project| {
                hidden.run(caller, Target::Project, project)
            });
            run.await;
            for method in [Method::GET, Method::DELETE] {
                let image = name.answer(format!("{method} an image by {caller:?}"), |project| {
                    hidden.registry(caller, &method, project, "manifests/v1")
                });
                image.await;
            }
            let push = hidden.registry(caller, &Method::POST, &name.private, "blobs/uploads");
            let push = Answer::to(push, &name.private).await;
            assert!(push.status.is_client_error(), "{caller:?}: {push:?}");
        }
    }
    hidden.assert_a_run_says_only_that_the_name_is_taken().await;
    assert_eq!(
        hidden
            .server
            .project_organization_roles(hidden.private.slug.as_ref()),
        0,
        "the organization has a member"
    );
}

// Kills a registry route that tells a private project from a missing one, or whose challenge names
// the project that a UUID belongs to.
#[tokio::test]
async fn the_registry_answers_for_a_private_project_as_for_a_missing_one() {
    let hidden = Hidden::new().await;
    let routes = registry_routes();
    for name in hidden.names() {
        for (method, route, makes) in &routes {
            let mut answers = Vec::new();
            for caller in CALLERS {
                if *makes && name.makes_a_project(caller) {
                    continue;
                }
                let what = format!("{method} {route} by {caller:?}");
                let answer = name.answer(what, |project| {
                    hidden.registry(caller, method, project, route)
                });
                answers.push(answer.await);
            }
            assert!(
                answers
                    .iter()
                    .any(|answer| answer.status == StatusCode::NOT_FOUND),
                "{method} {route} never looked for the project: {answers:#?}"
            );
        }
    }
}

// Kills a token endpoint that refuses a push to a private project, and grants one to a missing one.
// A token grants nothing by itself: each request that presents it is checked.
#[tokio::test]
async fn a_registry_token_answers_for_a_private_project_as_for_a_missing_one() {
    let hidden = Hidden::new().await;
    for name in hidden.names() {
        for actions in ["pull", "push", "pull,push"] {
            for caller in CALLERS {
                let what = format!("a token to {actions} by {caller:?}");
                let ask = |project: &str| {
                    let url =
                        format!("/v0/auth/oci/token?scope=repository:{project}/image:{actions}");
                    let request = hidden.request(&Method::GET, &url, HeaderMap::new());
                    match caller {
                        Caller::Nobody => request,
                        Caller::Outsider => {
                            request.basic_auth(&hidden.outsider.email, Some(&hidden.outsider.token))
                        },
                        Caller::Key => request.basic_auth(&hidden.own.slug, Some(&hidden.key)),
                    }
                };
                let missing = Answer::to(ask(&name.missing), &name.missing).await;
                if missing.status.is_success() {
                    // Each token is its own.
                    let private = Answer::to(ask(&name.private), &name.private).await;
                    assert_eq!(private.status, missing.status, "{what}: {private:?}");
                } else {
                    name.answer(what, ask).await;
                }
            }
        }
    }
}

// A push that would make a project of a free name cannot make one of a taken name. Kills an answer
// that holds more of the private project than the name that the caller sent.
#[tokio::test]
async fn a_push_that_would_make_the_private_project_says_only_that_it_is_refused() {
    let hidden = Hidden::new().await;
    let slug: &str = hidden.private.slug.as_ref();
    for (caller, status) in [
        (Caller::Nobody, StatusCode::UNAUTHORIZED),
        (Caller::Outsider, StatusCode::FORBIDDEN),
    ] {
        let push = hidden.registry(caller, &Method::POST, slug, "blobs/uploads");
        let answer = Answer::to(push, slug).await;
        assert_eq!(answer.status, status, "{caller:?}: {answer:?}");
        hidden.assert_tells_nothing(&answer);
    }
}

/// Who asks for the private project, without access to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Caller {
    Nobody,
    /// A signed-in user who is no member of the project's organization.
    Outsider,
    /// The key of another project.
    Key,
}

pub(super) const CALLERS: [Caller; 3] = [Caller::Nobody, Caller::Outsider, Caller::Key];

/// How a run names its project.
#[derive(Debug, Clone, Copy)]
enum Target {
    Project,
    ProjectInContext,
    Image,
}

/// The name of the private project, and one of the same form that no project has.
struct Name {
    form: Form,
    private: String,
    missing: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Form {
    Slug,
    Uuid,
}

impl Name {
    /// The answer for the missing project, which must be the one for the private project too.
    async fn answer<F>(&self, what: String, request: F) -> Answer
    where
        F: Fn(&str) -> RequestBuilder,
    {
        let private = Answer::to(request(&self.private), &self.private).await;
        let missing = Answer::to(request(&self.missing), &self.missing).await;
        assert_eq!(private, missing, "{what} with a {:?}", self.form);
        missing
    }

    /// Whether a run or a push makes a project of this name if it is free: a slug, unless a key
    /// binds its caller to a project.
    fn makes_a_project(&self, caller: Caller) -> bool {
        self.form == Form::Slug && caller != Caller::Key
    }
}

/// A server with a private project, and callers who have no access to it.
pub(super) struct Hidden {
    pub server: TestServer,
    pub organization: String,
    pub private: TestProject,
    pub outsider: TestUser,
    /// The outsider's own project, which the key is of.
    pub own: TestProject,
    pub key: String,
}

impl Hidden {
    #[expect(clippy::expect_used, reason = "test helper")]
    pub(super) async fn new() -> Self {
        // A GitHub that refuses every request, since none of these gets that far.
        let github: url::Url = "http://127.0.0.1:1".parse().expect("Invalid base");
        let server = TestServer::new_with_options(TestServerOptions {
            cloud_routes: true,
            github_client: Some(github_client().with_base_url(github.clone())),
            github_app: Some(Arc::new(github::app(github))),
            ..TestServerOptions::default()
        })
        .await;
        // The first user is the server admin, who has access to every project.
        let owner = server.signup("Hidden Owner", "owner@example.com").await;
        let organization = server.create_org(&owner, "Hidden Org").await;
        let private = server
            .create_project(&owner, &organization, "Hidden Project")
            .await;
        set_visibility(&server, &private, Visibility::Private);

        let outsider = server.signup("Outsider", "outsider@example.com").await;
        let own_organization = server.create_org(&outsider, "Outside Org").await;
        let own = server
            .create_project(&outsider, &own_organization, "Outside Project")
            .await;
        let key = server
            .create_project_key(&outsider, &own, "Outside Key")
            .await
            .key
            .as_ref()
            .to_owned();
        Self {
            server,
            organization: organization.uuid.to_string(),
            private,
            outsider,
            own,
            key,
        }
    }

    fn names(&self) -> [Name; 2] {
        [
            Name {
                form: Form::Slug,
                private: self.private.slug.to_string(),
                missing: "missing-project".to_owned(),
            },
            Name {
                form: Form::Uuid,
                private: self.private.uuid.to_string(),
                missing: ProjectUuid::new().to_string(),
            },
        ]
    }

    /// The headers of the caller, whose session is fresh, so it may do what needs a new sign-in.
    fn headers(&self, caller: Caller) -> HeaderMap {
        match caller {
            Caller::Nobody => HeaderMap::new(),
            Caller::Outsider => self.server.fresh_session(&self.outsider),
            Caller::Key => bearer(&self.key),
        }
    }

    pub(super) fn request(
        &self,
        method: &Method,
        path: &str,
        headers: HeaderMap,
    ) -> RequestBuilder {
        self.server
            .client
            .request(method.clone(), self.server.api_url(path))
            .headers(headers)
    }

    /// The bodies to try on an endpoint. Some updates refuse a field that they do not know, so each
    /// endpoint gets few of them too.
    pub(super) fn bodies(&self, method: &Method) -> Vec<Option<Value>> {
        if method == Method::GET {
            vec![None]
        } else {
            vec![
                Some(self.body()),
                Some(json!({ "name": "Anything" })),
                Some(json!({ "parameters": {} })),
                Some(json!({ "test": "t_test", "upper_boundary": 0.99 })),
                Some(json!({
                    "branch": "main",
                    "testbed": "localhost",
                    "measure": "latency",
                    "test": "t_test",
                    "upper_boundary": 0.99,
                })),
                // All that a job may change of a branch.
                Some(json!({ "archived": true })),
                Some(json!({})),
            ]
        }
    }

    /// What each JSON body needs to parse, all of it in every request.
    fn body(&self) -> Value {
        json!({
            "name": "Anything",
            "units": "seconds",
            "status": "active",
            "filter": {},
            // A JSON Web Token that grants nothing.
            "grant": self.server.oci_public_token("nothing", &[]),
            "state": self.server.oci_public_token("nothing", &[]),
            "branch": "main",
            "testbed": "localhost",
            "measure": "latency",
            "start_time": "2026-01-01T00:00:00Z",
            "end_time": "2026-01-01T00:00:00Z",
            "results": [r#"{"bench": {"latency": {"value": 1.0}}}"#],
            "branches": [NOTHING],
            "testbeds": [NOTHING],
            "benchmarks": [NOTHING],
            "measures": [NOTHING],
            "lower_value": false,
            "upper_value": false,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 1,
            "iteration": 0,
            "path": "file.txt",
            "size": 1,
            "digest": DIGEST,
            "repository": "octo-cat/hello-world",
            "closed": true,
        })
    }

    /// The tools of the MCP server.
    #[expect(clippy::expect_used, reason = "test helper")]
    pub(super) async fn tools(&self) -> Vec<Value> {
        let tools: Value = self
            .mcp(Caller::Nobody, "tools/list", &json!({}))
            .send()
            .await
            .expect("Request failed")
            .json()
            .await
            .expect("Failed to parse the tools");
        tools
            .pointer("/result/tools")
            .and_then(Value::as_array)
            .expect("No tools")
            .clone()
    }

    /// The name of the tool, and the arguments that it needs to parse.
    #[expect(
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "test helper reading and writing JSON"
    )]
    pub(super) fn call(&self, tool: &Value) -> (String, Value) {
        let body = self.body();
        let mut arguments: Value = tool
            .pointer("/inputSchema/required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|required| {
                let value = body.get(required).cloned();
                (required, value.unwrap_or(json!(NOTHING)))
            })
            .collect();
        let tool = tool["name"].as_str().expect("A tool without a name");
        match tool {
            // These need a model too, which their schemas cannot say.
            "create_threshold" | "update_threshold" => {
                arguments["test"] = json!("t_test");
                arguments["upper_boundary"] = json!(0.99);
            },
            // This one takes each list as 1 string, as its endpoint's query does.
            "query_perf" => {
                for list in ["branches", "testbeds", "benchmarks", "measures"] {
                    arguments[list] = json!(NOTHING);
                }
            },
            _ => {},
        }
        (tool.to_owned(), arguments)
    }

    pub(super) fn mcp(&self, caller: Caller, method: &str, params: &Value) -> RequestBuilder {
        // The MCP server reads no cookie.
        let headers = match caller {
            Caller::Outsider => bearer(&self.outsider.token),
            Caller::Nobody | Caller::Key => self.headers(caller),
        };
        self.request(&Method::POST, "/mcp", headers)
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
    }

    #[expect(clippy::indexing_slicing, reason = "test helper writing JSON")]
    fn run(&self, caller: Caller, target: Target, project: &str) -> RequestBuilder {
        let mut run = self.body();
        match target {
            Target::Project => run[PROJECT] = json!(project),
            Target::ProjectInContext => {
                run[PROJECT] = json!(project);
                // The server names a project that it makes from the context.
                run["context"] = json!({ "bencher.dev/v0/repo/name": "hidden" });
            },
            Target::Image => {
                run["job"] = json!({ "image": format!("localhost/{project}:v1") });
            },
        }
        self.request(&Method::POST, "/v0/run", self.headers(caller))
            .json(&run)
    }

    /// A request with the caller's token for the repository of `project` and every action.
    #[expect(clippy::expect_used, reason = "test helper")]
    pub(super) fn registry(
        &self,
        caller: Caller,
        method: &Method,
        project: &str,
        route: &str,
    ) -> RequestBuilder {
        let actions = [OciAction::Pull, OciAction::Push];
        let token = match caller {
            Caller::Nobody => self.server.oci_public_token(project, &actions),
            Caller::Outsider => self.server.oci_token(&self.outsider, project, &actions),
            Caller::Key => self
                .server
                .token_key()
                .new_oci_project(
                    self.own.uuid,
                    RegistryParent::ProjectKey(ProjectKeyUuid::new()),
                    u32::MAX,
                    Some(project.to_owned()),
                    actions.to_vec(),
                )
                .expect("Failed to make a project's registry token")
                .into(),
        };
        self.request(method, &format!("/v2/{project}/{route}"), bearer(&token))
    }

    /// Take every member out of the private project's organization.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn remove_the_members(&self) {
        let mut conn = self.server.db_conn();
        let organization = schema::project::table
            .filter(schema::project::uuid.eq(self.private.uuid))
            .select(schema::project::organization_id)
            .first::<OrganizationId>(&mut conn)
            .expect("Failed to find the organization");
        diesel::delete(
            schema::organization_role::table
                .filter(schema::organization_role::organization_id.eq(organization)),
        )
        .execute(&mut conn)
        .expect("Failed to remove the members");
    }

    /// A run that would make a project of the private one's name, if it were free.
    async fn assert_a_run_says_only_that_the_name_is_taken(&self) {
        let slug: &str = self.private.slug.as_ref();
        for (caller, status) in [
            (Caller::Nobody, StatusCode::UNAUTHORIZED),
            (Caller::Outsider, StatusCode::FORBIDDEN),
        ] {
            let run = self.run(caller, Target::ProjectInContext, slug);
            let answer = Answer::to(run, slug).await;
            assert_eq!(answer.status, status, "{caller:?}: {answer:?}");
            assert!(answer.body.contains("already been claimed"), "{answer:?}");
            self.assert_tells_nothing(&answer);
        }
    }

    /// The answer holds nothing of the private project but the name that the caller sent.
    fn assert_tells_nothing(&self, answer: &Answer) {
        let answer = format!("{answer:?}");
        for told in [
            self.private.uuid.to_string(),
            self.organization.clone(),
            "organization_id".to_owned(),
        ] {
            assert!(!answer.contains(&told), "{told} in {answer}");
        }
    }
}

/// All that an answer tells its caller, but for the name that they sent and the request ID.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: StatusCode,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn to(request: RequestBuilder, name: &str) -> Self {
        const REQUEST_ID: &str = "x-request-id";

        let resp = request.send().await.expect("Request failed");
        let request_id = resp
            .headers()
            .get(REQUEST_ID)
            .and_then(|id| id.to_str().ok())
            .expect("No request ID")
            .to_owned();
        let same = |text: &str| {
            text.replace(name, "THE-NAME")
                .replace(&request_id, "THE-REQUEST-ID")
        };
        Self {
            status: resp.status(),
            headers: resp
                .headers()
                .iter()
                .filter(|(header, _)| {
                    *header != REQUEST_ID && ![DATE, CONTENT_LENGTH].contains(header)
                })
                .map(|(header, value)| {
                    let value = String::from_utf8_lossy(value.as_bytes());
                    (header.to_string(), same(&value))
                })
                .collect(),
            body: same(&resp.text().await.expect("Failed to read the answer")),
        }
    }
}

/// Each route of the registry, and whether it makes a project of a free slug.
pub(super) fn registry_routes() -> [(Method, String, bool); 16] {
    let session = format!("blobs/uploads/{NOTHING}");
    [
        (Method::HEAD, format!("blobs/{DIGEST}"), false),
        (Method::GET, format!("blobs/{DIGEST}"), false),
        (Method::DELETE, format!("blobs/{DIGEST}"), false),
        (Method::POST, "blobs/uploads".to_owned(), true),
        (Method::PUT, format!("blobs/uploads?digest={DIGEST}"), true),
        (Method::GET, session.clone(), false),
        (Method::PATCH, session.clone(), false),
        (Method::PUT, format!("{session}?digest={DIGEST}"), false),
        (Method::DELETE, session, false),
        (Method::GET, "blobs/uploads/malformed".to_owned(), false),
        (Method::HEAD, "manifests/v1".to_owned(), false),
        (Method::GET, "manifests/v1".to_owned(), false),
        (Method::PUT, "manifests/v1".to_owned(), true),
        (Method::DELETE, "manifests/v1".to_owned(), false),
        (Method::GET, "tags/list".to_owned(), false),
        (Method::GET, format!("referrers/{DIGEST}"), false),
    ]
}

/// Whether the path takes a project. An unknown variable fails, so nobody can add a path that
/// names a project by another word and miss these tests.
pub(super) fn names_a_project(path: &str) -> bool {
    let variables = path
        .split('/')
        .filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}'));
    let mut found = false;
    for variable in variables {
        assert!(
            variable == PROJECT || OTHERS.contains(&variable),
            "Say here whether the path variable `{variable}` of {path} names a project"
        );
        found |= variable == PROJECT;
    }
    found
}

/// The path with a value in place of each variable.
pub(super) fn fill(path: &str, project: &str) -> String {
    path.split('/')
        .map(|segment| match segment {
            "{project}" => project,
            "{permission}" => "view",
            _ if segment.starts_with('{') => NOTHING,
            _ => segment,
        })
        .collect::<Vec<_>>()
        .join("/")
}
