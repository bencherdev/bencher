#![cfg(feature = "plus")]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for the tools that read the docs, and for the MCP server card.

use bencher_api_tests::{TestServer, TestServerOptions, helpers::oauth_server};
use bencher_json::system::config::JsonRateLimiting;
use bencher_schema::context::RateLimiting;
use http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::{
    console::{Answer, Console, Route},
    mcp::{call_tool_request, mcp_post, mcp_request, mcp_result, tool_error},
};

const PATH: &str = "/docs/concepts/thresholds.md";
const TWIN: &str = "---
title: \"Thresholds\"
---

> **For agents.** This is the Markdown twin of a Bencher docs page.
>
> - Search with 2 to 4 keywords, do not crawl: `/.well-known/search?q=<QUERY>`

# Thresholds

A Threshold checks each result.

## Percentage {#percentage}

See [Branches](/docs/concepts/branches.md).

## Static {#static}

A fixed limit.
";

/// What the search answers for `threshold limit`, as a self-hosted console writes it.
fn hits() -> Value {
    json!({"query": "threshold limit", "lang": "en", "hits": [
        {
            "url": "/docs/concepts/thresholds/#static",
            "path": "/docs/concepts/thresholds/#static",
            "title": "Thresholds",
            "heading": "Static",
            "section": "concepts",
            "score": 1,
            "snippet": "A fixed limit.",
            "markdown": "## Static\n\nA fixed limit."
        },
        {
            "url": "/docs/concepts/thresholds/",
            "path": "/docs/concepts/thresholds/",
            "title": "Thresholds",
            "section": "concepts",
            "score": 0.5,
            "snippet": "A Threshold checks each result.",
            "markdown": "A [Threshold](/docs/concepts/branches/) checks each result."
        }
    ]})
}

/// The routes that both docs tools need.
pub fn docs() -> Vec<Route> {
    vec![
        (PATH, Answer::markdown(TWIN)),
        (
            "/.well-known/search?q=threshold%20limit&lang=en",
            Answer::json(&hits()),
        ),
    ]
}

/// A server whose console answers `routes`.
async fn server_with(routes: Vec<Route>, options: TestServerOptions) -> (TestServer, Console) {
    let console = Console::start(routes).await;
    let server = TestServer::new_with_options(TestServerOptions {
        console_url: Some(console.url()),
        ..options
    })
    .await;
    (server, console)
}

async fn call(server: &TestServer, tool: &str, arguments: &Value) -> Value {
    mcp_result(server, None, &call_tool_request(tool, arguments)).await
}

fn origin(console: &Console) -> String {
    console.url().origin().ascii_serialization()
}

fn sent<'a>(resp: &'a reqwest::Response, header: &str) -> Option<&'a str> {
    resp.headers()
        .get(header)
        .and_then(|value| value.to_str().ok())
}

/// The Markdown of a successful call, which is all that a docs tool answers with.
#[expect(clippy::expect_used, reason = "test helper")]
fn markdown(result: &Value) -> &str {
    assert_ne!(result["isError"], true, "Unexpected tool error: {result}");
    assert_eq!(result.get("structuredContent"), None, "{result}");
    result
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .expect("Missing text")
}

// Kills a search that loses a section or its order, and a URL that an agent cannot open as it is
#[tokio::test]
async fn search_docs_returns_the_search_s_sections() {
    let (server, console) = server_with(docs(), TestServerOptions::default()).await;
    let origin = origin(&console);

    let result = call(
        &server,
        "search_docs",
        &json!({"query": " threshold limit "}),
    )
    .await;

    assert_eq!(
        markdown(&result),
        format!(
            "[Thresholds: Static]({origin}/docs/concepts/thresholds/#static)

## Static

A fixed limit.

---

[Thresholds]({origin}/docs/concepts/thresholds/)

A [Threshold]({origin}/docs/concepts/branches/) checks each result."
        )
    );
}

