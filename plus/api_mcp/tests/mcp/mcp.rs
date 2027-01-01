#![cfg(feature = "plus")]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for the MCP Streamable HTTP endpoint (POST /mcp).

use bencher_api_tests::{
    LogCapture, TestOrg, TestProject, TestServer, TestServerOptions, TestUser,
    helpers::{oauth_server, set_job_status},
    oci::create_oci_manifest,
    profiles::Profiler,
};
use bencher_json::{
    BenchmarkUuid, BranchUuid, ChangepointUuid, DateTime, DateTimeMillis, JobStatus, MeasureUuid,
    TestbedUuid, system::config::JsonRateLimiting,
};
use bencher_schema::{
    context::RateLimiting, model::project::threshold::changepoint::ChangepointState, schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::{StatusCode, header::WWW_AUTHENTICATE};
use serde_json::{Value, json};

use crate::{console::Console, docs::docs};

const MCP_TOOL_COUNT: usize = 41;
const PROTOCOL_VERSION_2026: &str = "2026-07-28";

/// Build a JSON-RPC POST to /mcp, optionally with a bearer credential.
pub fn mcp_request(
    server: &TestServer,
    bearer: Option<&str>,
    body: &Value,
) -> reqwest::RequestBuilder {
    let mut request = server.client.post(server.api_url("/mcp")).json(body);
    if let Some(bearer) = bearer {
        request = request.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(bearer),
        );
    }
    request
}

/// POST a JSON-RPC message to /mcp, optionally with a bearer credential.
#[expect(clippy::expect_used, reason = "test helper")]
pub async fn mcp_post(
    server: &TestServer,
    bearer: Option<&str>,
    body: &Value,
) -> reqwest::Response {
    mcp_request(server, bearer, body)
        .send()
        .await
        .expect("MCP request failed")
}

/// POST a `2026-07-28` JSON-RPC request with the standard headers that version requires.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
async fn mcp_post_2026(
    server: &TestServer,
    bearer: Option<&str>,
    body: &Value,
) -> reqwest::Response {
    let method = body["method"].as_str().expect("Missing JSON-RPC method");
    let mut request = mcp_request(server, bearer, body)
        .header("MCP-Protocol-Version", PROTOCOL_VERSION_2026)
        .header("Mcp-Method", method);
    if let Some(name) = body["params"]["name"]
        .as_str()
        .or_else(|| body["params"]["uri"].as_str())
    {
        request = request.header("Mcp-Name", name);
    }
    request.send().await.expect("MCP request failed")
}

/// POST a JSON-RPC request and return the `result` member of the response.
pub async fn mcp_result(server: &TestServer, bearer: Option<&str>, body: &Value) -> Value {
    let result = json_rpc_result(mcp_post(server, bearer, body).await, body).await;
    if is_tool_success(body, &result) {
        assert_output_schema(&list_tools(server).await, body, &result);
    }
    result
}

/// Call a tool and return the `result` member of the response, checked against `tools`, so a test
/// of many calls lists the tools once.
async fn mcp_tool_result(
    server: &TestServer,
    tools: &Value,
    bearer: Option<&str>,
    body: &Value,
) -> Value {
    let result = json_rpc_result(mcp_post(server, bearer, body).await, body).await;
    if is_tool_success(body, &result) {
        assert_output_schema(tools, body, &result);
    }
    result
}

/// POST a `2026-07-28` JSON-RPC request and return the `result` member of the response.
async fn mcp_result_2026(server: &TestServer, bearer: Option<&str>, body: &Value) -> Value {
    let result = json_rpc_result(mcp_post_2026(server, bearer, body).await, body).await;
    if is_tool_success(body, &result) {
        assert_output_schema(&list_tools(server).await, body, &result);
    }
    result
}

/// The `result` member of `tools/list`.
async fn list_tools(server: &TestServer) -> Value {
    let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    json_rpc_result(mcp_post(server, None, &body).await, &body).await
}

/// Whether `body` calls a tool and `result` is not the tool's error.
fn is_tool_success(body: &Value, result: &Value) -> bool {
    body["method"] == "tools/call" && result["isError"] != true
}

/// Assert a successful JSON-RPC response to `body` and return its `result` member.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json object never panics"
)]
async fn json_rpc_result(resp: reqwest::Response, body: &Value) -> Value {
    assert_eq!(resp.status(), StatusCode::OK, "Expected 200 OK");
    let message: Value = resp.json().await.expect("Invalid JSON-RPC response");
    assert_eq!(message["jsonrpc"], "2.0", "Missing JSON-RPC version");
    assert_eq!(message["id"], body["id"], "Response id does not match");
    assert!(
        message.get("error").is_none(),
        "Unexpected JSON-RPC error: {message}"
    );
    message["result"].clone()
}

/// Validate the `structuredContent` of a successful tool call
/// against the `outputSchema` that `tools`, the result of `tools/list`, declares for the tool.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
fn assert_output_schema(tools: &Value, body: &Value, result: &Value) {
    let name = &body["params"]["name"];
    let tool = tools["tools"]
        .as_array()
        .expect("Missing tools array")
        .iter()
        .find(|tool| tool["name"] == *name)
        .expect("Missing tool");
    let content = &result["structuredContent"];
    let Some(schema) = tool.get("outputSchema") else {
        assert!(
            content.is_null(),
            "Structured content without an output schema: {name}"
        );
        return;
    };
    let validator = jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(schema)
        .expect("Invalid output schema");
    let errors: Vec<String> = validator
        .iter_errors(content)
        .map(|error| error.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "Structured content of {name} does not match its output schema: {errors:#?}"
    );
}

fn initialize_request(protocol_version: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": protocol_version,
            "capabilities": {},
            "clientInfo": {"name": "test-client", "version": "0.0.0"}
        }
    })
}

pub fn call_tool_request(name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
}

/// A `2026-07-28` request: self-contained `_meta` instead of an `initialize` handshake.
fn request_2026(method: &str, mut params: Value) -> Value {
    if let Some(params) = params.as_object_mut() {
        params.insert(
            "_meta".to_owned(),
            json!({
                "io.modelcontextprotocol/protocolVersion": PROTOCOL_VERSION_2026,
                "io.modelcontextprotocol/clientInfo": {"name": "test-client", "version": "0.0.0"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }),
        );
    }
    json!({"jsonrpc": "2.0", "id": 3, "method": method, "params": params})
}

/// Assert a successful tool call and return its `structuredContent`.
pub fn tool_content(result: &Value) -> Value {
    assert_ne!(result["isError"], true, "Unexpected tool error: {result}");
    result["structuredContent"].clone()
}

/// Assert a failed tool call and return its text content.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
pub fn tool_error(result: &Value) -> String {
    assert_eq!(result["isError"], true, "Expected tool error: {result}");
    result["content"][0]["text"]
        .as_str()
        .expect("Missing tool error text")
        .to_owned()
}

// Initialize negotiates a supported protocol version and reports tools capability
#[tokio::test]
async fn mcp_initialize() {
    let server = TestServer::new().await;

    let result = mcp_result(&server, None, &initialize_request("2025-06-18")).await;

    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert!(result["capabilities"]["tools"].is_object());
    assert_eq!(result["serverInfo"]["name"], "bencher");
    assert!(result["instructions"].is_string());
}

// An unsupported protocol version gets the server's latest supported version
#[tokio::test]
async fn mcp_initialize_unsupported_version() {
    let server = TestServer::new().await;

    let result = mcp_result(&server, None, &initialize_request("2024-11-05")).await;

    assert_eq!(result["protocolVersion"], "2025-11-25");
}

// Notifications are accepted and discarded with 202 Accepted
#[tokio::test]
async fn mcp_notification_accepted() {
    let server = TestServer::new().await;

    let resp = mcp_post(
        &server,
        None,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;

    assert_eq!(resp.status(), StatusCode::ACCEPTED);
}

// JSON-RPC batches were removed in MCP 2025-06-18,
// so the SDK rejects one as an undecodable body
#[tokio::test]
async fn mcp_batch_rejected() {
    let server = TestServer::new().await;

    let resp = mcp_post(&server, None, &json!([initialize_request("2025-06-18")])).await;

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// Methods outside the tools and resources capabilities return JSON-RPC method not found
#[tokio::test]
async fn mcp_method_not_found() {
    let server = TestServer::new().await;

    for (method, params) in [
        ("prompts/list", json!({})),
        (
            "completion/complete",
            json!({
                "ref": {"type": "ref/prompt", "name": "benchmark"},
                "argument": {"name": "branch", "value": "main"}
            }),
        ),
    ] {
        let resp = mcp_post(
            &server,
            None,
            &json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}),
        )
        .await;

        assert_eq!(resp.status(), StatusCode::OK, "{method}");
        let message: Value = resp.json().await.expect("Invalid JSON-RPC response");
        assert_eq!(message["error"]["code"], -32601, "{method}: {message}");
    }
}

// `query_perf` names the perf plot's MCP App, which the server lists and serves exactly as
// committed, as an MCP App under a URI that each release renames; a `2026-07-28` client discovers
// the resources capability and reads the page without an `initialize` handshake. Kills a page whose
// address from another release a host can no longer read, and one that declares no CSP
#[tokio::test]
async fn mcp_perf_app() {
    let server = TestServer::new().await;

    let initialized = mcp_result(&server, None, &initialize_request("2025-06-18")).await;
    assert!(
        initialized["capabilities"]["resources"].is_object(),
        "{initialized}"
    );
    assert_eq!(
        query_perf_tool(&server).await["_meta"],
        perf_app_tool_meta()
    );

    let meta = json!({
        "ui": {
            "csp": {"connectDomains": [], "resourceDomains": []},
            "prefersBorder": true
        },
        "openai/widgetPrefersBorder": true
    });
    let listed = mcp_result(
        &server,
        None,
        &resources_request("resources/list", &json!({})),
    )
    .await;
    assert_eq!(
        listed["resources"],
        json!([{
            "uri": PERF_APP_URI,
            "name": "perf_plot",
            "title": "Perf plot",
            "mimeType": "text/html;profile=mcp-app",
            "_meta": meta
        }])
    );
    for uri in [PERF_APP_URI, "ui://bencher/perf-v0.0.0.html"] {
        let read = mcp_result(
            &server,
            None,
            &resources_request("resources/read", &json!({"uri": uri})),
        )
        .await;
        assert_eq!(
            read["contents"],
            json!([{
                "uri": uri,
                "mimeType": "text/html;profile=mcp-app",
                "text": include_str!("../../ui/perf.html"),
                "_meta": meta
            }])
        );
    }

    let templates = mcp_result(
        &server,
        None,
        &resources_request("resources/templates/list", &json!({})),
    )
    .await;
    assert_eq!(templates["resourceTemplates"], json!([]));
    let unknown = resources_request("resources/read", &json!({"uri": UNKNOWN_URI}));
    let message: Value = mcp_post(&server, None, &unknown)
        .await
        .json()
        .await
        .expect("Invalid JSON-RPC response");
    assert_unknown_resource(&message, -32002);

    let discover = request_2026("server/discover", json!({}));
    let discovered = mcp_result_2026(&server, None, &discover).await;
    assert!(
        discovered["capabilities"]["resources"].is_object(),
        "{discovered}"
    );
    let read = request_2026("resources/read", json!({"uri": PERF_APP_URI}));
    let read = mcp_result_2026(&server, None, &read).await;
    assert_eq!(
        read["contents"][0]["text"],
        include_str!("../../ui/perf.html")
    );
    let unknown = request_2026("resources/read", json!({"uri": UNKNOWN_URI}));
    let message: Value = mcp_post_2026(&server, None, &unknown)
        .await
        .json()
        .await
        .expect("Invalid JSON-RPC response");
    assert_unknown_resource(&message, -32602);
}

// With OAuth on, `query_perf` keeps its MCP App beside how to sign in, and `ChatGPT` serves the page
// from the origin of the canonical MCP endpoint, not the issuer's
#[tokio::test]
async fn mcp_perf_app_with_sign_in() {
    use bencher_json::system::config::JsonOAuthServer;
    use bencher_schema::context::OAuthServer;

    let json: JsonOAuthServer = serde_json::from_value(json!({
        "issuer": "https://api.example.com",
        "resources": ["https://mcp.example.com/mcp", "https://api.example.com/mcp"],
    }))
    .expect("Invalid OAuth config");
    let server = TestServer::new_with_options(TestServerOptions {
        oauth: Some(OAuthServer::try_from(json).expect("Invalid OAuth server")),
        ..TestServerOptions::default()
    })
    .await;

    let mut meta = query_perf_tool(&server).await["_meta"].clone();
    let schemes = meta
        .as_object_mut()
        .and_then(|meta| meta.remove("securitySchemes"))
        .expect("Missing security schemes");
    assert!(
        schemes
            .as_array()
            .is_some_and(|schemes| !schemes.is_empty()),
        "{schemes}"
    );
    assert_eq!(meta, perf_app_tool_meta());

    let listed = mcp_result(
        &server,
        None,
        &resources_request("resources/list", &json!({})),
    )
    .await;
    let read = mcp_result(
        &server,
        None,
        &resources_request("resources/read", &json!({"uri": PERF_APP_URI})),
    )
    .await;
    for meta in [
        &listed["resources"][0]["_meta"],
        &read["contents"][0]["_meta"],
    ] {
        assert_eq!(
            meta["openai/widgetDomain"], "https://mcp.example.com",
            "{meta}"
        );
        assert!(meta["ui"].get("domain").is_none(), "{meta}");
    }
}

const UNKNOWN_URI: &str = "ui://bencher/perf.html";

/// An unknown resource is the error `code` its protocol version names, with its URI.
#[expect(
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
fn assert_unknown_resource(message: &Value, code: i32) {
    assert_eq!(message["error"]["code"], code, "{message}");
    assert_eq!(
        message["error"]["data"],
        json!({"uri": UNKNOWN_URI}),
        "{message}"
    );
}

const PERF_APP_URI: &str = concat!("ui://bencher/perf-v", env!("CARGO_PKG_VERSION"), ".html");

/// `query_perf`'s `_meta` naming its MCP App, under the MCP Apps key and `ChatGPT`'s.
fn perf_app_tool_meta() -> Value {
    json!({
        "ui": {"resourceUri": PERF_APP_URI},
        "openai/outputTemplate": PERF_APP_URI,
        "openai/widgetAccessible": true
    })
}

/// The `tools/list` entry for `query_perf`.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
async fn query_perf_tool(server: &TestServer) -> Value {
    let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    let tools = mcp_result(server, None, &body).await;
    tools["tools"]
        .as_array()
        .expect("Missing tools array")
        .iter()
        .find(|tool| tool["name"] == "query_perf")
        .expect("Missing query_perf")
        .clone()
}

fn resources_request(method: &str, params: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 5, "method": method, "params": params})
}

