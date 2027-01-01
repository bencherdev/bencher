#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Every endpoint that takes JSON reads it before all else, and none that takes a secret quotes a
//! request that it cannot read.

use std::collections::BTreeSet;

use bencher_api_tests::{LogCapture, TestServer, TestServerOptions};
use bencher_json::{JsonOpenApiSpec, ProjectUuid, system::config::JsonRateLimiting};
use bencher_schema::context::RateLimiting;
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use serde_json::{Value, json};

/// What a request holds in place of a secret.
const SECRET: &str = "not-for-the-log";

/// The endpoints that take no secret. The refusal of a body that one of them cannot read quotes
/// what is wrong with it, for its sender to find. Every other endpoint that takes JSON reads it as a
/// `SecretBody`.
const PLAIN: [&str; 42] = [
    "PATCH /v0/console/projects/{project}/alerts",
    "PATCH /v0/console/projects/{project}/changepoints",
    "PATCH /v0/organizations/{organization}/members/{user}",
    "PATCH /v0/organizations/{organization}/plan",
    "PATCH /v0/projects/{project}",
    "PATCH /v0/projects/{project}/alerts/{alert}",
    "PATCH /v0/projects/{project}/benchmarks/{benchmark}",
    "PATCH /v0/projects/{project}/benchmarks/{benchmark}/variants/{variant}",
    "PATCH /v0/projects/{project}/branches/{branch}",
    "PATCH /v0/projects/{project}/changepoints/{changepoint}",
    "PATCH /v0/projects/{project}/keys/{key}",
    "PATCH /v0/projects/{project}/measures/{measure}",
    "PATCH /v0/projects/{project}/plots/{plot}",
    "PATCH /v0/projects/{project}/setup",
    "PATCH /v0/projects/{project}/testbeds/{testbed}",
    "PATCH /v0/runners/{runner}",
    "PATCH /v0/specs/{spec}",
    "PATCH /v0/users/{user}",
    "PATCH /v0/users/{user}/keys/{key}",
    "POST /v0/checkout",
    "POST /v0/organizations",
    "POST /v0/organizations/{organization}/claim",
    "POST /v0/organizations/{organization}/members",
    "POST /v0/organizations/{organization}/projects",
    "POST /v0/organizations/{organization}/sso",
    "POST /v0/projects/{project}/benchmarks",
    "POST /v0/projects/{project}/benchmarks/{benchmark}/variants",
    "POST /v0/projects/{project}/branches",
    "POST /v0/projects/{project}/keys",
    "POST /v0/projects/{project}/measures",
    "POST /v0/projects/{project}/plots",
    "POST /v0/projects/{project}/reports",
    "POST /v0/projects/{project}/reports/{report}/uploads",
    "POST /v0/projects/{project}/testbeds",
    "POST /v0/projects/{project}/thresholds",
    "POST /v0/runners",
    "POST /v0/runners/{runner}/specs",
    "POST /v0/specs",
    "POST /v0/users/{user}/keys",
    "PUT /v0/projects/{project}/ci",
    "PUT /v0/projects/{project}/reports/{report}/uploads/{upload}",
    "PUT /v0/projects/{project}/thresholds/{threshold}",
];

/// The endpoints whose handler gets no JSON that Dropshot parsed. Most take no body. The forms, the
/// MCP server, the webhook, and the registry read their own.
const WITHOUT_JSON: [&str; 47] = [
    "DELETE /v0/auth/email",
    "DELETE /v0/auth/providers/{provider}",
    "DELETE /v0/auth/session",
    "DELETE /v0/organizations/{organization}",
    "DELETE /v0/organizations/{organization}/invites/{invite}",
    "DELETE /v0/organizations/{organization}/members/{user}",
    "DELETE /v0/organizations/{organization}/plan",
    "DELETE /v0/organizations/{organization}/sso/{sso}",
    "DELETE /v0/projects/{project}",
    "DELETE /v0/projects/{project}/benchmarks/{benchmark}",
    "DELETE /v0/projects/{project}/benchmarks/{benchmark}/variants/{variant}",
    "DELETE /v0/projects/{project}/branches/{branch}",
    "DELETE /v0/projects/{project}/ci",
    "DELETE /v0/projects/{project}/github",
    "DELETE /v0/projects/{project}/keys/{key}",
    "DELETE /v0/projects/{project}/measures/{measure}",
    "DELETE /v0/projects/{project}/plots/{plot}",
    "DELETE /v0/projects/{project}/reports/{report}",
    "DELETE /v0/projects/{project}/reports/{report}/uploads/{upload}",
    "DELETE /v0/projects/{project}/testbeds/{testbed}",
    "DELETE /v0/projects/{project}/thresholds/{threshold}",
    "DELETE /v0/runners/{runner}/specs/{spec}",
    "DELETE /v0/specs/{spec}",
    "DELETE /v0/users/{user}/keys/{key}",
    "DELETE /v0/users/{user}/oauth/grants/{grant}",
    "DELETE /v0/users/{user}/tokens/{token}",
    "DELETE /v2/{name}/{path}",
    "PATCH /v0/projects/{project}/reports/{report}/uploads/{upload}",
    "PATCH /v2/{name}/{path}",
    "POST /mcp",
    "POST /oauth/revoke",
    "POST /oauth/token",
    "POST /oauth/userinfo",
    "POST /v0/auth/fresh/email",
    "POST /v0/auth/fresh/email/resend",
    "POST /v0/auth/fresh/providers/{provider}/start",
    "POST /v0/auth/oci/token",
    "POST /v0/auth/unsubscribe",
    "POST /v0/github/webhook",
    "POST /v0/oauth/authorizations/{authorization}/code",
    "POST /v0/organizations/{organization}/invites/{invite}/resend",
    "POST /v0/organizations/{organization}/plan/portal",
    "POST /v0/projects/{project}/registry/credentials",
    "POST /v0/projects/{project}/setup/key",
    "POST /v0/runners/{runner}/key",
    "POST /v2/{name}/{path}",
    "PUT /v2/{name}/{path}",
];