// Kills a long section that fills an agent's context, or that ends with no word of the rest
#[tokio::test]
async fn search_docs_cuts_a_long_section() {
    let line = "工".repeat(99);
    let section = |lines: usize| [line.as_str()].repeat(lines).join("\n");
    let hit = |path: &str, markdown: String| json!({"path": path, "title": "Long", "score": 1, "markdown": markdown});
    let hits = json!({"hits": [
        hit("/docs/a/#fits", format!("{}\n", section(40))),
        hit("/docs/a/#long", section(41)),
    ]});
    let route = "/.well-known/search?q=long&lang=en";
    let (server, console) = server_with(
        vec![(route, Answer::json(&hits))],
        TestServerOptions::default(),
    )
    .await;

    let result = call(&server, "search_docs", &json!({"query": "long"})).await;

    let url = format!("{}/docs/a/", origin(&console));
    let part = section(40);
    assert_eq!(
        markdown(&result),
        format!(
            "[Long]({url}#fits)\n\n{part}\n\n---\n\n[Long]({url}#long)\n\n{part}\n\n**This section is cut.** `read_docs` returns all of it: {url}#long"
        )
    );
}

// Kills a search in English for a reader of another language, a query that adds a parameter of its
// own, and an empty answer that does not say what to do next
#[tokio::test]
async fn search_docs_searches_the_asked_language() {
    let none = Answer::json(&json!({"query": "", "lang": "de", "hits": []}));
    let (server, _console) = server_with(
        vec![("/.well-known/search?q=limit%26lang%3Dfr%23x&lang=de", none)],
        TestServerOptions::default(),
    )
    .await;

    let arguments = json!({"query": "limit&lang=fr#x", "lang": "de"});
    let result = call(&server, "search_docs", &arguments).await;

    let answer = markdown(&result);
    assert!(
        answer.starts_with("No section holds every word"),
        "{answer}"
    );
    for arguments in [
        json!({"query": "  "}),
        json!({"query": "\u{feff}"}),
        json!({"query": "limit", "lang": "xx"}),
    ] {
        let error = tool_error(&call(&server, "search_docs", &arguments).await);
        assert!(error.starts_with("400"), "{error}");
    }
}

// Kills a page that is not its twin, a section that is not the search's, and a section read from
// a URL that the search did not write
#[tokio::test]
async fn read_docs_returns_the_twin_or_one_section() {
    let (server, console) = server_with(docs(), TestServerOptions::default()).await;
    let origin = origin(&console);

    let page = call(
        &server,
        "read_docs",
        &json!({"url": "https://bencher.dev/docs/concepts/thresholds/"}),
    )
    .await;
    assert_eq!(
        markdown(&page),
        TWIN.trim_end()
            .replace("`/.well-known", &format!("`{origin}/.well-known"))
            .replace("(/docs", &format!("({origin}/docs"))
    );

    let search = call(&server, "search_docs", &json!({"query": "threshold limit"})).await;
    let url = format!("{origin}/docs/concepts/thresholds/#static");
    assert!(markdown(&search).contains(&format!("]({url})")), "{search}");
    let section = call(&server, "read_docs", &json!({"url": url})).await;
    assert_eq!(markdown(&section), "## Static {#static}\n\nA fixed limit.");
}

/// A page of `length` characters whose last section, in Japanese, starts well inside the limit, and
/// so does a heading in it that has no anchor.
fn long_page(length: usize) -> String {
    let head = format!(
        "---\ntitle: \"Long\"\n---\n\n# Long\n\n## First {{#first}}\n\n{}\n\n### 工具 {{#工具}}\n\nRun it.\n\n#### Response\n\n",
        "工".repeat(30_000)
    );
    let last = "\n\n## [Keep Going: Next](https://bencher.dev/docs/next.md)";
    let rest = length - head.chars().count() - last.chars().count();
    format!("{head}{}{last}", "具".repeat(rest))
}

// Kills an answer that a client keeps from its model for its length, a section cut in 2 where it
// could be left out whole, a rest that an agent cannot ask for, and bytes counted as characters
#[tokio::test]
async fn read_docs_cuts_a_long_page_at_a_section() {
    let page = long_page(48_001);
    let (server, console) = server_with(
        vec![
            (
                "/docs/fits.md",
                Answer::markdown(&format!("{}\n", long_page(48_000))),
            ),
            ("/docs/long.md", Answer::markdown(&page)),
            ("/docs/old.md", Answer::moved("/docs/fits.md")),
        ],
        TestServerOptions::default(),
    )
    .await;

    let fits = call(&server, "read_docs", &json!({"url": "/docs/fits/"})).await;
    assert_eq!(markdown(&fits), long_page(48_000));

    let long = call(&server, "read_docs", &json!({"url": "/docs/long/"})).await;
    let (whole, _) = page.split_once("\n\n### 工具").expect("Missing section");
    let missing = 48_001 - whole.chars().count();
    assert_eq!(
        markdown(&long),
        format!(
            "{whole}\n\n---\n\n**This page is cut.** {missing} of its 48001 characters are left out. `read_docs` returns each section left out at this page's URL with its anchor:\n\n- `#工具`"
        )
    );

    // Where the page is now counts too.
    let moved = call(&server, "read_docs", &json!({"url": "/docs/old/"})).await;
    let moved = markdown(&moved);
    let first = format!(
        "This page moved to {}/docs/fits/\n\n---\n",
        origin(&console)
    );
    assert!(moved.starts_with(&first), "{first}");
    assert!(moved.ends_with("- `#工具`"), "{first}");
}