// Kills a refusal of a run that quotes what it could not read of it, in the answer or in the log: a
// run can hold a secret, as the headers of its callback do
#[tokio::test]
async fn mcp_submit_run_quotes_none_of_a_run() {
    let secret = "not-for-the-log";
    let log = LogCapture::default();
    let server = TestServer::new_with_log(log.logger()).await;
    let user = server.signup("Mcp User", "mcpquote@example.com").await;
    for arguments in [
        json!({"job": secret}),
        json!({"results": secret}),
        json!({"job": {"image": "alpine", "env": secret}}),
    ] {
        let request = call_tool_request("submit_run", &arguments);
        let result = mcp_result(&server, Some(&user.token), &request).await;
        let error = tool_error(&result);
        assert!(
            error.contains("invalid type: string, expected "),
            "{arguments}: {error}"
        );
        assert!(!error.contains(secret), "{arguments}: {error}");
    }
    let logged = log.lines();
    assert!(
        !logged.iter().any(|line| line.contains(secret)),
        "{logged:?}"
    );
}

// Kills a tool that takes a search without saying how long one can be, and a refusal of a longer
// one that does not name the limit
#[tokio::test]
async fn mcp_tools_say_how_long_a_search_can_be() {
    let server = TestServer::new().await;
    let user = server.signup("Mcp User", "mcpsearch@example.com").await;
    let result = list_tools(&server).await;
    let limits = result["tools"]
        .as_array()
        .expect("Missing tools array")
        .iter()
        .filter_map(|tool| {
            let search = tool["inputSchema"]["properties"].get("search")?;
            Some((tool["name"].as_str()?, search["maxLength"].as_u64()))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        limits,
        [
            "list_projects",
            "list_branches",
            "list_testbeds",
            "list_benchmarks",
            "list_measures",
            "list_plots",
        ]
        .map(|tool| (tool, Some(1024)))
    );

    for (tool, _) in limits {
        let arguments = json!({
            "organization": "any",
            "project": "any",
            "search": "a".repeat(1025),
        });
        let request = call_tool_request(tool, &arguments);
        let result = mcp_result(&server, Some(&user.token), &request).await;
        let error = tool_error(&result);
        assert!(error.contains("at most 1024 bytes"), "{tool}: {error}");
    }
}

// tools/list returns the full tool surface with schemas, titles, and annotations, and a
// `2026-07-28` client lists the same tools without an `initialize` handshake
#[tokio::test]
async fn mcp_tools_list() {
    let server = TestServer::new().await;

    let result = mcp_result(
        &server,
        None,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;

    let tools = result["tools"].as_array().expect("Missing tools array");
    assert_eq!(tools.len(), MCP_TOOL_COUNT);
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("Missing tool name"))
        .collect();
    for name in [
        "submit_run",
        "query_perf",
        "list_alerts",
        "view_project",
        "search_docs",
        "read_docs",
    ] {
        assert!(names.contains(&name), "Missing tool: {name}");
    }
    assert!(!names.contains(&"view_metric"), "view_metric is removed");
    for tool in tools {
        // Sign-in requirements are only declared once OAuth is configured, so only an MCP App has `_meta`
        assert_eq!(
            tool.get("_meta").is_some(),
            tool["name"] == "query_perf",
            "{tool}"
        );
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["description"].is_string(), "{tool}");
        assert!(tool["title"].is_string(), "{tool}");
        let annotations = &tool["annotations"];
        assert_eq!(annotations["title"], tool["title"], "{tool}");
        for hint in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(annotations[hint].is_boolean(), "Missing {hint}: {tool}");
        }
        assert_eq!(annotations["openWorldHint"], true, "{tool}");
        // A docs tool answers with Markdown alone
        assert_eq!(
            tool["outputSchema"]["type"] != "object",
            matches!(tool["name"].as_str(), Some("search_docs" | "read_docs")),
            "{tool}"
        );
    }

    let result = mcp_result_2026(&server, None, &request_2026("tools/list", json!({}))).await;
    assert_eq!(
        result["tools"].as_array().map(Vec::len),
        Some(MCP_TOOL_COUNT)
    );
}

// An unknown tool is a JSON-RPC invalid params error
#[tokio::test]
async fn mcp_unknown_tool() {
    let server = TestServer::new().await;

    let resp = mcp_post(
        &server,
        None,
        &call_tool_request("no_such_tool", &json!({})),
    )
    .await;

    assert_eq!(resp.status(), StatusCode::OK);
    let message: Value = resp.json().await.expect("Invalid JSON-RPC response");
    assert_eq!(message["error"]["code"], -32602);
}