/// The names of a field or a type that holds a secret, each a word of the name.
const SECRETS: [&str; 13] = [
    "callback",
    "code",
    "credential",
    "credentials",
    "env",
    "grant",
    "headers",
    "invite",
    "jwt",
    "license",
    "password",
    "secret",
    "token",
];

// Fails if an endpoint that is not in the list of those without a secret quotes, in its answer or
// in the log, a body of the wrong type or a field that it does not know, or if its answer no longer
// says what was expected and where. Also fails if a request to an endpoint that is in neither list
// is refused before its body is read.
#[tokio::test]
async fn no_endpoint_that_takes_a_secret_quotes_its_body() {
    let log = LogCapture::default();
    let server = TestServer::new_with_options(TestServerOptions {
        cloud_routes: true,
        log: Some(log.logger()),
        ..TestServerOptions::default()
    })
    .await;
    let admin = server.signup("Body Admin", "bodies@example.com").await;

    let mut quoting = BTreeSet::new();
    let mut without_json = BTreeSet::new();
    for (method, path) in endpoints(&log) {
        let endpoint = format!("{method} {path}");
        for body in [json!(SECRET), json!({ SECRET: SECRET })] {
            let before = log.lines().len();
            let session = server.fresh_session(&admin);
            let answer = send(&server, session, &method, &path, &body).await;
            let logged = log.lines().split_off(before);
            // Refused before its body is read, a request shows nothing of how that is read.
            for refusal in ["bad parameter in URL path", "unable to parse query string"] {
                assert!(
                    !answer.contains(refusal),
                    "`send` has to send what {endpoint} asks for: {answer}"
                );
            }
            let quotes = answer.contains(SECRET) || logged.iter().any(|line| line.contains(SECRET));
            if quotes {
                quoting.insert(endpoint.clone());
            }
            // No endpoint reads a string, so one that takes JSON refuses it.
            if body.is_string() && !answer.contains("unable to parse JSON body") {
                without_json.insert(endpoint.clone());
            } else if body.is_string() && !quotes {
                assert!(
                    answer.contains("invalid type: string, expected ")
                        && answer.contains(" at line 1 column 17"),
                    "{endpoint}: {answer}"
                );
            }
        }
    }
    assert_eq!(
        quoting,
        PLAIN.map(ToOwned::to_owned).into(),
        "an endpoint that takes a secret reads it from a `SecretBody`, and one that does not is \
         in the list"
    );
    assert_eq!(
        without_json,
        WITHOUT_JSON.map(ToOwned::to_owned).into(),
        "an endpoint that takes no JSON is in the list, and a request to any other gets as far as \
         its body"
    );
}

// Fails if an endpoint that takes JSON checks the session or a limit on the address before it has
// read the body, since a body that it cannot read then gets another answer.
#[tokio::test]
async fn every_endpoint_that_takes_json_reads_it_first() {
    let none = json!({ "minute": 0 });
    let limits: JsonRateLimiting = serde_json::from_value(json!({
        "public": { "requests": none, "attempts": none, "runs": none },
    }))
    .expect("Invalid rate limits");
    let log = LogCapture::default();
    let server = TestServer::new_with_options(TestServerOptions {
        cloud_routes: true,
        log: Some(log.logger()),
        rate_limiting: Some(RateLimiting::from(limits)),
        ..TestServerOptions::default()
    })
    .await;
    let elsewhere = TestServer::new().await;
    let stranger = elsewhere.signup("Stranger", "stranger@example.com").await;
    let mut headers = elsewhere.fresh_session(&stranger);
    headers.insert("X-Forwarded-For", HeaderValue::from_static("198.51.100.1"));

    let mut others = BTreeSet::new();
    for (method, path) in endpoints(&log) {
        let answer = send(&server, headers.clone(), &method, &path, &json!(SECRET)).await;
        if !answer.contains("unable to parse JSON body") {
            others.insert(format!("{method} {path}"));
        }
    }
    assert_eq!(others, WITHOUT_JSON.map(ToOwned::to_owned).into());
}