// Kills a section over the limit that is not cut, or is cut inside a line, and a list of the rest
// that is itself over the limit
#[tokio::test]
async fn read_docs_cuts_what_no_section_shortens() {
    let line = "a".repeat(99);
    let lines = [line.as_str()].repeat(600).join("\n");
    let sections = (0..3_000)
        .map(|at| format!("## S {{#section-{at}}}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (server, _console) = server_with(
        vec![
            (
                "/docs/one.md",
                Answer::markdown(&format!(
                    "---\ntitle: \"One\"\n---\n\n## One {{#one}}\n\n{lines}\n"
                )),
            ),
            (
                "/docs/many.md",
                Answer::markdown(&format!("---\ntitle: \"Many\"\n---\n\n{sections}")),
            ),
        ],
        TestServerOptions::default(),
    )
    .await;

    let one = call(&server, "read_docs", &json!({"url": "/docs/one/#one"})).await;
    let one = markdown(&one);
    let (part, rest) = one.split_once("\n\n---\n\n").expect("Not cut");
    assert!(part.ends_with(&format!("\n{line}")), "{rest}");
    assert!(rest.starts_with("**This section is cut.**"), "{rest}");
    assert!(rest.contains("from the web"), "{rest}");

    let many = call(&server, "read_docs", &json!({"url": "/docs/many/"})).await;
    let many = markdown(&many);
    assert!(many.ends_with("which `search_docs` finds"), "{many}");
    for answer in [one, many] {
        let length = answer.chars().count();
        assert!((43_000..=48_000).contains(&length), "{length}");
    }
}

// Kills an old address with an empty answer, one that loses its section or the one it moved to, and
// a post that the server does not hold, sent back to `read_docs` for ever or refused for its section
#[tokio::test]
async fn read_docs_follows_a_page_that_moved() {
    const POINTER: &str =
        "This page is at [https://bencher.dev/learn/talks/](https://bencher.dev/learn/talks.md).\n";
    let mut routes = docs();
    routes.push(("/docs/explanation/thresholds.md", Answer::moved(PATH)));
    routes.push((
        "/docs/fixed.md",
        Answer::moved("/docs/concepts/thresholds.md#static"),
    ));
    routes.push(("/learn/talks.md", Answer::markdown(POINTER)));
    let (server, console) = server_with(routes, TestServerOptions::default()).await;

    for (url, section) in [
        ("/docs/explanation/thresholds/#static", "static"),
        ("/docs/fixed/", "static"),
        ("/docs/fixed/#percentage", "percentage"),
    ] {
        let read = call(&server, "read_docs", &json!({"url": url})).await;
        let answer = markdown(&read);
        let moved = format!(
            "This page moved to {}/docs/concepts/thresholds/#{section}\n\n## ",
            origin(&console)
        );
        assert!(answer.starts_with(&moved), "{url}: {answer}");
        let heading = answer.lines().nth(2).unwrap_or_default();
        assert!(
            heading.ends_with(&format!(" {{#{section}}}")),
            "{url}: {answer}"
        );
    }

    let post = call(&server, "read_docs", &json!({"url": "/learn/talks/#first"})).await;
    let post = markdown(&post);
    assert!(post.starts_with(POINTER), "{post}");
    assert!(post.contains("from the web"), "{post}");
}

// Kills a missing page or section that leaves an agent with nowhere to go, or that asks it to sign
// in for docs that need no credential
#[tokio::test]
async fn read_docs_names_the_next_step_for_what_is_missing() {
    let options = TestServerOptions {
        oauth: Some(oauth_server()),
        ..TestServerOptions::default()
    };
    let (server, _console) = server_with(docs(), options).await;

    let error = tool_error(&call(&server, "read_docs", &json!({"url": "/docs/nope/"})).await);
    assert!(error.starts_with("404"), "{error}");
    assert!(error.contains("`search_docs`"), "{error}");
    assert!(error.contains("Error Code: docs_not_found"), "{error}");
    assert!(!error.contains("Authorization"), "{error}");

    let arguments = json!({"url": "/docs/concepts/thresholds/#nope"});
    let error = tool_error(&call(&server, "read_docs", &arguments).await);
    assert!(error.starts_with("404"), "{error}");
    assert!(
        error.contains("\n- `#percentage`\n- `#static`\n"),
        "{error}"
    );
    assert!(!error.contains("Authorization"), "{error}");
}

// Kills a hostile address that reaches the network, whatever `DocsPage` alone would say of it
#[tokio::test]
async fn read_docs_sends_nothing_for_a_hostile_address() {
    let (server, console) = server_with(docs(), TestServerOptions::default()).await;
    let origin = origin(&console);

    for url in [
        "https://evil.example/docs/start/".to_owned(),
        "https://user@bencher.dev/docs/start/".to_owned(),
        "https://bencher.dev:8443/docs/start/".to_owned(),
        "file:///docs/start/".to_owned(),
        "/docs/../console/".to_owned(),
        "/docs/%2e%2e/console/".to_owned(),
        "/docs/..\\console/".to_owned(),
        format!("{origin}@evil.example/docs/start/"),
        format!("{origin}/console/"),
        format!("/docs/{}/", "a".repeat(17_000)),
    ] {
        let error = tool_error(&call(&server, "read_docs", &json!({"url": url})).await);
        assert!(error.starts_with("400"), "{url}: {error}");
        assert!(error.contains("`search_docs`"), "{url}: {error}");
    }
    assert_eq!(console.requests(), Vec::<String>::new());
}

// Kills a redirect that leads the server off its console, or out of the docs, or around for ever
#[tokio::test]
async fn read_docs_follows_no_redirect_out_of_the_docs() {
    let other = Console::start(docs()).await;
    let elsewhere = format!("{}docs/concepts/thresholds.md", other.url());
    let protocol_relative = elsewhere.replace("http:", "");
    let (server, _console) = server_with(
        vec![
            ("/docs/a.md", Answer::moved(&elsewhere)),
            ("/docs/b.md", Answer::moved(&protocol_relative)),
            ("/docs/c.md", Answer::moved("/api/v0/server/version")),
            (
                "/docs/d.md",
                Answer::moved("/docs/../api/v0/server/version"),
            ),
            ("/docs/e.md", Answer::moved("/docs/e.md")),
        ],
        TestServerOptions::default(),
    )
    .await;

    for url in ["/docs/a/", "/docs/b/", "/docs/c/", "/docs/d/", "/docs/e/"] {
        let error = tool_error(&call(&server, "read_docs", &json!({"url": url})).await);
        assert!(error.starts_with("503"), "{url}: {error}");
        assert!(error.contains("redirected"), "{url}: {error}");
    }
    assert_eq!(other.requests(), Vec::<String>::new());
}

// Kills a caller's credential or headers sent on to the console
#[tokio::test]
async fn docs_tools_send_the_console_nothing_of_the_caller() {
    let (server, console) = server_with(docs(), TestServerOptions::default()).await;
    let user = server
        .signup("Docs Reader", "docs-reader@bencher.dev")
        .await;

    for (tool, arguments) in [
        ("search_docs", json!({"query": "threshold limit"})),
        ("read_docs", json!({"url": "/docs/concepts/thresholds/"})),
    ] {
        let resp = mcp_request(
            &server,
            Some(&user.token),
            &call_tool_request(tool, &arguments),
        )
        .header("Cookie", "session=secret")
        .header("X-Forwarded-For", "203.0.113.9")
        .header("User-Agent", "caller/1.0")
        .send()
        .await
        .expect("MCP request failed");
        assert_eq!(resp.status(), StatusCode::OK, "{tool}");
    }
    let requests = console.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    for request in requests {
        let request = request.to_lowercase();
        for sent in ["authorization", "cookie", "x-forwarded-for", "caller/1.0"] {
            assert!(!request.contains(sent), "{sent}: {request}");
        }
        assert!(!request.contains(&user.token.to_lowercase()), "{request}");
    }
}

// Kills a console that is old, broken, or down answered with a server error, an empty page, or its
// HTML, and a body that the server reads without end
#[tokio::test]
async fn a_console_without_its_docs_is_a_tool_error() {
    let html = Answer::new(200, ("content-type", "text/html"), "<!doctype html>");
    let broken = Answer::new(500, ("content-type", "text/plain"), "");
    let endless = Answer::markdown(&"x".repeat(5 * 1024 * 1024));
    let (server, _console) = server_with(
        vec![
            ("/docs/html.md", html),
            ("/docs/broken.md", broken),
            ("/docs/endless.md", endless),
        ],
        TestServerOptions::default(),
    )
    .await;
    for (tool, arguments) in [
        ("search_docs", json!({"query": "threshold"})),
        ("read_docs", json!({"url": "/docs/html/"})),
        ("read_docs", json!({"url": "/docs/broken/"})),
        ("read_docs", json!({"url": "/docs/endless/"})),
    ] {
        let error = tool_error(&call(&server, tool, &arguments).await);
        assert!(error.starts_with("503"), "{arguments}: {error}");
        assert!(
            error.contains("Error Code: docs_unavailable"),
            "{arguments}: {error}"
        );
    }

    let closed = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .and_then(|listener| listener.local_addr())
        .expect("Failed to find a free port");
    let server = TestServer::new_with_options(TestServerOptions {
        console_url: Some(format!("http://{closed}").parse().expect("Invalid URL")),
        ..TestServerOptions::default()
    })
    .await;
    let arguments = json!({"url": "/docs/concepts/thresholds/"});
    let error = tool_error(&call(&server, "read_docs", &arguments).await);
    assert!(error.starts_with("503"), "{error}");
    assert!(error.contains(&closed.to_string()), "{error}");
}

// Kills a docs tool that a project key calls without limit, since it reaches no project to charge
#[tokio::test]
async fn docs_tools_are_charged_to_a_project_key() {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(json!({"project": {"requests": {"minute": 2}}}))
            .expect("Invalid rate limiting");
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    };
    let (server, _console) = server_with(docs(), options).await;
    let user = server.signup("Docs Key", "docs-key@bencher.dev").await;
    let org = server.create_org(&user, "Docs Key Org").await;
    let project = server.create_project(&user, &org, "Docs Key Project").await;
    // Creating the key is the project's first charged request
    let key = server.create_project_key(&user, &project, "mcp-key").await;

    let read = call_tool_request("read_docs", &json!({"url": "/docs/concepts/thresholds/"}));
    let mut statuses = Vec::new();
    for _ in 0..2 {
        let resp = mcp_post(&server, Some(key.key.as_ref()), &read).await;
        statuses.push(resp.status());
    }
    assert_eq!(statuses, [StatusCode::OK, StatusCode::TOO_MANY_REQUESTS]);
}