// An invalid bearer credential fails the whole request with 401 whatever its method, like REST,
// rather than being served as anonymous; with OAuth unset there is no challenge to sign in
#[tokio::test]
async fn mcp_invalid_credential() {
    let server = TestServer::new().await;

    for body in [
        call_tool_request("list_projects", &json!({})),
        call_tool_request("no_such_tool", &json!({})),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        initialize_request("2025-06-18"),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ] {
        let resp = mcp_post(&server, Some("bencher_run_invalid"), &body).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{body}");
        assert!(
            resp.headers().get(WWW_AUTHENTICATE).is_none(),
            "Unexpected challenge: {body}"
        );
    }
    let discover = request_2026("server/discover", json!({}));
    let resp = mcp_post_2026(&server, Some("bencher_run_invalid"), &discover).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// A user token sees an organization's projects via tools/call, under a `2026-07-28` tool call too
#[tokio::test]
async fn mcp_list_projects_user_token() {
    let server = TestServer::new().await;
    let user = server.signup("MCP User", "mcp-user@bencher.dev").await;
    let org = server.create_org(&user, "MCP Org").await;
    let project = server.create_project(&user, &org, "MCP Project").await;

    let result = mcp_result(
        &server,
        Some(&user.token),
        &call_tool_request("list_projects", &json!({"organization": org.slug})),
    )
    .await;

    let content = tool_content(&result);
    let slugs: Vec<&str> = content["data"]
        .as_array()
        .expect("Missing data array")
        .iter()
        .filter_map(|p| p["slug"].as_str())
        .collect();
    let slug: &str = project.slug.as_ref();
    assert!(slugs.contains(&slug), "Missing project: {slugs:?}");
    assert!(content["total_count"].is_number());

    let result = mcp_result_2026(
        &server,
        Some(&user.token),
        &request_2026(
            "tools/call",
            json!({"name": "list_projects", "arguments": {"organization": org.slug}}),
        ),
    )
    .await;
    let content = tool_content(&result);
    let slugs: Vec<&str> = content["data"]
        .as_array()
        .expect("Missing data array")
        .iter()
        .filter_map(|p| p["slug"].as_str())
        .collect();
    assert!(slugs.contains(&slug), "Missing project: {slugs:?}");
}

// A project key lists only its own project, and only under its own organization;
// an anonymous caller lists nothing
#[tokio::test]
async fn mcp_list_projects_project_key() {
    let server = TestServer::new().await;
    let user = server.signup("MCP Lister", "mcp-lister@bencher.dev").await;
    let org = server.create_org(&user, "MCP Lister Org").await;
    let project = server
        .create_project(&user, &org, "MCP Listed Project")
        .await;
    let other = server
        .create_project(&user, &org, "MCP Unlisted Project")
        .await;
    let elsewhere = server.create_org(&user, "MCP Elsewhere Org").await;
    server
        .create_project(&user, &elsewhere, "MCP Elsewhere Project")
        .await;
    let key = server.create_project_key(&user, &project, "mcp-key").await;

    let list = async |bearer: Option<&str>, organization: &TestOrg| {
        let body = call_tool_request("list_projects", &json!({"organization": organization.slug}));
        mcp_result(&server, bearer, &body).await
    };

    let content = tool_content(&list(Some(&user.token), &org).await);
    assert_eq!(content["total_count"], 2, "{content}");

    let content = tool_content(&list(Some(key.key.as_ref()), &org).await);
    let slugs: Vec<&str> = content["data"]
        .as_array()
        .expect("Missing data array")
        .iter()
        .filter_map(|p| p["slug"].as_str())
        .collect();
    let slug: &str = project.slug.as_ref();
    assert_eq!(slugs, [slug], "{content}");
    assert_eq!(content["total_count"], 1, "{content}");
    let other_slug: &str = other.slug.as_ref();
    assert!(!slugs.contains(&other_slug));

    let error = tool_error(&list(Some(key.key.as_ref()), &elsewhere).await);
    assert!(error.starts_with("404"), "Expected 404 error: {error}");

    let error = tool_error(&list(None, &org).await);
    assert!(error.starts_with("401"), "Expected 401 error: {error}");
}

// A project key can view its own project but not another one
#[tokio::test]
async fn mcp_project_key_scoping() {
    let server = TestServer::new().await;
    let user = server.signup("MCP Keyed", "mcp-keyed@bencher.dev").await;
    let org = server.create_org(&user, "MCP Keyed Org").await;
    let project = server
        .create_project(&user, &org, "MCP Keyed Project")
        .await;
    let other = server
        .create_project(&user, &org, "MCP Other Project")
        .await;
    let key = server.create_project_key(&user, &project, "mcp-key").await;

    let project_slug: &str = project.slug.as_ref();
    let result = mcp_result(
        &server,
        Some(key.key.as_ref()),
        &call_tool_request("view_project", &json!({"project": project_slug})),
    )
    .await;
    let content = tool_content(&result);
    assert_eq!(content["slug"], project_slug);

    let other_slug: &str = other.slug.as_ref();
    let result = mcp_result(
        &server,
        Some(key.key.as_ref()),
        &call_tool_request("view_project", &json!({"project": other_slug})),
    )
    .await;
    let error = tool_error(&result);
    assert!(error.starts_with("403"), "Expected 403 error: {error}");
}

// A project key can create a testbed but not rename one
#[tokio::test]
async fn mcp_project_key_create_but_not_rename() {
    let server = TestServer::new().await;
    let user = server.signup("MCP Rename", "mcp-rename@bencher.dev").await;
    let org = server.create_org(&user, "MCP Rename Org").await;
    let project = server
        .create_project(&user, &org, "MCP Rename Project")
        .await;
    let key = server.create_project_key(&user, &project, "mcp-key").await;
    let project_slug: &str = project.slug.as_ref();

    let result = mcp_result(
        &server,
        Some(key.key.as_ref()),
        &call_tool_request(
            "create_testbed",
            &json!({"project": project_slug, "name": "MCP Testbed"}),
        ),
    )
    .await;
    let content = tool_content(&result);
    let testbed_slug = content["slug"].as_str().expect("Missing testbed slug");

    let result = mcp_result(
        &server,
        Some(key.key.as_ref()),
        &call_tool_request(
            "update_testbed",
            &json!({
                "project": project_slug,
                "testbed": testbed_slug,
                "name": "Renamed Testbed"
            }),
        ),
    )
    .await;
    let error = tool_error(&result);
    assert!(error.starts_with("403"), "Expected 403 error: {error}");
}

// A project key can set a measure's scale, clear it, and put the default back
// Kills: a `null` that the tool's flattened arguments read as no change, and one that clears the
// direction in the scale's place.
#[tokio::test]
async fn mcp_project_key_sets_and_resets_a_measure_scale() {
    let server = TestServer::new().await;
    let user = server.signup("MCP Scaler", "mcp-scaler@bencher.dev").await;
    let org = server.create_org(&user, "MCP Scaler Org").await;
    let project = server
        .create_project(&user, &org, "MCP Scaler Project")
        .await;
    let key = server.create_project_key(&user, &project, "mcp-key").await;
    let project_slug: &str = project.slug.as_ref();
    let call = async |name: &str, mut arguments: Value| {
        arguments["project"] = json!(project_slug);
        let request = call_tool_request(name, &arguments);
        tool_content(&mcp_result(&server, Some(key.key.as_ref()), &request).await)
    };

    let kibi = json!([{ "factor": 1024.0, "units": "kibibytes (KiB)" }]);
    let created = call(
        "create_measure",
        json!({ "name": "Size", "units": "bytes (B)", "better": "lower", "scale": kibi }),
    )
    .await;
    assert_eq!(created["scale"], kibi);
    let default = call(
        "create_measure",
        json!({ "name": "Heap", "units": "bytes (B)" }),
    )
    .await;
    for (scale, expected) in [
        (json!([]), json!([])),
        (Value::Null, default["scale"].clone()),
        (kibi.clone(), kibi.clone()),
    ] {
        let updated = call(
            "update_measure",
            json!({ "measure": "size", "scale": scale }),
        )
        .await;
        assert_eq!(updated["scale"], expected, "{scale}");
        assert_eq!(updated["better"], "lower", "{scale}");
    }
}

// A project key can create a plot and update it, title and Points included
#[tokio::test]
async fn mcp_project_key_create_and_update_plot() {
    let server = TestServer::new().await;
    let user = server
        .signup("MCP Plotter", "mcp-plotter@bencher.dev")
        .await;
    let org = server.create_org(&user, "MCP Plotter Org").await;
    let project = server
        .create_project(&user, &org, "MCP Plotter Project")
        .await;
    let key = server.create_project_key(&user, &project, "mcp-key").await;
    let project_slug: &str = project.slug.as_ref();
    let call = async |name: &str, mut arguments: Value| {
        arguments["project"] = json!(project_slug);
        let request = call_tool_request(name, &arguments);
        tool_content(&mcp_result(&server, Some(key.key.as_ref()), &request).await)
    };

    let branch = call("create_branch", json!({"name": "main"})).await;
    let testbed = call("create_testbed", json!({"name": "localhost"})).await;
    let benchmark = call("create_benchmark", json!({"name": "mcp_bench"})).await;
    let measure = call("create_measure", json!({"name": "latency", "units": "ns"})).await;
    let plot = call(
        "create_plot",
        json!({
            "title": "MCP Plot",
            "lower_value": false,
            "upper_value": false,
            "lower_boundary": false,
            "upper_boundary": true,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [branch["uuid"]],
            "testbeds": [testbed["uuid"]],
            "benchmarks": [benchmark["uuid"]],
            "measures": [measure["uuid"]],
            "points": "median"
        }),
    )
    .await;
    assert_eq!(plot["title"], "MCP Plot", "{plot}");
    assert_eq!(plot["points"], "median", "{plot}");

    let updated = call(
        "update_plot",
        json!({"plot": plot["uuid"], "title": "Retitled", "window": 604_800}),
    )
    .await;
    assert_eq!(updated["uuid"], plot["uuid"], "{updated}");
    assert_eq!(updated["title"], "Retitled", "{updated}");
    assert_eq!(updated["window"], 604_800, "{updated}");
    assert_eq!(updated["points"], "median", "{updated}");
    let reports = call(
        "update_plot",
        json!({"plot": plot["uuid"], "points": "reports"}),
    )
    .await;
    assert_eq!(reports.get("points"), None, "{reports}");
}

// The plot tools take `formulas`: the create needs no `measures`, the update takes them beside a
// title or its `null`, and both say so
#[tokio::test]
async fn mcp_create_and_update_plot_take_formulas() {
    let server = TestServer::new_at(at(PLOT_NOW)).await;
    let (user, project) = plot_project(&server, "saves-formulas").await;
    let seeded = seed_plot(&server, &user, &project).await;
    let latency = json!({ "measure": seeded["measures"] });
    let call = async |name: &str, mut arguments: Value| {
        arguments["project"] = seeded["project"].clone();
        let request = call_tool_request(name, &arguments);
        tool_content(&mcp_result(&server, Some(&user.token), &request).await)
    };
    let rate = json!({ "expression": "1e9 / latency", "units": "ops" });
    let bound_rate = json!({
        "expression": "1e9 / latency",
        "variables": { "latency": latency },
        "units": "ops",
    });
    let plot = call(
        "create_plot",
        json!({
            "lower_value": false,
            "upper_value": false,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [seeded["branches"]],
            "testbeds": [seeded["testbeds"]],
            "benchmarks": [seeded["benchmarks"]],
            "formulas": [rate],
        }),
    )
    .await;
    assert_eq!(plot["formulas"], json!([bound_rate]), "{plot}");

    for (title, factor) in [(json!("Work"), 2), (Value::Null, 3)] {
        let updated = call(
            "update_plot",
            json!({
                "plot": plot["uuid"],
                "title": title,
                "formulas": [{ "expression": format!("{factor} * threads / latency"), "units": "x" }],
            }),
        )
        .await;
        assert_eq!(updated["title"], title, "{updated}");
        assert_eq!(
            updated["formulas"],
            json!([{
                "expression": format!("{factor} * threads / latency"),
                "variables": { "latency": latency, "threads": { "parameter": "threads" } },
                "units": "x",
            }]),
            "{updated}"
        );
    }

    let tools = mcp_result(
        &server,
        Some(&user.token),
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    for name in ["create_plot", "update_plot"] {
        let tool = tools["tools"]
            .as_array()
            .and_then(|tools| tools.iter().find(|tool| tool["name"] == name))
            .unwrap_or_else(|| panic!("Missing {name}: {tools}"));
        assert!(
            tool["inputSchema"].to_string().contains("\"formulas\""),
            "{tool}"
        );
        assert!(
            tool["description"]
                .as_str()
                .unwrap_or_default()
                .contains("`formulas`"),
            "{tool}"
        );
    }
}

// The threshold tools take and show a changepoint model and its significance, and the update tool
// removes it with null.
#[tokio::test]
async fn mcp_threshold_changepoint_model() {
    let server = TestServer::new().await;
    let user = server.signup("MCP Lines", "mcp-lines@bencher.dev").await;
    let org = server.create_org(&user, "MCP Lines Org").await;
    let project = server
        .create_project(&user, &org, "MCP Lines Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let call = async |name: &str, mut arguments: Value| {
        arguments["project"] = json!(project_slug);
        let request = call_tool_request(name, &arguments);
        mcp_result(&server, Some(user.token.as_ref()), &request).await
    };
    let changepoint = json!({
        "test": "changepoint",
        "max_sample_size": 50,
        "upper_boundary": 0.05,
        "significance": 0.001
    });

    let branch = tool_content(&call("create_branch", json!({"name": "main"})).await);
    let testbed = tool_content(&call("create_testbed", json!({"name": "localhost"})).await);
    let measure =
        tool_content(&call("create_measure", json!({"name": "latency", "units": "ns"})).await);
    let create = async |mut arguments: Value| {
        arguments["branch"] = branch["uuid"].clone();
        arguments["testbed"] = testbed["uuid"].clone();
        arguments["measure"] = measure["uuid"].clone();
        call("create_threshold", arguments).await
    };
    // Neither model is refused with the API's own code and text, and either is enough.
    let refused = create(json!({})).await;
    assert!(
        tool_error(&refused).contains(
            "A threshold needs a model, a changepoint model, or both: set `test`, `changepoint_model`, or both."
        ),
        "{refused}"
    );
    assert!(
        tool_error(&refused).contains("/errors/threshold_model_invalid/"),
        "{refused}"
    );
    let line =
        tool_content(&create(json!({"metric": "p99", "changepoint_model": changepoint})).await);
    assert_eq!(line["model"], Value::Null, "{line}");
    assert_eq!(line["changepoint_model"]["test"], "changepoint", "{line}");
    let threshold = tool_content(
        &call(
            "create_threshold",
            json!({
                "branch": branch["uuid"],
                "testbed": testbed["uuid"],
                "measure": measure["uuid"],
                "test": "t_test",
                "upper_boundary": 0.99,
                "changepoint_model": changepoint
            }),
        )
        .await,
    );
    assert_eq!(
        threshold["changepoint_model"]["test"], "changepoint",
        "{threshold}"
    );
    assert_eq!(
        threshold["changepoint_model"]["significance"], 0.001,
        "{threshold}"
    );

    let viewed =
        tool_content(&call("view_threshold", json!({"threshold": threshold["uuid"]})).await);
    assert_eq!(
        viewed["changepoint_model"]["uuid"], threshold["changepoint_model"]["uuid"],
        "{viewed}"
    );

    let error = tool_error(
        &call(
            "update_threshold",
            json!({"threshold": threshold["uuid"], "test": "t_test", "upper_boundary": 0.99, "significance": 0.001}),
        )
        .await,
    );
    assert!(error.contains("`significance`"), "{error}");

    let updated = tool_content(
        &call(
            "update_threshold",
            json!({
                "threshold": threshold["uuid"],
                "test": "t_test",
                "upper_boundary": 0.99,
                "changepoint_model": null
            }),
        )
        .await,
    );
    assert_eq!(updated["changepoint_model"], Value::Null, "{updated}");
    assert_eq!(
        updated["model"]["uuid"], threshold["model"]["uuid"],
        "{updated}"
    );
}

// The changepoint tools list a project's changepoints by status, active by default, view one with
// the changepoint model it was judged against, and let a project key move one between active and
// dismissed, and only between those two.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one assertion per tool and status")]
async fn mcp_changepoint_tools() {
    let server = TestServer::new().await;
    let user = server.signup("MCP Steps", "mcp-steps@bencher.dev").await;
    let org = server.create_org(&user, "MCP Steps Org").await;
    let project = server
        .create_project(&user, &org, "MCP Steps Project")
        .await;
    let key = server.create_project_key(&user, &project, "mcp-key").await;
    let project_slug: &str = project.slug.as_ref();
    let call = async |bearer: &str, name: &str, mut arguments: Value| {
        arguments["project"] = json!(project_slug);
        let request = call_tool_request(name, &arguments);
        mcp_result(&server, Some(bearer), &request).await
    };
    let by_user = async |name: &str, arguments: Value| {
        tool_content(&call(&user.token, name, arguments).await)
    };
    let by_key = async |name: &str, arguments: Value| call(key.key.as_ref(), name, arguments).await;

    let branch = by_user("create_branch", json!({"name": "main"})).await;
    let testbed = by_user("create_testbed", json!({"name": "localhost"})).await;
    let measure = by_user("create_measure", json!({"name": "latency", "units": "ns"})).await;
    // The report comes before the threshold, so no scan of the line changes the changepoints
    let report = by_user(
        "create_report",
        json!({
            "branch": branch["uuid"],
            "testbed": testbed["uuid"],
            "start_time": "2025-01-01T00:00:00Z",
            "end_time": "2025-01-01T00:01:00Z",
            "results": ["{\"mcp_bench\": [{\"measures\": {\"latency\": {\"value\": 10.0}}}]}"]
        }),
    )
    .await;
    let benchmark = &report["results"][0][0]["benchmark"];
    let threshold = by_user(
        "create_threshold",
        json!({
            "branch": branch["uuid"],
            "testbed": testbed["uuid"],
            "measure": measure["uuid"],
            "test": "t_test",
            "upper_boundary": 0.99,
            "changepoint_model": changepoint_model()
        }),
    )
    .await;
    let insert = |state| insert_changepoint(&server, &threshold, benchmark, &report, state);
    let active = insert(ChangepointState::Active);
    let dismissed = insert(ChangepointState::Dismissed);
    let withdrawn = insert(ChangepointState::Withdrawn);
    let listed = async |arguments: Value| {
        let content = tool_content(&by_key("list_changepoints", arguments).await);
        let uuids: Vec<String> = content["data"]
            .as_array()
            .expect("Missing data array")
            .iter()
            .filter_map(|changepoint| changepoint["uuid"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(content["total_count"], uuids.len(), "{content}");
        uuids
    };

    for (arguments, expected) in [
        (json!({}), &active),
        (json!({"status": "dismissed"}), &dismissed),
        (json!({"status": "withdrawn"}), &withdrawn),
    ] {
        assert_eq!(listed(arguments).await, [expected.as_str()]);
    }

    let viewed = tool_content(&by_key("view_changepoint", json!({"changepoint": active})).await);
    assert_eq!(viewed["uuid"], active, "{viewed}");
    assert_eq!(viewed["status"], "active", "{viewed}");
    assert_eq!(viewed["threshold"]["uuid"], threshold["uuid"], "{viewed}");
    assert_eq!(
        viewed["threshold"]["changepoint_model"]["uuid"], threshold["changepoint_model"]["uuid"],
        "{viewed}"
    );

    // The profile that Bencher took at the step, whose job ran on a spec of its own
    let profiler = Profiler::new(&server);
    let report = report["uuid"].as_str().expect("Missing UUID");
    let artifact = profiler.take(&server, report.parse().expect("Invalid UUID"));
    diesel::update(schema::changepoint::table.filter(schema::changepoint::uuid.eq(&active)))
        .set(schema::changepoint::spec_id.eq(profiler.spec_id()))
        .execute(&mut server.db_conn())
        .expect("Failed to set the changepoint's spec");
    let viewed = tool_content(&by_key("view_changepoint", json!({"changepoint": active})).await);
    let profile = &viewed["profile"];
    assert_eq!(profile["after"]["artifact"]["uuid"], artifact.to_string());
    assert_eq!(profile["after"]["report"], report, "{viewed}");
    assert_eq!(profile["missing_before"], "never_taken", "{viewed}");

    for status in ["dismissed", "active"] {
        let arguments = json!({"changepoint": active, "status": status});
        let updated = tool_content(&by_key("update_changepoint", arguments).await);
        assert_eq!(updated["uuid"], active, "{updated}");
        assert_eq!(updated["status"], status, "{updated}");
        assert_eq!(updated.get("profile"), None, "{updated}");
    }
    // A user changes a changepoint only between active and dismissed
    for (changepoint, status, message) in [
        (&withdrawn, "active", "is withdrawn"),
        (&active, "silenced", "Invalid tool arguments"),
        (&active, "withdrawn", "Invalid tool arguments"),
    ] {
        let arguments = json!({"changepoint": changepoint, "status": status});
        let error = tool_error(&by_key("update_changepoint", arguments).await);
        assert!(
            error.starts_with("400") && error.contains(message),
            "{status}: {error}"
        );
    }
    assert_eq!(listed(json!({})).await, [active.as_str()]);
}

// Anonymous requests can read a public project, its alerts, and its changepoints, mirroring the
// REST API, and the project under a `2026-07-28` tool call too
#[tokio::test]
async fn mcp_anonymous_public_project() {
    // A scan of the line would withdraw the changepoint that the test inserts
    let server = TestServer::new_with_options(TestServerOptions {
        changepoints_held: true,
        ..TestServerOptions::default()
    })
    .await;
    let user = server.signup("MCP Anon", "mcp-anon@bencher.dev").await;
    let org = server.create_org(&user, "MCP Anon Org").await;
    let project = server.create_project(&user, &org, "MCP Anon Project").await;
    let project_slug: &str = project.slug.as_ref();
    let call = async |bearer: Option<&str>, name: &str, mut arguments: Value| {
        arguments["project"] = json!(project_slug);
        let request = call_tool_request(name, &arguments);
        tool_content(&mcp_result(&server, bearer, &request).await)
    };
    let by_user =
        async |name: &str, arguments: Value| call(Some(&user.token), name, arguments).await;
    let anonymous = async |name: &str, arguments: Value| call(None, name, arguments).await;

    let viewed = anonymous("view_project", json!({})).await;
    assert_eq!(viewed["slug"], project_slug);
    let viewed = mcp_result_2026(
        &server,
        None,
        &request_2026(
            "tools/call",
            json!({"name": "view_project", "arguments": {"project": project_slug}}),
        ),
    )
    .await;
    assert_eq!(tool_content(&viewed)["slug"], project_slug);

    let branch = by_user("create_branch", json!({"name": "main"})).await;
    let testbed = by_user("create_testbed", json!({"name": "localhost"})).await;
    let measure = by_user("create_measure", json!({"name": "latency", "units": "ns"})).await;
    let threshold = by_user(
        "create_threshold",
        json!({
            "branch": branch["uuid"],
            "testbed": testbed["uuid"],
            "measure": measure["uuid"],
            "test": "static",
            "upper_boundary": 100.0,
            "changepoint_model": changepoint_model()
        }),
    )
    .await;
    let mut report = Value::Null;
    for (day, value) in [(1, 10.0), (2, 1000.0)] {
        let results = json!({"mcp_bench": [{"measures": {"latency": {"value": value}}}]});
        report = by_user(
            "create_report",
            json!({
                "branch": branch["uuid"],
                "testbed": testbed["uuid"],
                "start_time": format!("2025-01-0{day}T00:00:00Z"),
                "end_time": format!("2025-01-0{day}T00:01:00Z"),
                "results": [results.to_string()]
            }),
        )
        .await;
    }
    let alerts = by_user("list_alerts", json!({})).await;
    let alert = &alerts["data"][0]["uuid"];
    assert!(alert.is_string(), "Expected an alert: {alerts}");
    let benchmark = &report["results"][0][0]["benchmark"];
    let changepoint = insert_changepoint(
        &server,
        &threshold,
        benchmark,
        &report,
        ChangepointState::Active,
    );

    for (list, view, key, uuid) in [
        ("list_alerts", "view_alert", "alert", alert.clone()),
        (
            "list_changepoints",
            "view_changepoint",
            "changepoint",
            json!(changepoint),
        ),
    ] {
        let listed = anonymous(list, json!({})).await;
        assert_eq!(listed["data"][0]["uuid"], uuid, "{list}: {listed}");
        let viewed = anonymous(view, json!({key: uuid})).await;
        assert_eq!(viewed["uuid"], uuid, "{view}: {viewed}");
    }
}

// A project key can submit raw benchmark results end-to-end:
// the server parses them and creates a report visible via list_reports
#[tokio::test]
async fn mcp_submit_run_project_key() {
    let server = TestServer::new().await;
    let user = server.signup("MCP Runner", "mcp-runner@bencher.dev").await;
    let org = server.create_org(&user, "MCP Runner Org").await;
    let project = server
        .create_v0_project(&user, &org, "MCP Runner Project")
        .await;
    let key = server.create_project_key(&user, &project, "mcp-key").await;
    let project_slug: &str = project.slug.as_ref();

    let result = mcp_result(
        &server,
        Some(key.key.as_ref()),
        &call_tool_request(
            "submit_run",
            &json!({
                "start_time": "2025-01-01T00:00:00Z",
                "end_time": "2025-01-01T00:01:00Z",
                "results": ["{\"mcp_bench\": {\"latency\": {\"value\": 88.0}}}"]
            }),
        ),
    )
    .await;
    let report = tool_content(&result);
    assert_eq!(report["project"]["slug"], project_slug);

    let result = mcp_result(
        &server,
        Some(key.key.as_ref()),
        &call_tool_request("list_reports", &json!({"project": project_slug})),
    )
    .await;
    let content = tool_content(&result);
    assert_eq!(content["total_count"], 1);
}

// Every tool with structured output returns results that match its output schema,
// including the types whose JSON is written by hand
#[tokio::test]
async fn mcp_tool_results_match_output_schemas() {
    let console = Console::start(docs()).await;
    let server = TestServer::new_with_options(TestServerOptions {
        console_url: Some(console.url()),
        ..TestServerOptions::default()
    })
    .await;
    let user = server
        .signup("MCP Schemas", "mcp-schemas@bencher.dev")
        .await;
    let org = server.create_org(&user, "MCP Schemas Org").await;
    let project = server
        .create_project(&user, &org, "MCP Schemas Project")
        .await;

    let tools = list_tools(&server).await;
    for (tool, arguments) in seed_every_tool(&server, &tools, &user, &org, &project).await {
        let result = mcp_tool_result(
            &server,
            &tools,
            Some(&user.token),
            &call_tool_request(tool, &arguments),
        )
        .await;
        let content = tool_content(&result);
        // A list result only exercises its item schema when it has items
        if tool.starts_with("list_") {
            assert_ne!(content["data"], json!([]), "{tool}: {content}");
        }
    }
}

// With OAuth on, every tool declares the scope it needs and whether an anonymous caller may use it,
// and means it: only the read tools, the docs tools included, other than `list_projects` declare `noauth` and work
// anonymously on a public project without a challenge, and every other tool, `submit_run` to an
// unclaimed project included, asks to sign in
#[tokio::test]
async fn mcp_tools_declare_how_to_sign_in() {
    let console = Console::start(docs()).await;
    let server = TestServer::new_with_options(TestServerOptions {
        oauth: Some(oauth_server()),
        console_url: Some(console.url()),
        ..TestServerOptions::default()
    })
    .await;
    let user = server
        .signup("MCP Signs In", "mcp-signs-in@bencher.dev")
        .await;
    let org = server.create_org(&user, "MCP Signs In Org").await;
    let project = server
        .create_project(&user, &org, "MCP Signs In Project")
        .await;
    let tools = list_tools(&server).await;
    let every_tool = seed_every_tool(&server, &tools, &user, &org, &project).await;

    let tools = tools["tools"].as_array().expect("Missing tools array");
    assert_eq!(tools.len(), every_tool.len());
    for tool in tools {
        let name = tool["name"].as_str().expect("Missing tool name");
        let schemes = tool["_meta"]["securitySchemes"]
            .as_array()
            .expect("Missing security schemes");
        let scope = if tool["annotations"]["readOnlyHint"] == true {
            "projects:read"
        } else {
            "projects:write"
        };
        assert!(
            schemes.contains(&json!({"type": "oauth2", "scopes": [scope]})),
            "{name}: {schemes:?}"
        );
        assert_eq!(
            schemes.contains(&json!({"type": "noauth"})),
            scope == "projects:read" && name != "list_projects",
            "{name}: {schemes:?}"
        );
        if name == "submit_run" {
            assert_eq!(
                schemes,
                &[json!({"type": "oauth2", "scopes": ["projects:write"]})],
                "{name}"
            );
        }

        let arguments = if name == "submit_run" {
            json!({
                "project": "mcp-unclaimed",
                "context": {"bencher.dev/v0/repo/name": "mcp-unclaimed"},
                "start_time": "2025-01-01T00:00:00Z",
                "end_time": "2025-01-01T00:01:00Z",
                "results": ["{\"mcp_bench\": [{\"measures\": {\"latency\": {\"value\": 88.0}}}]}"]
            })
        } else {
            every_tool
                .iter()
                .find_map(|(tool, arguments)| (*tool == name).then(|| arguments.clone()))
                .expect("Missing arguments")
        };
        let body = call_tool_request(name, &arguments);
        let resp = mcp_post(&server, None, &body).await;
        if schemes.contains(&json!({"type": "noauth"})) {
            let result = json_rpc_result(resp, &body).await;
            assert_ne!(result["isError"], true, "{name}: {result}");
            assert!(result.get("_meta").is_none(), "{name}: {result}");
        } else {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{name}");
            let challenge = resp
                .headers()
                .get(WWW_AUTHENTICATE)
                .and_then(|value| value.to_str().ok())
                .expect("Missing challenge");
            assert!(
                challenge.starts_with(r#"Bearer resource_metadata=""#),
                "{name}: {challenge}"
            );
        }
    }
}

/// Seed a project with one of everything the tools read, through the tools themselves,
/// and return arguments that call every tool on it.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "test helper with one call per tool; indexing a serde_json value never panics"
)]
async fn seed_every_tool(
    server: &TestServer,
    tools: &Value,
    user: &TestUser,
    org: &TestOrg,
    project: &TestProject,
) -> Vec<(&'static str, Value)> {
    let project_slug: &str = project.slug.as_ref();
    let call = async |name: &str, mut arguments: Value| {
        arguments["project"] = json!(project_slug);
        let request = call_tool_request(name, &arguments);
        tool_content(&mcp_tool_result(server, tools, Some(&user.token), &request).await)
    };

    // The first user to sign up is the server admin, who registers hardware specs
    let spec = post_spec(
        server,
        user,
        json!({"name": "Bare Metal", "fallback": true}),
    )
    .await;
    let sandboxed = post_spec(
        server,
        user,
        json!({"name": "Sandboxed", "sandbox": "firecracker"}),
    )
    .await;
    let branch = call("create_branch", json!({"name": "main"})).await;
    let testbed = call(
        "create_testbed",
        json!({"name": "localhost", "spec": spec["uuid"]}),
    )
    .await;
    // A spec without a sandbox rides along as `"sandbox": null` in every testbed
    assert!(testbed["spec"]["sandbox"].is_null(), "{testbed}");
    call(
        "create_testbed",
        json!({"name": "sandboxed", "spec": sandboxed["uuid"]}),
    )
    .await;
    let measure = call("create_measure", json!({"name": "latency", "units": "ns"})).await;
    let threshold = call(
        "create_threshold",
        json!({
            "branch": branch["uuid"],
            "testbed": testbed["uuid"],
            "measure": measure["uuid"],
            "parameters": [{"threads": 4}],
            "test": "static",
            "upper_boundary": 100.0
        }),
    )
    .await;
    let run = |day: u8, value: f64| {
        let results = json!({
            "mcp_bench": [{"parameters": {"threads": 4}, "measures": {"latency": {"value": value}}}]
        });
        json!({
            "branch": branch["uuid"],
            "testbed": testbed["uuid"],
            "start_time": format!("2025-01-0{day}T00:00:00Z"),
            "end_time": format!("2025-01-0{day}T00:01:00Z"),
            "bmf_version": 1,
            "results": [results.to_string()]
        })
    };
    // A threshold only checks a metric once it has an earlier one to compare
    call("create_report", run(1, 10.0)).await;
    let report = call("submit_run", run(2, 1000.0)).await;
    let result = &report["results"][0][0];
    let benchmark = &result["benchmark"];
    let alerts = call("list_alerts", json!({})).await;
    let alert = &alerts["data"][0];
    assert!(alert.is_object(), "Expected an alert: {alerts}");
    // No report writes the `memory` measure, so no scan of its line changes the changepoint
    let memory = call(
        "create_measure",
        json!({"name": "memory", "units": "bytes"}),
    )
    .await;
    let watched = call(
        "create_threshold",
        json!({
            "branch": branch["uuid"],
            "testbed": testbed["uuid"],
            "measure": memory["uuid"],
            "test": "static",
            "upper_boundary": 100.0,
            "changepoint_model": changepoint_model()
        }),
    )
    .await;
    let changepoint = insert_changepoint(
        server,
        &watched,
        benchmark,
        &report,
        ChangepointState::Active,
    );

    let new_plot = json!({
        "title": "MCP Plot",
        "lower_value": false,
        "upper_value": false,
        "lower_boundary": false,
        "upper_boundary": true,
        "x_axis": "date_time",
        "layout": "stacked",
        "window": 2_592_000,
        "branches": [branch["uuid"]],
        "testbeds": [testbed["uuid"]],
        "benchmarks": [benchmark["uuid"]],
        "parameters": [{"threads": 4}],
        "measures": [measure["uuid"]],
        "metrics": ["p99", "value"],
        "hidden": ["1a2b3c4d5e6"],
        "focus": "0123456789abcdef"
    });
    let plot = call("create_plot", new_plot.clone()).await;

    let mut job_run = run(3, 10.0);
    job_run["job"] = json!({
        "image": push_image(server, user, project).await,
        "entrypoint": ["/bin/sh"],
        "cmd": ["-c", "bench"],
        "env": {"THREADS": "4"},
        "file_paths": ["/out/results.json"],
        "callback": {"url": "https://example.com/hook", "headers": {"X-Bench": "1"}}
    });
    let job = call("submit_run", job_run).await["job"].clone();
    let pending = call("view_job", json!({"job": job})).await;
    assert!(pending["callback"].is_object(), "{pending}");
    let job_uuid = serde_json::from_value(job.clone()).expect("Invalid job UUID");
    set_job_status(server, job_uuid, JobStatus::Failed);
    let output = serde_json::from_value(json!({
        "results": [{"exit_code": 1, "stdout": "out", "stderr": "err", "output": {"/out/results.json": "{}"}}],
        "error": "Benchmark failed"
    }))
    .expect("Invalid job output");
    server
        .context()
        .oci_storage()
        .job_output()
        .put(project.uuid, job_uuid, &output)
        .await
        .expect("Failed to store job output");
    let failed = call("view_job", json!({"job": job})).await;
    assert!(failed["output"].is_object(), "{failed}");

    // The window holds the seeded runs, so the plot draws their threshold and alert
    let perf = json!({
        "project": project_slug,
        "branches": branch["uuid"],
        "testbeds": testbed["uuid"],
        "benchmarks": benchmark["uuid"],
        "measures": measure["uuid"],
        "start_time": 1_735_603_200_000i64,
        "end_time": 1_735_948_800_000i64
    });
    let mut every_tool = vec![
        ("list_projects", json!({"organization": org.slug})),
        ("view_project", json!({})),
        ("list_reports", json!({})),
        ("view_report", json!({"report": report["uuid"]})),
        ("list_branches", json!({})),
        ("view_branch", json!({"branch": branch["uuid"]})),
        ("list_testbeds", json!({})),
        ("view_testbed", json!({"testbed": testbed["uuid"]})),
        ("list_benchmarks", json!({})),
        ("view_benchmark", json!({"benchmark": benchmark["uuid"]})),
        ("list_measures", json!({})),
        ("view_measure", json!({"measure": measure["uuid"]})),
        ("list_thresholds", json!({})),
        ("view_threshold", json!({"threshold": threshold["uuid"]})),
        ("list_alerts", json!({})),
        ("view_alert", json!({"alert": alert["uuid"]})),
        ("list_changepoints", json!({})),
        ("view_changepoint", json!({"changepoint": changepoint})),
        ("query_perf", perf),
        ("list_plots", json!({})),
        ("view_plot", json!({"plot": plot["uuid"]})),
        ("list_jobs", json!({})),
        ("view_job", json!({"job": job})),
        (
            "create_branch",
            json!({"name": "feature", "start_point": {"branch": branch["uuid"]}}),
        ),
        (
            "update_branch",
            json!({"branch": branch["uuid"], "name": "renamed"}),
        ),
        ("create_testbed", json!({"name": "other"})),
        (
            "update_testbed",
            json!({"testbed": testbed["uuid"], "name": "renamed"}),
        ),
        ("create_benchmark", json!({"name": "mcp_other"})),
        (
            "update_benchmark",
            json!({"benchmark": benchmark["uuid"], "name": "renamed"}),
        ),
        (
            "create_measure",
            json!({"name": "throughput", "units": "ops"}),
        ),
        (
            "update_measure",
            json!({"measure": measure["uuid"], "name": "renamed"}),
        ),
        (
            "create_threshold",
            json!({
                "branch": branch["uuid"],
                "testbed": testbed["uuid"],
                "measure": measure["uuid"],
                "parameters": [{"threads": 8}],
                "test": "static",
                "upper_boundary": 100.0
            }),
        ),
        (
            "update_threshold",
            json!({"threshold": threshold["uuid"], "test": "static", "upper_boundary": 200.0}),
        ),
        (
            "update_alert",
            json!({"alert": alert["uuid"], "status": "dismissed"}),
        ),
        (
            "update_changepoint",
            json!({"changepoint": changepoint, "status": "dismissed"}),
        ),
        ("create_plot", new_plot),
        (
            "update_plot",
            json!({"plot": plot["uuid"], "title": "Retitled", "focus": null}),
        ),
        ("create_report", run(4, 10.0)),
        ("submit_run", run(5, 10.0)),
        ("search_docs", json!({"query": "threshold limit"})),
        ("read_docs", json!({"url": "/docs/concepts/thresholds/"})),
    ];
    name_project(&mut every_tool, project_slug);
    every_tool
}

/// Name the project in the arguments of each tool that works on one.
fn name_project(every_tool: &mut [(&str, Value)], project_slug: &str) {
    for (tool, arguments) in every_tool {
        if !matches!(*tool, "list_projects" | "search_docs" | "read_docs")
            && let Some(arguments) = arguments.as_object_mut()
        {
            arguments.insert("project".to_owned(), json!(project_slug));
        }
    }
}

/// A changepoint model at the docs' settings.
fn changepoint_model() -> Value {
    json!({
        "test": "changepoint",
        "max_sample_size": 64,
        "upper_boundary": 0.05,
        "significance": 0.001
    })
}

/// Insert a changepoint in `state` on the line of the threshold's changepoint model for the
/// benchmark, at the version of the report, and return its UUID.
#[expect(clippy::expect_used, reason = "test helper")]
fn insert_changepoint(
    server: &TestServer,
    threshold: &Value,
    benchmark: &Value,
    report: &Value,
    state: ChangepointState,
) -> String {
    let uuid_of = |value: &Value| value["uuid"].as_str().expect("Missing UUID").to_owned();
    let mut conn = server.db_conn();
    let (project_id, testbed_id, measure_id, threshold_id, model_id) = schema::threshold::table
        .filter(schema::threshold::uuid.eq(uuid_of(threshold)))
        .select((
            schema::threshold::project_id,
            schema::threshold::testbed_id,
            schema::threshold::measure_id,
            schema::threshold::id,
            schema::threshold::changepoint_model_id,
        ))
        .first::<(i32, i32, i32, i32, Option<i32>)>(&mut conn)
        .expect("Failed to read the threshold");
    let (head_id, version_id) = schema::report::table
        .filter(schema::report::uuid.eq(uuid_of(report)))
        .select((schema::report::head_id, schema::report::version_id))
        .first::<(i32, i32)>(&mut conn)
        .expect("Failed to read the report");
    let (benchmark_id, variant_id) = schema::variant::table
        .inner_join(schema::benchmark::table)
        .filter(schema::benchmark::uuid.eq(uuid_of(benchmark)))
        .select((schema::benchmark::id, schema::variant::id))
        .first::<(i32, i32)>(&mut conn)
        .expect("Failed to read the variant");
    let uuid = ChangepointUuid::new();
    diesel::insert_into(schema::changepoint::table)
        .values((
            schema::changepoint::uuid.eq(uuid),
            schema::changepoint::project_id.eq(project_id),
            schema::changepoint::head_id.eq(head_id),
            schema::changepoint::testbed_id.eq(testbed_id),
            schema::changepoint::benchmark_id.eq(benchmark_id),
            schema::changepoint::variant_id.eq(variant_id),
            schema::changepoint::measure_id.eq(measure_id),
            schema::changepoint::metric.eq("value"),
            schema::changepoint::version_id.eq(version_id),
            schema::changepoint::threshold_id.eq(threshold_id),
            schema::changepoint::model_id.eq(model_id.expect("Missing changepoint model")),
            schema::changepoint::mean_before.eq(100.0),
            schema::changepoint::mean_after.eq(110.0),
            schema::changepoint::stddev_before.eq(2.0),
            schema::changepoint::stddev_after.eq(2.5),
            schema::changepoint::pvalue.eq(0.000_1),
            schema::changepoint::tstatistic.eq(Some(-21.5)),
            schema::changepoint::degrees_of_freedom.eq(98),
            schema::changepoint::status.eq(state),
            schema::changepoint::created.eq(at("2025-01-02T00:00:00Z")),
            schema::changepoint::modified.eq(at("2025-01-02T00:00:00Z")),
        ))
        .execute(&mut conn)
        .expect("Failed to insert a changepoint");
    uuid.to_string()
}

/// Register a hardware spec, which only the server admin can do.
#[expect(clippy::expect_used, reason = "test helper")]
async fn post_spec(server: &TestServer, admin: &TestUser, spec: Value) -> Value {
    let mut body = json!({
        "os": "linux",
        "architecture": "x86_64",
        "cpu": 2,
        "memory": 0x0001_0000_0000i64,
        "disk": 0x0002_8000_0000i64
    });
    if let (Some(body), Some(spec)) = (body.as_object_mut(), spec.as_object()) {
        body.extend(spec.clone());
    }
    let resp = server
        .client
        .post(server.api_url("/v0/specs"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Spec request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "Failed to create spec");
    resp.json().await.expect("Invalid spec")
}

/// Push an image to the project's registry and return its reference.
#[expect(clippy::expect_used, reason = "test helper")]
async fn push_image(server: &TestServer, user: &TestUser, project: &TestProject) -> String {
    let project_slug: &str = project.slug.as_ref();
    let token = server.oci_push_token(user, project);
    let config = server.upload_blob(project_slug, &token, b"config").await;
    let layer = server.upload_blob(project_slug, &token, b"layer").await;
    let resp = server
        .client
        .put(server.api_url(&format!("/v2/{project_slug}/manifests/v1")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&token),
        )
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/vnd.oci.image.manifest.v1+json",
        )
        .body(create_oci_manifest(&config, &layer))
        .send()
        .await
        .expect("Manifest push failed");
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "Failed to push manifest"
    );
    format!("localhost/{project_slug}:v1")
}

// Anonymous requests cannot read a private project
#[tokio::test]
async fn mcp_anonymous_private_project() {
    use bencher_json::project::Visibility;
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let user = server
        .signup("MCP Private", "mcp-private@bencher.dev")
        .await;
    let org = server.create_org(&user, "MCP Private Org").await;
    let project = server
        .create_project(&user, &org, "MCP Private Project")
        .await;

    {
        let mut conn = server.db_conn();
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::visibility.eq(Visibility::Private))
            .execute(&mut conn)
            .expect("Failed to update project visibility");
    }

    let project_slug: &str = project.slug.as_ref();
    let result = mcp_result(
        &server,
        None,
        &call_tool_request("view_project", &json!({"project": project_slug})),
    )
    .await;
    let error = tool_error(&result);
    assert!(error.starts_with("404"), "Expected 404 error: {error}");
}

// query_perf draws the console's plot, lines indexing into tables and aligned to shared points,
// with the project and a link that opens the same query on the public plot
#[tokio::test]
async fn mcp_query_perf_draws_the_console_plot() {
    let server = TestServer::new_at(at(PLOT_NOW)).await;
    let (user, project) = plot_project(&server, "draws").await;
    let arguments = seed_plot(&server, &user, &project).await;

    let content = tool_content(
        &mcp_result(
            &server,
            Some(&user.token),
            &call_tool_request("query_perf", &arguments),
        )
        .await,
    );

    assert_eq!(
        content["project"]["slug"], arguments["project"],
        "{content}"
    );
    assert_eq!(content["total"], 2, "{content}");
    assert_eq!(
        plot_lines(&content),
        [
            ("p99".to_owned(), vec![12.0, 22.0]),
            ("value".to_owned(), vec![10.0, 20.0])
        ],
        "{content}"
    );
    for (table, key) in [
        ("branches", "branches"),
        ("testbeds", "testbeds"),
        ("benchmarks", "benchmarks"),
        ("measures", "measures"),
    ] {
        assert_eq!(content[table][0]["uuid"], arguments[key], "{content}");
    }
    let reports = content["reports"].as_array().expect("Missing reports");
    let versions = reports
        .iter()
        .map(|report| (report["version"].clone(), report["hash"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        versions,
        [
            (json!(0), json!(seed_hash(1))),
            (json!(1), json!(seed_hash(2)))
        ],
        "{content}"
    );

    let url = plot_link(&content);
    assert_eq!(url.origin().ascii_serialization(), "http://localhost:3000");
    assert_eq!(url.path(), format!("/perf/{}", project.slug), "{url}");
    let keys = url.query_pairs().map(|(key, _)| key.into_owned());
    assert_eq!(
        keys.collect::<Vec<_>>(),
        ["branches", "testbeds", "benchmarks", "measures"],
        "{url}"
    );
    for key in ["branches", "testbeds", "benchmarks", "measures"] {
        assert_eq!(
            link_values(&url, key),
            [arguments[key].as_str().unwrap()],
            "{url}"
        );
    }
}

// `metrics` draws only the names it lists, and the link carries each of them,
// the parameters filter, and the window the call named
#[tokio::test]
async fn mcp_query_perf_metrics_pick_the_lines() {
    let server = TestServer::new_at(at(PLOT_NOW)).await;
    let (user, project) = plot_project(&server, "metrics").await;
    let mut arguments = seed_plot(&server, &user, &project).await;
    let (start_time, end_time) = (millis("2024-12-31T00:00:00Z"), millis(PLOT_NOW));
    arguments["metrics"] = json!("p99");
    arguments["parameters"] = json!(r#"{"threads":4}"#);
    arguments["start_time"] = json!(start_time);
    arguments["end_time"] = json!(end_time);

    let content = tool_content(
        &mcp_result(
            &server,
            Some(&user.token),
            &call_tool_request("query_perf", &arguments),
        )
        .await,
    );

    assert_eq!(content["total"], 1, "{content}");
    assert_eq!(
        plot_lines(&content),
        [("p99".to_owned(), vec![12.0, 22.0])],
        "{content}"
    );
    let url = plot_link(&content);
    assert_eq!(link_values(&url, "metrics"), ["p99"], "{url}");
    assert_eq!(
        link_values(&url, "parameters"),
        [r#"{"threads":4}"#],
        "{url}"
    );
    assert_eq!(
        link_values(&url, "start_time"),
        [start_time.to_string()],
        "{url}"
    );
    assert_eq!(
        link_values(&url, "end_time"),
        [end_time.to_string()],
        "{url}"
    );
}

// `formulas` is an array of formulas, never the console's encoded text; the tool says so, and the
// link carries each one with its bindings
#[tokio::test]
async fn mcp_query_perf_draws_formulas() {
    let server = TestServer::new_at(at(PLOT_NOW)).await;
    let (user, project) = plot_project(&server, "formulas").await;
    let mut arguments = seed_plot(&server, &user, &project).await;
    let latency = arguments["measures"].take();
    let query_perf = async |arguments: &Value| {
        mcp_result(
            &server,
            Some(&user.token),
            &call_tool_request("query_perf", arguments),
        )
        .await
    };
    arguments["metrics"] = json!("value");
    arguments["formulas"] = json!([
        { "expression": "latency" },
        { "name": "Rate, total", "expression": "threads + 1e3 / latency", "units": "ops" },
    ]);

    let content = tool_content(&query_perf(&arguments).await);
    assert_eq!(
        plot_lines(&content),
        [
            ("value".to_owned(), vec![10.0, 20.0]),
            ("value".to_owned(), vec![104.0, 54.0])
        ],
        "{content}"
    );
    let url = plot_link(&content);
    assert_eq!(
        link_values(&url, "measures"),
        [latency.as_str().unwrap()],
        "{url}"
    );
    let [formula] = &link_values(&url, "formulas")[..] else {
        panic!("Expected 1 formula: {url}");
    };
    assert_eq!(
        serde_json::from_str::<Value>(formula).expect("Failed to parse the formula"),
        json!({
            "name": "Rate, total",
            "expression": "threads + 1e3 / latency",
            "variables": { "latency": { "measure": latency }, "threads": { "parameter": "threads" } },
            "units": "ops",
        })
    );

    arguments["formulas"] = json!([{ "expression": "1 / (latency", "units": "ops" }]);
    assert_eq!(
        tool_error(&query_perf(&arguments).await),
        "400: Invalid tool arguments: Failed to validate expression: unexpected end\n\
         Docs: https://bencher.dev/docs/reference/errors/tool_arguments_invalid/\n\
         Error Code: tool_arguments_invalid"
    );

    let tool = query_perf_tool(&server).await;
    let input = &tool["inputSchema"];
    let formulas = &input["properties"]["formulas"];
    assert_eq!(formulas["type"], json!(["array", "null"]), "{formulas}");
    assert_eq!(
        formulas["items"]["required"],
        json!(["expression"]),
        "{formulas}"
    );
    let required = input["required"].as_array().expect("Missing required");
    assert!(!required.contains(&json!("measures")), "{input}");
    let description = tool["description"].as_str().unwrap_or_default();
    assert!(description.contains("`formulas`"), "{description}");
}

// `points` names the view the widget draws, in the link that opens it, Reports by leaving it out;
// the tool says so, and a view it does not know is refused
#[tokio::test]
async fn mcp_query_perf_points_name_the_view() {
    let server = TestServer::new_at(at(PLOT_NOW)).await;
    let (user, project) = plot_project(&server, "points").await;
    let mut arguments = seed_plot(&server, &user, &project).await;
    let query_perf = async |arguments: &Value| {
        mcp_result(
            &server,
            Some(&user.token),
            &call_tool_request("query_perf", arguments),
        )
        .await
    };

    arguments["points"] = json!("median");
    let median = tool_content(&query_perf(&arguments).await);
    assert_eq!(
        link_values(&plot_link(&median), "points"),
        ["median"],
        "{median}"
    );
    arguments["points"] = json!("reports");
    let reports = tool_content(&query_perf(&arguments).await);
    assert!(
        link_values(&plot_link(&reports), "points").is_empty(),
        "{reports}"
    );
    assert_eq!(
        reports["lines"], median["lines"],
        "the view changes no line"
    );

    arguments["points"] = json!("mean");
    let error = tool_error(&query_perf(&arguments).await);
    assert!(error.starts_with("400"), "Expected 400 error: {error}");

    let tool = query_perf_tool(&server).await;
    let input = &tool["inputSchema"]["properties"]["points"];
    let views = input["oneOf"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|view| view["enum"].as_array().cloned().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(views, [json!("reports"), json!("median")], "{input}");
    assert_eq!(input["default"], "reports", "{input}");
    let description = tool["description"].as_str().unwrap_or_default();
    assert!(description.contains("`points`"), "{description}");
}

// A private project's plot links to Explore, and an anonymous caller cannot read it
#[tokio::test]
async fn mcp_query_perf_private_project() {
    use bencher_json::project::Visibility;
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new_at(at(PLOT_NOW)).await;
    let (user, project) = plot_project(&server, "private").await;
    let arguments = seed_plot(&server, &user, &project).await;
    {
        let mut conn = server.db_conn();
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::visibility.eq(Visibility::Private))
            .execute(&mut conn)
            .expect("Failed to update project visibility");
    }
    let query_perf = call_tool_request("query_perf", &arguments);

    let content = tool_content(&mcp_result(&server, Some(&user.token), &query_perf).await);
    let url = plot_link(&content);
    assert_eq!(
        url.path(),
        format!("/console/projects/{}/explore", project.slug),
        "{url}"
    );
    assert_eq!(
        link_values(&url, "branches"),
        [arguments["branches"].as_str().unwrap()],
        "{url}"
    );

    let error = tool_error(&mcp_result(&server, None, &query_perf).await);
    assert!(error.starts_with("404"), "Expected 404 error: {error}");
}

// An anonymous plot reads at most the three months ending at its end, as over REST,
// while a signed in caller reads the window it names
#[tokio::test]
async fn mcp_query_perf_clamps_an_anonymous_window() {
    const PUBLIC_WINDOW_MILLIS: i64 = 92 * 24 * 60 * 60 * 1000;

    let server = TestServer::new_at(at(PLOT_NOW)).await;
    let (user, project) = plot_project(&server, "clamp").await;
    let mut arguments = seed_plot(&server, &user, &project).await;
    let (start_time, end_time) = (millis("2024-01-10T00:00:00Z"), millis(PLOT_NOW));
    arguments["start_time"] = json!(start_time);
    arguments["end_time"] = json!(end_time);
    let query_perf = call_tool_request("query_perf", &arguments);

    let anonymous = tool_content(&mcp_result(&server, None, &query_perf).await);
    assert_eq!(
        anonymous["window"],
        json!({
            "start_time": end_time - PUBLIC_WINDOW_MILLIS,
            "end_time": end_time,
            "clamped": true
        }),
        "{anonymous}"
    );

    let signed_in = tool_content(&mcp_result(&server, Some(&user.token), &query_perf).await);
    assert_eq!(
        signed_in["window"],
        json!({"start_time": start_time, "end_time": end_time, "clamped": false}),
        "{signed_in}"
    );
}

// A plot query is charged to a project key's project once, by the plot query itself
#[tokio::test]
async fn mcp_query_perf_charged_once() {
    let server = rate_limited_server(json!({"project": {"requests": {"minute": 2}}})).await;
    let owner = server
        .signup("MCP Plot Charged", "mcp-plot-charged@bencher.dev")
        .await;
    let org = server.create_org(&owner, "MCP Plot Charged Org").await;
    let project = server
        .create_project(&owner, &org, "MCP Plot Charged Project")
        .await;
    let key = server.create_project_key(&owner, &project, "mcp-key").await;
    let key: &str = key.key.as_ref();
    let tools_list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});

    // Boxes the project lacks draw an empty plot, so only the plot query charges the project
    let query_perf = call_tool_request(
        "query_perf",
        &json!({
            "project": project.slug,
            "branches": BranchUuid::new(),
            "testbeds": TestbedUuid::new(),
            "benchmarks": BenchmarkUuid::new(),
            "measures": MeasureUuid::new()
        }),
    );
    let content = tool_content(&mcp_result(&server, Some(key), &query_perf).await);
    assert_eq!(content["total"], 0, "{content}");
    assert_eq!(
        mcp_post(&server, Some(key), &tools_list).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        mcp_post(&server, Some(key), &tools_list).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

/// The frozen clock of the plot tests, whose default window holds the seeded runs.
const PLOT_NOW: &str = "2025-01-10T00:00:00Z";

#[expect(clippy::expect_used, reason = "test helper parsing fixed times")]
fn at(time: &str) -> DateTime {
    serde_json::from_value(json!(time)).expect("Invalid time")
}

fn millis(time: &str) -> i64 {
    DateTimeMillis::from(at(time)).into()
}

async fn plot_project(server: &TestServer, label: &str) -> (TestUser, TestProject) {
    let user = server
        .signup("MCP Plot", &format!("mcp-plot-{label}@bencher.dev"))
        .await;
    let org = server
        .create_org(&user, &format!("MCP Plot Org {label}"))
        .await;
    let project = server
        .create_project(&user, &org, &format!("MCP Plot Project {label}"))
        .await;
    (user, project)
}

/// Seed two runs of one variant whose latency reports `value` and `p99`,
/// and return the `query_perf` arguments that plot them.
#[expect(
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
async fn seed_plot(server: &TestServer, user: &TestUser, project: &TestProject) -> Value {
    let project_slug: &str = project.slug.as_ref();
    let mut report = Value::Null;
    for (day, value) in [(1, 10.0), (2, 20.0)] {
        let results = json!({
            "mcp_bench": [{
                "parameters": {"threads": 4},
                "measures": {"latency": {"value": value, "p99": value + 2.0}}
            }]
        });
        let arguments = json!({
            "project": project_slug,
            "branch": "main",
            "testbed": "localhost",
            "hash": seed_hash(day),
            "start_time": format!("2025-01-0{day}T00:00:00Z"),
            "end_time": format!("2025-01-0{day}T00:01:00Z"),
            "bmf_version": 1,
            "results": [results.to_string()]
        });
        let request = call_tool_request("create_report", &arguments);
        report = tool_content(&mcp_result(server, Some(&user.token), &request).await);
    }
    let result = &report["results"][0][0];
    json!({
        "project": project_slug,
        "branches": report["branch"]["uuid"],
        "testbeds": report["testbed"]["uuid"],
        "benchmarks": result["benchmark"]["uuid"],
        "measures": result["measures"][0]["measure"]["uuid"]
    })
}

/// The git hash of the seeded run on `day`.
fn seed_hash(day: u8) -> String {
    format!("{day:0>40}")
}

/// Each line of a plot as its metric name and its values.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper; indexing a serde_json value never panics"
)]
fn plot_lines(content: &Value) -> Vec<(String, Vec<f64>)> {
    content["lines"]
        .as_array()
        .expect("Missing lines")
        .iter()
        .map(|line| {
            let metric = line["metric"].as_str().expect("Missing metric").to_owned();
            let values = line["series"]["y"]
                .as_array()
                .expect("Missing values")
                .iter()
                .map(|value| value.as_f64().expect("Missing value"))
                .collect();
            (metric, values)
        })
        .collect()
}

#[expect(clippy::expect_used, reason = "test helper")]
fn plot_link(content: &Value) -> reqwest::Url {
    content["url"]
        .as_str()
        .expect("Missing url")
        .parse()
        .expect("Invalid url")
}

/// Every value of `key` in the link, in order, as Explore reads each pair.
fn link_values(url: &reqwest::Url, key: &str) -> Vec<String> {
    url.query_pairs()
        .filter(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
        .collect()
}

// Kills a legacy token at `/mcp` that is not its row's user, or one accepted when revoked, past
// its row's expiration, held by a locked user, or with no row, whatever its signature.
#[tokio::test]
async fn mcp_legacy_token_by_its_row() {
    use bencher_api_tests::helpers::{seed_token, seed_token_jwt};
    use bencher_json::{DateTime, project::Visibility};
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let user = server.signup("MCP Legacy", "mcp-legacy@bencher.dev").await;
    let locked = server
        .signup("MCP Locked", "mcp-legacy-locked@bencher.dev")
        .await;
    let org = server.create_org(&user, "MCP Legacy Org").await;
    let project = server
        .create_project(&user, &org, "MCP Legacy Project")
        .await;
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::visibility.eq(Visibility::Private))
        .execute(&mut server.db_conn())
        .expect("Failed to make the project private");
    let view = call_tool_request("view_project", &json!({"project": project.slug}));

    let live = seed_token(&server, &user, "Live");
    let content = tool_content(&mcp_result(&server, Some(live.token.as_ref()), &view).await);
    assert_eq!(content["uuid"], project.uuid.to_string());

    let revoked = seed_token(&server, &user, "Revoked");
    diesel::update(schema::token::table.filter(schema::token::uuid.eq(revoked.uuid)))
        .set(schema::token::revoked.eq(Some(server.context().clock.now())))
        .execute(&mut server.db_conn())
        .expect("Failed to revoke the token");
    let expired = server
        .token_key()
        .new_api_key(user.email.clone(), u32::MAX - 1)
        .expect("Failed to mint a token");
    seed_token_jwt(
        &server,
        &user,
        "Expired",
        &expired,
        DateTime::try_from(server.context().clock.now().timestamp() - 1).expect("Invalid time"),
    );
    let locked_token = seed_token(&server, &locked, "Locked").token;
    diesel::update(schema::user::table.filter(schema::user::uuid.eq(locked.uuid)))
        .set(schema::user::locked.eq(true))
        .execute(&mut server.db_conn())
        .expect("Failed to lock the user");
    let rowless = server
        .token_key()
        .new_api_key(user.email.clone(), u32::MAX - 2)
        .expect("Failed to mint a token");

    for (case, token) in [
        ("revoked", &revoked.token),
        ("expired", &expired),
        ("locked", &locked_token),
        ("rowless", &rowless),
    ] {
        let resp = mcp_post(&server, Some(token.as_ref()), &view).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{case}");
    }
}

// Malformed tool arguments are a tool error, not a protocol error
#[tokio::test]
async fn mcp_invalid_tool_arguments() {
    let server = TestServer::new().await;

    let result = mcp_result(
        &server,
        None,
        &call_tool_request("view_project", &json!({"not_a_field": true})),
    )
    .await;

    let error = tool_error(&result);
    assert!(error.starts_with("400"), "Expected 400 error: {error}");
}

// Content negotiation headers never fail a request: every body is read as JSON
#[tokio::test]
async fn mcp_content_type_not_required() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .post(server.api_url("/mcp"))
        .header(reqwest::header::CONTENT_TYPE, "text/plain")
        .body(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string())
        .send()
        .await
        .expect("MCP request failed");

    assert_eq!(resp.status(), StatusCode::OK);
}

// Legacy clients are answered with the protocol version they initialize with
#[tokio::test]
async fn mcp_initialize_legacy_versions() {
    let server = TestServer::new().await;

    for version in ["2025-03-26", "2025-11-25"] {
        let result = mcp_result(&server, None, &initialize_request(version)).await;
        assert_eq!(result["protocolVersion"], version);
    }
}

// `2026-07-28` discovery lists the supported protocol versions and the server's capabilities
#[tokio::test]
async fn mcp_discover() {
    let server = TestServer::new().await;

    let result = mcp_result_2026(&server, None, &request_2026("server/discover", json!({}))).await;

    assert_eq!(
        result["supportedVersions"],
        json!(["2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28"])
    );
    assert!(result["capabilities"]["tools"].is_object());
    assert!(result["instructions"].is_string());
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "bencher"
    );
}

// A protocol version header that disagrees with the body is rejected,
// and the SDK's error response still carries the CORS headers
#[tokio::test]
async fn mcp_protocol_version_header_mismatch() {
    let server = TestServer::new().await;

    let resp = mcp_request(&server, None, &initialize_request("2025-03-26"))
        .header("MCP-Protocol-Version", "2025-06-18")
        .send()
        .await
        .expect("MCP request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_cors_headers(resp.headers());
}

// Responses and the preflight carry the CORS headers browser clients need
#[tokio::test]
async fn mcp_cors_headers() {
    let server = TestServer::new().await;

    let resp = mcp_post(
        &server,
        None,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_cors_headers(resp.headers());

    let resp = server
        .client
        .request(reqwest::Method::OPTIONS, server.api_url("/mcp"))
        .send()
        .await
        .expect("MCP preflight failed");
    assert!(resp.status().is_success(), "Preflight failed: {resp:?}");
    assert_cors_headers(resp.headers());
}

// Neither the `Host` nor the `Origin` header is validated:
// the server is reached through public hostnames by cross-origin clients
#[tokio::test]
async fn mcp_public_host_and_cross_origin() {
    let server = TestServer::new().await;

    let resp = mcp_request(
        &server,
        None,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .header(reqwest::header::HOST, "api.bencher.dev")
    .header(reqwest::header::ORIGIN, "https://client.example")
    .send()
    .await
    .expect("MCP request failed");

    assert_eq!(resp.status(), StatusCode::OK);
}

// Anonymous requests are throttled per IP address before the SDK handles them,
// while signed-in requests are charged to their credential whatever they are
#[tokio::test]
async fn mcp_public_rate_limit() {
    let server = rate_limited_server(json!({"public": {"requests": {"minute": 1}}})).await;
    let user = server
        .signup("MCP Throttled", "mcp-throttled@bencher.dev")
        .await;
    let org = server.create_org(&user, "MCP Throttled Org").await;
    let project = server
        .create_project(&user, &org, "MCP Throttled Project")
        .await;
    let key = server.create_project_key(&user, &project, "mcp-key").await;

    let post_from_ip = async |bearer: Option<&str>, body: Value| {
        mcp_request(&server, bearer, &body)
            .header("X-Forwarded-For", "203.0.113.7")
            .send()
            .await
            .expect("MCP request failed")
            .status()
    };
    let tools_list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});

    assert_eq!(post_from_ip(None, tools_list.clone()).await, StatusCode::OK);
    assert_eq!(
        post_from_ip(None, tools_list.clone()).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        post_from_ip(
            None,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )
        .await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // With OAuth unset, an anonymous tool call over the limit is refused, not asked to sign in
    assert_eq!(
        post_from_ip(None, call_tool_request("list_projects", &json!({}))).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    let bearers: [&str; 2] = [&user.token, key.key.as_ref()];
    for bearer in bearers {
        assert_eq!(
            post_from_ip(Some(bearer), call_tool_request("list_projects", &json!({}))).await,
            StatusCode::OK
        );
        assert_eq!(
            post_from_ip(Some(bearer), tools_list.clone()).await,
            StatusCode::OK
        );
    }
    // Messages the SDK does not dispatch as a tool call are charged to their credential too
    assert_eq!(
        post_from_ip(
            Some(&user.token),
            json!({
                "jsonrpc": "2.0",
                "id": 42,
                "method": "tools/call",
                "params": {"name": "list_projects", "arguments": 5}
            })
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        post_from_ip(
            Some(&user.token),
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "params": {"name": "list_projects", "arguments": {}}
            })
        )
        .await,
        StatusCode::ACCEPTED
    );
}

// An anonymous tool call is charged to its address once, like every other anonymous message
#[tokio::test]
async fn mcp_anonymous_charged_once() {
    let server = rate_limited_server(json!({"public": {"requests": {"minute": 2}}})).await;

    let mut statuses = Vec::new();
    for _ in 0..3 {
        let status = mcp_request(
            &server,
            None,
            &call_tool_request("list_projects", &json!({})),
        )
        .header("X-Forwarded-For", "203.0.113.8")
        .send()
        .await
        .expect("MCP request failed")
        .status();
        statuses.push(status);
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

// Signed-in messages are charged to their credential whatever their method: a user's to the user,
// and a project key's to its project, where a tool call is charged once, by the tool
#[tokio::test]
async fn mcp_signed_in_charged_to_credential() {
    let server = rate_limited_server(json!({
        "user": {"requests": {"minute": 4}},
        "project": {"requests": {"minute": 3}}
    }))
    .await;
    let reader = server.signup("MCP Reader", "mcp-reader@bencher.dev").await;
    let owner = server.signup("MCP Owner", "mcp-owner@bencher.dev").await;
    let org = server.create_org(&owner, "MCP Charged Org").await;
    let project = server
        .create_project(&owner, &org, "MCP Charged Project")
        .await;
    let key = server.create_project_key(&owner, &project, "mcp-key").await;
    let tools_list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});

    let mut statuses = Vec::new();
    for _ in 0..5 {
        statuses.push(
            mcp_post(&server, Some(&reader.token), &tools_list)
                .await
                .status(),
        );
    }
    assert_eq!(
        statuses,
        [
            StatusCode::OK,
            StatusCode::OK,
            StatusCode::OK,
            StatusCode::OK,
            StatusCode::TOO_MANY_REQUESTS
        ]
    );

    let key: &str = key.key.as_ref();
    for _ in 0..2 {
        assert_eq!(
            mcp_post(&server, Some(key), &tools_list).await.status(),
            StatusCode::OK
        );
    }
    let view_project = call_tool_request("view_project", &json!({"project": project.slug}));
    tool_content(&mcp_result(&server, Some(key), &view_project).await);
    assert_eq!(
        mcp_post(&server, Some(key), &tools_list).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[expect(clippy::expect_used, reason = "test helper parsing fixed rate limits")]
async fn rate_limited_server(rate_limiting: Value) -> TestServer {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(rate_limiting).expect("Invalid rate limiting");
    TestServer::new_with_rate_limiting(RateLimiting::from(rate_limiting)).await
}

/// Assert the CORS headers a browser based MCP client needs.
#[expect(clippy::expect_used, reason = "test helper")]
fn assert_cors_headers(headers: &reqwest::header::HeaderMap) {
    assert_eq!(
        headers.get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN),
        Some(&reqwest::header::HeaderValue::from_static("*")),
        "Missing allowed origin"
    );
    let allow_headers = headers
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_HEADERS)
        .and_then(|value| value.to_str().ok())
        .expect("Missing allowed headers");
    for header in [
        "Content-Type",
        "Authorization",
        "Mcp-Protocol-Version",
        "Mcp-Method",
        "Mcp-Name",
    ] {
        assert!(
            allow_headers.contains(header),
            "Missing allowed header {header}: {allow_headers}"
        );
    }
}