// Fails if the endpoints that take a secret in a form quote any of it, in the answer or in the log.
#[tokio::test]
async fn no_endpoint_quotes_a_form() {
    let log = LogCapture::default();
    let server = TestServer::new_with_log(log.logger()).await;
    for (path, fields) in [
        ("/v0/auth/oci/token", vec!["password"]),
        ("/v0/auth/oci/token", vec!["password", "password"]),
        (
            "/v0/auth/oci/token",
            vec!["grant_type", "username", "password"],
        ),
        (
            "/oauth/token",
            vec!["code", "code_verifier", "refresh_token"],
        ),
        ("/oauth/token", vec!["grant_type", "code"]),
        ("/oauth/token", vec!["refresh_token", "refresh_token"]),
        ("/oauth/revoke", vec!["token"]),
        ("/oauth/revoke", vec!["token", "token"]),
    ] {
        let form = fields
            .iter()
            .map(|field| format!("{field}={SECRET}"))
            .collect::<Vec<_>>()
            .join("&");
        let before = log.lines().len();
        let resp = server
            .client
            .post(server.api_url(path))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{path} {fields:?}");
        let answer = resp.text().await.expect("Failed to read response");
        assert!(!answer.contains(SECRET), "{path} {fields:?}: {answer}");
        let logged = log.lines().split_off(before);
        assert!(
            !logged.iter().any(|line| line.contains(SECRET)),
            "{path} {fields:?}: {logged:?}"
        );
    }
}

// Fails if an endpoint in the list of those without a secret takes one, by the names of the fields
// and the types of its body in the API's specification.
#[tokio::test]
async fn no_plain_endpoint_takes_a_secret() {
    let server = TestServer::new().await;
    let JsonOpenApiSpec(spec) = server
        .client
        .get(server.api_url("/v0/server/spec"))
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse response");
    let mut specified = 0;
    for endpoint in PLAIN {
        let (method, path) = endpoint.split_once(' ').expect("Invalid endpoint");
        // The console's own endpoints are not in the specification.
        let Some(body) = spec["paths"][path][method.to_lowercase()].get("requestBody") else {
            assert!(path.starts_with("/v0/console/"), "{endpoint}");
            continue;
        };
        specified += 1;
        let mut names = BTreeSet::new();
        body_names(&spec, body, &mut names);
        assert!(names.len() > 1, "{endpoint}: {names:?}");
        for name in &names {
            assert!(
                !name.split('_').any(|word| SECRETS.contains(&word)),
                "{endpoint}: {name}"
            );
        }
    }
    assert!(specified > 30, "{specified}");
}

/// The name of every field and type within a schema, in snake case.
fn body_names(spec: &Value, schema: &Value, names: &mut BTreeSet<String>) {
    match schema {
        Value::Object(object) => {
            for (key, value) in object {
                if key == "properties" {
                    names.extend(
                        value
                            .as_object()
                            .into_iter()
                            .flatten()
                            .map(|(name, _)| name.clone()),
                    );
                }
                if key == "$ref"
                    && let Some(name) = value.as_str().and_then(|value| value.rsplit('/').next())
                {
                    if names.insert(snake_case(name)) {
                        body_names(spec, &spec["components"]["schemas"][name], names);
                    }
                } else {
                    body_names(spec, value, names);
                }
            }
        },
        Value::Array(schemas) => {
            for schema in schemas {
                body_names(spec, schema, names);
            }
        },
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {},
    }
}

fn snake_case(name: &str) -> String {
    let mut snake = String::new();
    for letter in name.chars() {
        if letter.is_uppercase() && !snake.is_empty() {
            snake.push('_');
        }
        snake.extend(letter.to_lowercase());
    }
    snake
}

/// Every endpoint of the server that a request can send a body to.
fn endpoints(log: &LogCapture) -> Vec<(Method, String)> {
    let endpoints = log
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("registered endpoint"))
        .filter_map(|line| {
            let value = |key: &str| {
                line.split_whitespace()
                    .find_map(|pair| pair.strip_prefix(key))
                    .map(ToOwned::to_owned)
            };
            let method = value("method=")?.parse::<Method>().expect("Invalid method");
            Some((method, value("path=")?))
        })
        .filter(|(method, _)| {
            [Method::POST, Method::PUT, Method::PATCH, Method::DELETE].contains(method)
        })
        .collect::<Vec<_>>();
    assert!(!endpoints.is_empty(), "The server logged no endpoint");
    endpoints
}

/// Send a body, with the secret as the token of a query too, and return the answer.
async fn send(
    server: &TestServer,
    headers: HeaderMap,
    method: &Method,
    path: &str,
    body: &Value,
) -> String {
    let uuid = ProjectUuid::new().to_string();
    let path = path
        .split('/')
        .map(|segment| match segment {
            "{provider}" => "github",
            _ if segment.starts_with('{') => &uuid,
            _ => segment,
        })
        .collect::<Vec<_>>()
        .join("/");
    server
        .client
        .request(method.clone(), server.api_url(&path))
        .query(&[("offset", "0"), ("token", SECRET)])
        .headers(headers)
        .json(body)
        .send()
        .await
        .expect("Request failed")
        .text()
        .await
        .expect("Failed to read response")
}