// Kills a card that a browser cannot read, or that names any endpoint but the one it was asked at
#[tokio::test]
async fn server_card_names_the_endpoint_it_sits_under() {
    let options = TestServerOptions {
        oauth: Some(oauth_server()),
        ..TestServerOptions::default()
    };
    let (server, console) = server_with(Vec::new(), options).await;

    let resp = server
        .client
        .get(server.api_url("/mcp/server-card"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    for (name, value) in [
        ("content-type", "application/mcp-server-card+json"),
        ("cache-control", "public, max-age=3600"),
    ] {
        assert_eq!(sent(&resp, name), Some(value), "{name}");
    }
    let preflight = server
        .client
        .request(Method::OPTIONS, server.api_url("/mcp/server-card"))
        .send()
        .await
        .expect("Request failed");
    for resp in [&resp, &preflight] {
        for (name, value) in [
            ("access-control-allow-origin", "*"),
            ("access-control-allow-methods", "GET"),
            (
                "access-control-allow-headers",
                "Content-Type, If-None-Match",
            ),
            ("access-control-expose-headers", "ETag"),
        ] {
            assert_eq!(sent(resp, name), Some(value), "{name}");
        }
    }
    let card: Value = resp.json().await.expect("Invalid server card");
    assert_eq!(
        card["remotes"],
        json!([{"type": "streamable-http", "url": bencher_api_tests::helpers::oauth_resource()}])
    );
    assert_eq!(card["websiteUrl"], format!("{}/docs/", origin(&console)));

    let server = TestServer::new().await;
    let resp = server
        .client
        .get(server.api_url("/mcp/server-card"))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
