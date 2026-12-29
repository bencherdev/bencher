#![expect(
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for project key authentication.

use bencher_api_tests::{TestServer, TestUser, bearer, helpers::seed_token};
use bencher_json::{
    JsonAlerts, JsonBenchmark, JsonBenchmarks, JsonBranch, JsonBranches, JsonMeasure, JsonMeasures,
    JsonPlot, JsonPlots, JsonProject, JsonProjectKey, JsonProjectKeyCreated, JsonProjectKeys,
    JsonReport, JsonReports, JsonTestbed, JsonTestbeds, JsonThreshold, JsonThresholds, ProjectKey,
    system::config::JsonRateLimiting,
};
use bencher_schema::context::RateLimiting;
use http::{HeaderMap, Method, StatusCode};
use serde::de::DeserializeOwned;

/// A server and a user with a project and its key, named `ci-key`.
async fn setup() -> (TestServer, String, TestUser, ProjectKey) {
    let server = TestServer::new().await;
    let user = server.signup("Key User", "keyuser@example.com").await;
    let org = server.create_org(&user, "Key Org").await;
    let project = server.create_v0_project(&user, &org, "Key Project").await;
    let key = server.create_project_key(&user, &project, "ci-key").await;
    let project_slug: &str = project.slug.as_ref();
    let project_slug = project_slug.to_owned();
    (server, project_slug, user, key.key)
}

/// A request with a project key, and the answer it must get.
struct Row {
    method: Method,
    /// The path below `/v0/projects/`.
    path: String,
    body: Option<serde_json::Value>,
    status: StatusCode,
    /// Whether the answer's body is the expected one.
    check: Box<dyn Fn(&str) -> bool>,
}

impl Row {
    fn new(method: Method, path: String, status: StatusCode) -> Self {
        Self {
            method,
            path,
            body: None,
            status,
            check: Box::new(|_: &str| true),
        }
    }

    fn body(mut self, body: serde_json::Value) -> Self {
        self.body = Some(body);
        self
    }

    /// The answer's body holds `text`.
    fn holds(mut self, text: &str) -> Self {
        let text = text.to_owned();
        self.check = Box::new(move |body: &str| body.contains(&text));
        self
    }

    /// The answer's body is a `T` that `check` accepts.
    fn json<T: DeserializeOwned + 'static>(mut self, check: fn(&T) -> bool) -> Self {
        self.check = Box::new(move |body: &str| {
            serde_json::from_str::<T>(body).is_ok_and(|json| check(&json))
        });
        self
    }
}

/// Send each row in order with the project key, and name every row that gets another answer.
async fn failed_rows(server: &TestServer, key: &ProjectKey, rows: Vec<Row>) -> Vec<String> {
    let mut failures = Vec::new();
    for Row {
        method,
        path,
        body,
        status: expected,
        check,
    } in rows
    {
        let url = server.api_url(&format!("/v0/projects/{path}"));
        let (status, text) = send(server, &method, &url, key.as_ref(), body.as_ref()).await;
        if status != expected || !check(&text) {
            failures.push(format!(
                "{method} {path}: expected {expected}, got {status} {text}"
            ));
        }
    }
    failures
}

async fn send(
    server: &TestServer,
    method: &Method,
    url: &str,
    bearer: &str,
    body: Option<&serde_json::Value>,
) -> (StatusCode, String) {
    let mut request = server.client.request(method.clone(), url).header(
        bencher_json::AUTHORIZATION,
        bencher_json::bearer_header(bearer),
    );
    if let Some(body) = body {
        request = request.json(body);
    }
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("Failed to read the response");
    (status, text)
}

/// Create a resource of a project with a user's credential.
async fn create<T: DeserializeOwned>(
    server: &TestServer,
    path: &str,
    bearer: &str,
    body: &serde_json::Value,
) -> T {
    let url = server.api_url(&format!("/v0/projects/{path}"));
    let (status, text) = send(server, &Method::POST, &url, bearer, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{path}: {text}");
    serde_json::from_str(&text).expect("Failed to parse the new resource")
}

// A project key reads the project and its resources, creates and updates them, and neither renames
// nor deletes them. Every endpoint picks its own credentials, so each one has a row.
#[tokio::test]
async fn project_key_permissions() {
    let (server, project_slug, user, key) = setup().await;
    // The key's rows act on a plot and a threshold that the user made, and on an alert that the
    // key's own reports raised.
    let plot = new_plot(&server, &project_slug, &user.token).await;
    let created_plot: JsonPlot = create(
        &server,
        &format!("{project_slug}/plots"),
        &user.token,
        &plot,
    )
    .await;
    let threshold: JsonThreshold = create(
        &server,
        &format!("{project_slug}/thresholds"),
        &user.token,
        &serde_json::json!({
            "branch": "plot-branch",
            "testbed": "plot-testbed",
            "measure": "plot-measure",
            "test": "percentage",
            "upper_boundary": 0.25
        }),
    )
    .await;
    let report = spike(&server, &project_slug, key.as_ref()).await;
    let alerts = report.alerts.as_deref().expect("Report missing alerts");
    let alert = alerts
        .first()
        .expect("Expected at least one alert from the spike run");

    let mut rows = view_rows(&project_slug);
    rows.extend(create_rows(&project_slug, plot));
    rows.extend(update_rows(
        &project_slug,
        &format!("plots/{}", created_plot.uuid),
        &format!("thresholds/{}", threshold.uuid),
        &format!("alerts/{}", alert.uuid),
    ));
    let failures = failed_rows(&server, &key, rows).await;
    assert!(failures.is_empty(), "{failures:#?}");
}

fn view_rows(project_slug: &str) -> Vec<Row> {
    let get = |path: &str| {
        Row::new(
            Method::GET,
            format!("{project_slug}/{path}"),
            StatusCode::OK,
        )
    };
    vec![
        Row::new(Method::GET, project_slug.to_owned(), StatusCode::OK)
            .json::<JsonProject>(|project| is(&project.slug, "key-project")),
        get("branches").json::<JsonBranches>(|_| true),
        // One branch takes another extractor than the list.
        get("branches/plot-branch").json::<JsonBranch>(|branch| is(&branch.name, "plot-branch")),
        get("testbeds").json::<JsonTestbeds>(|_| true),
        get("benchmarks").json::<JsonBenchmarks>(|_| true),
        get("measures").json::<JsonMeasures>(|_| true),
        get("thresholds").json::<JsonThresholds>(|_| true),
        get("alerts").json::<JsonAlerts>(|_| true),
        get("reports").json::<JsonReports>(|_| true),
        get("plots").json::<JsonPlots>(|_| true),
        // The keys take a user session.
        Row::new(
            Method::GET,
            format!("{project_slug}/keys"),
            StatusCode::UNAUTHORIZED,
        ),
    ]
}

fn create_rows(project_slug: &str, plot: serde_json::Value) -> Vec<Row> {
    let post = |path: &str, body: serde_json::Value| {
        Row::new(
            Method::POST,
            format!("{project_slug}/{path}"),
            StatusCode::CREATED,
        )
        .body(body)
    };
    vec![
        post("branches", serde_json::json!({"name": "key-branch"}))
            .json::<JsonBranch>(|branch| is(&branch.name, "key-branch")),
        post("testbeds", serde_json::json!({"name": "key-testbed"}))
            .json::<JsonTestbed>(|testbed| is(&testbed.name, "key-testbed")),
        post("benchmarks", serde_json::json!({"name": "key-benchmark"}))
            .json::<JsonBenchmark>(|benchmark| is(&benchmark.name, "key-benchmark")),
        post(
            "measures",
            serde_json::json!({"name": "key-measure", "units": "ns/iter"}),
        )
        .json::<JsonMeasure>(|measure| is(&measure.name, "key-measure")),
        // The report makes the branch and testbed that the threshold names.
        post(
            "reports",
            serde_json::json!({
                "branch": "main",
                "testbed": "localhost",
                "start_time": "2024-01-01T00:00:00Z",
                "end_time": "2024-01-01T00:01:00Z",
                "results": ["{\"bench_name\": {\"latency\": {\"value\": 100.0}}}"]
            }),
        )
        .json::<JsonReport>(|_| true),
        post(
            "thresholds",
            serde_json::json!({
                "branch": "main",
                "testbed": "localhost",
                "measure": "plot-measure",
                "test": "percentage",
                "upper_boundary": 0.25
            }),
        )
        .json::<JsonThreshold>(|_| true),
        post("plots", plot).json::<JsonPlot>(|plot| {
            plot.title
                .as_ref()
                .is_some_and(|title| is(title, "Key Plot"))
        }),
    ]
}

fn update_rows(project_slug: &str, plot: &str, threshold: &str, alert: &str) -> Vec<Row> {
    let row = |method: Method, path: &str, status: StatusCode| {
        Row::new(method, format!("{project_slug}/{path}"), status)
    };
    let mut rows: Vec<Row> = [
        "branches/plot-branch",
        "testbeds/plot-testbed",
        "benchmarks/plot-benchmark",
        "measures/plot-measure",
    ]
    .into_iter()
    .map(|path| {
        row(Method::PATCH, path, StatusCode::FORBIDDEN)
            .body(serde_json::json!({"name": "new-name"}))
    })
    .collect();
    rows.extend([
        row(Method::PUT, threshold, StatusCode::OK)
            .body(serde_json::json!({"test": "percentage", "upper_boundary": 0.50})),
        row(Method::PATCH, alert, StatusCode::OK).body(serde_json::json!({"status": "dismissed"})),
        // A scale is no name, so the key changes it, as it can the units.
        row(Method::PATCH, "measures/plot-measure", StatusCode::OK)
            .body(serde_json::json!({"scale": null})),
        row(Method::PATCH, "measures/plot-measure", StatusCode::OK)
            .body(serde_json::json!({"scale": []})),
        // The plot is not deleted.
        row(Method::DELETE, plot, StatusCode::UNAUTHORIZED),
        row(Method::GET, plot, StatusCode::OK),
        row(Method::PATCH, plot, StatusCode::OK)
            .body(serde_json::json!({"title": "Retitled", "upper_boundary": false}))
            .json::<JsonPlot>(|plot| {
                !plot.upper_boundary
                    && plot
                        .title
                        .as_ref()
                        .is_some_and(|title| is(title, "Retitled"))
            }),
        // The archive is last, since the rows before it name the branch.
        row(Method::PATCH, "branches/plot-branch", StatusCode::OK)
            .body(serde_json::json!({"archived": true})),
    ]);
    rows
}

fn is<T: AsRef<str>>(value: &T, expected: &str) -> bool {
    value.as_ref() == expected
}

/// Submit two baseline reports and one with a spike that raises an alert, on a branch and testbed
/// of their own.
async fn spike(server: &TestServer, project_slug: &str, bearer: &str) -> JsonReport {
    let path = format!("{project_slug}/reports");
    let report = |minute: u8, value: f64, thresholds: Option<serde_json::Value>| {
        serde_json::json!({
            "branch": "spike-branch",
            "testbed": "spike-testbed",
            "start_time": format!("2024-01-01T00:0{minute}:00Z"),
            "end_time": format!("2024-01-01T00:0{minute}:30Z"),
            "results": [serde_json::json!({"bench": {"latency": {"value": value}}}).to_string()],
            "thresholds": thresholds
        })
    };
    let thresholds = serde_json::json!({
        "models": {
            "latency": {
                "test": "percentage",
                "min_sample_size": 2,
                "upper_boundary": 0.01
            }
        }
    });
    for body in [report(0, 100.0, Some(thresholds)), report(2, 100.0, None)] {
        let _report: JsonReport = create(server, &path, bearer, &body).await;
    }
    create(server, &path, bearer, &report(4, 999_999.0, None)).await
}

// A key of project A neither reads nor writes project B, and a plot in project A does not take a
// branch of project B.
#[tokio::test]
async fn project_key_stays_in_its_project() {
    let server = TestServer::new().await;
    let user = server.signup("Key User", "keycross@example.com").await;
    let org = server.create_org(&user, "Cross Org").await;
    let project_a = server.create_project(&user, &org, "Cross A").await;
    let project_b = server.create_project(&user, &org, "Cross B").await;
    let slug_a: &str = project_a.slug.as_ref();
    let slug_b: &str = project_b.slug.as_ref();
    let key_a = server
        .create_project_key(&user, &project_a, "cross-key")
        .await
        .key;
    let plot_a = new_plot(&server, slug_a, &user.token).await;
    let plot_b = new_plot(&server, slug_b, &user.token).await;
    let created_b: JsonPlot =
        create(&server, &format!("{slug_b}/plots"), &user.token, &plot_b).await;
    let branch_b = plot_b["branches"][0].as_str().expect("Branch UUID");
    let mut foreign_plot = plot_a.clone();
    foreign_plot["branches"] = serde_json::json!([branch_b]);

    let retitle = serde_json::json!({"title": "Cross"});
    let mut failures = failed_rows(
        &server,
        &key_a,
        vec![
            Row::new(
                Method::GET,
                format!("{slug_b}/branches"),
                StatusCode::FORBIDDEN,
            )
            .holds("access denied"),
            Row::new(
                Method::POST,
                format!("{slug_b}/branches"),
                StatusCode::FORBIDDEN,
            )
            .body(serde_json::json!({"name": "cross-branch"}))
            .holds("access denied"),
            Row::new(
                Method::POST,
                format!("{slug_b}/plots"),
                StatusCode::FORBIDDEN,
            )
            .body(plot_b.clone())
            .holds("access denied"),
            Row::new(
                Method::PATCH,
                format!("{slug_b}/plots/{}", created_b.uuid),
                StatusCode::FORBIDDEN,
            )
            .body(retitle.clone())
            .holds("access denied"),
            // Nor does the key reach project B's plot through its own project.
            Row::new(
                Method::PATCH,
                format!("{slug_a}/plots/{}", created_b.uuid),
                StatusCode::NOT_FOUND,
            )
            .body(retitle),
            Row::new(
                Method::POST,
                format!("{slug_a}/plots"),
                StatusCode::NOT_FOUND,
            )
            .body(foreign_plot)
            .holds(branch_b),
            // No plot is created.
            Row::new(Method::GET, format!("{slug_a}/plots"), StatusCode::OK)
                .json::<JsonPlots>(|plots| plots.0.is_empty()),
        ],
    )
    .await;

    let created_a: serde_json::Value =
        create(&server, &format!("{slug_a}/plots"), key_a.as_ref(), &plot_a).await;
    let path_a = format!(
        "{slug_a}/plots/{}",
        created_a["uuid"].as_str().expect("Plot UUID")
    );
    failures.extend(
        failed_rows(
            &server,
            &key_a,
            vec![
                Row::new(Method::PATCH, path_a.clone(), StatusCode::NOT_FOUND)
                    .body(serde_json::json!({"title": "Foreign", "branches": [branch_b]}))
                    .holds(branch_b),
            ],
        )
        .await,
    );
    let plot_url = server.api_url(&format!("/v0/projects/{path_a}"));
    let (status, text) = send(&server, &Method::GET, &plot_url, key_a.as_ref(), None).await;
    let unchanged =
        serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|plot| plot == created_a);
    if status != StatusCode::OK || !unchanged {
        failures.push(format!("the plot changed: {status} {text}"));
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A new plot body for a project, with a branch, testbed, benchmark, and measure created by `bearer`.
async fn new_plot(server: &TestServer, project_slug: &str, bearer: &str) -> serde_json::Value {
    let branch: JsonBranch = create(
        server,
        &format!("{project_slug}/branches"),
        bearer,
        &serde_json::json!({"name": "plot-branch"}),
    )
    .await;
    let testbed: JsonTestbed = create(
        server,
        &format!("{project_slug}/testbeds"),
        bearer,
        &serde_json::json!({"name": "plot-testbed"}),
    )
    .await;
    let benchmark: JsonBenchmark = create(
        server,
        &format!("{project_slug}/benchmarks"),
        bearer,
        &serde_json::json!({"name": "plot-benchmark"}),
    )
    .await;
    let measure: JsonMeasure = create(
        server,
        &format!("{project_slug}/measures"),
        bearer,
        &serde_json::json!({"name": "plot-measure", "units": "ns"}),
    )
    .await;

    serde_json::json!({
        "title": "Key Plot",
        "lower_value": false,
        "upper_value": false,
        "lower_boundary": false,
        "upper_boundary": true,
        "x_axis": "date_time",
        "window": 2_592_000,
        "branches": [branch.uuid],
        "testbeds": [testbed.uuid],
        "benchmarks": [benchmark.uuid],
        "measures": [measure.uuid],
    })
}

// Negative: revoked project key is rejected
#[tokio::test]
async fn project_key_revoked() {
    let server = TestServer::new().await;
    let user = server.signup("Key User", "keyrevoked@example.com").await;
    let org = server.create_org(&user, "Revoke Key Org").await;
    let project = server.create_project(&user, &org, "Revoke Project").await;

    let project_slug: &str = project.slug.as_ref();

    // Create a project key
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/keys", project_slug)))
        .headers(server.fresh_session(&user))
        .json(&serde_json::json!({"name": "revoke-key"}))
        .send()
        .await
        .expect("Failed to create key");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let key_created: JsonProjectKeyCreated = resp.json().await.expect("Failed to parse key");

    // Verify key works
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(key_created.key.as_ref()),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);

    // Revoke the key
    let resp = server
        .client
        .delete(server.api_url(&format!(
            "/v0/projects/{}/keys/{}",
            project_slug, key_created.uuid
        )))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Failed to revoke key");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Revoked key should be rejected
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(key_created.key.as_ref()),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// Fails if a project key endpoint accepts a user API key or a deprecated user API token, or refuses
// a user session.
#[tokio::test]
async fn project_key_endpoints_require_session() {
    let (server, project_slug, user, key) = setup().await;
    let session = server.fresh_session(&user);
    let list_url = server.api_url(&format!("/v0/projects/{}/keys", project_slug));
    let created = list_keys(&server, &list_url, &session).await;
    assert_eq!(names(&created), ["ci-key"]);
    let key_url = format!("{list_url}/{}", created[0].uuid);
    let user_key = server.create_user_key(&user, "user-key").await;
    let api_token = seed_token(&server, &user, "legacy-token");

    let mut failures = Vec::new();
    // The revoke is last, so that the rows before it have a key to refuse.
    for (method, url, body) in [
        (
            Method::POST,
            &list_url,
            Some(serde_json::json!({"name": "minted"})),
        ),
        (Method::GET, &list_url, None),
        (Method::GET, &key_url, None),
        (
            Method::PATCH,
            &key_url,
            Some(serde_json::json!({"name": "tampered"})),
        ),
        (Method::DELETE, &key_url, None),
    ] {
        for (credential, bearer) in [
            ("user key", user_key.as_ref()),
            ("user token", api_token.token.as_ref()),
        ] {
            let (status, text) = send(&server, &method, url, bearer, body.as_ref()).await;
            if status != StatusCode::FORBIDDEN {
                failures.push(format!(
                    "{method} {url} with a {credential}: {status} {text}"
                ));
            }
        }
    }

    // No key is created, renamed, or revoked.
    let after = list_keys(&server, &list_url, &session).await;
    if names(&after) != ["ci-key"] {
        failures.push(format!("the keys are now {:?}", names(&after)));
    }
    let project_url = server.api_url(&format!("/v0/projects/{}", project_slug));
    let (status, text) = send(&server, &Method::GET, &project_url, key.as_ref(), None).await;
    if status != StatusCode::OK {
        failures.push(format!("the key no longer authenticates: {status} {text}"));
    }
    assert!(failures.is_empty(), "{failures:#?}");

    // The session creates, views, and renames a key.
    let resp = server
        .client
        .post(&list_url)
        .headers(session.clone())
        .json(&serde_json::json!({"name": "session-key"}))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let resp = server
        .client
        .get(&key_url)
        .headers(session.clone())
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let viewed: JsonProjectKey = resp.json().await.expect("Failed to parse key");
    let name: &str = viewed.name.as_ref();
    assert_eq!(name, "ci-key");
    let resp = server
        .client
        .patch(&key_url)
        .headers(session.clone())
        .json(&serde_json::json!({"name": "renamed"}))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let renamed: JsonProjectKey = resp.json().await.expect("Failed to parse key");
    let name: &str = renamed.name.as_ref();
    assert_eq!(name, "renamed");
    let keys = list_keys(&server, &list_url, &session).await;
    assert_eq!(names(&keys), ["renamed", "session-key"]);
}

/// The project's live keys, by name, as a session lists them.
async fn list_keys(
    server: &TestServer,
    keys_url: &str,
    session: &HeaderMap,
) -> Vec<JsonProjectKey> {
    let resp = server
        .client
        .get(keys_url)
        .headers(session.clone())
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let keys: JsonProjectKeys = resp.json().await.expect("Failed to parse keys");
    keys.0
}

fn names(keys: &[JsonProjectKey]) -> Vec<&str> {
    keys.iter().map(|key| key.name.as_ref()).collect()
}

// GET /v0/projects/{project}/keys?sort=created - oldest first, a page at a time
#[tokio::test]
async fn project_keys_sort_created() {
    let server = TestServer::new().await;
    let user = server.signup("Sort User", "keysort@example.com").await;
    let org = server.create_org(&user, "Sort Org").await;
    let project = server.create_project(&user, &org, "Sort Project").await;
    let project_slug: &str = project.slug.as_ref();
    for name in ["charlie", "alpha", "bravo"] {
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/projects/{}/keys", project_slug)))
            .headers(server.fresh_session(&user))
            .json(&serde_json::json!({ "name": name }))
            .send()
            .await
            .expect("Failed to create project key");
        assert_eq!(resp.status(), StatusCode::CREATED);
    }

    let names = |query: &'static str| {
        let server = &server;
        let session = server.fresh_session(&user);
        async move {
            let resp = server
                .client
                .get(server.api_url(&format!("/v0/projects/{}/keys?{}", project_slug, query)))
                .headers(session)
                .send()
                .await
                .expect("Request failed");
            assert_eq!(resp.status(), StatusCode::OK);
            let keys: JsonProjectKeys = resp.json().await.expect("Failed to parse keys");
            keys.0
                .into_iter()
                .map(|key| key.name.to_string())
                .collect::<Vec<_>>()
        }
    };

    assert_eq!(names("per_page=2").await, ["alpha", "bravo"]);
    assert_eq!(names("sort=created&per_page=2").await, ["charlie", "alpha"]);
    assert_eq!(names("sort=created&per_page=2&page=2").await, ["bravo"]);
    assert_eq!(
        names("sort=created&direction=desc").await,
        ["bravo", "alpha", "charlie"]
    );
}

/// How many requests a minute the keys of a project may send together.
const PROJECT_LIMIT: usize = 4;
/// How many requests a minute a user may send.
const USER_LIMIT: usize = 16;
/// The answer to a key over the limit of its project.
const PROJECT_LIMITED: &str =
    "Too many requests with the API keys and CI tokens of this project per minute.";

/// A server with a low limit for each project and each user, a public project with its key, the
/// Leader of its organization, and a user with no role there.
async fn limited() -> (TestServer, String, TestUser, ProjectKey, TestUser) {
    let limits: JsonRateLimiting = serde_json::from_value(serde_json::json!({
        "project": { "requests": { "minute": PROJECT_LIMIT } },
        "user": { "requests": { "minute": USER_LIMIT } },
    }))
    .expect("Invalid rate limits");
    let server = TestServer::new_with_rate_limiting(RateLimiting::from(limits)).await;
    // The first user is the server admin, who may do anything.
    server.signup("Admin", "limitadmin@example.com").await;
    let leader = server.signup("Leader", "limitleader@example.com").await;
    let org = server.create_org(&leader, "Limit Org").await;
    let project = server.create_project(&leader, &org, "Limit Project").await;
    let key = server.create_project_key(&leader, &project, "ci-key").await;
    let stranger = server.signup("Stranger", "limitstranger@example.com").await;
    let project_url = server.api_url(&format!("/v0/projects/{}", project.uuid));
    (server, project_url, leader, key.key, stranger)
}

async fn answer(
    server: &TestServer,
    method: Method,
    url: &str,
    headers: HeaderMap,
) -> (StatusCode, String) {
    let resp = server
        .client
        .request(method, url)
        .headers(headers)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    (status, resp.text().await.expect("Failed to read the body"))
}

// Whoever reads a project counts toward their own limit, and its keys have the limit of the project
// to themselves. Kills a reader who counts toward the project, and a user whom no limit holds.
#[tokio::test]
async fn readers_leave_the_request_limit_of_a_project_to_its_keys() {
    let (server, project_url, leader, key, stranger) = limited().await;
    for read in 0..USER_LIMIT {
        for (reader, headers) in [
            ("nobody", HeaderMap::new()),
            ("a stranger", bearer(&stranger.token)),
        ] {
            let (status, body) = answer(&server, Method::GET, &project_url, headers).await;
            assert_eq!(status, StatusCode::OK, "read {read} by {reader}: {body}");
        }
    }
    let (status, body) = answer(&server, Method::GET, &project_url, bearer(&stranger.token)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        body.contains("Too many requests for user per minute."),
        "{body}"
    );

    for token in [leader.token.as_str(), key.as_ref()] {
        let (status, body) = answer(&server, Method::GET, &project_url, bearer(token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

// The keys of a project share its limit, which holds nobody else. Kills a limit for each key, a
// Leader who is refused over the limit of the keys, and an answer about it to another project's key.
#[tokio::test]
async fn a_leader_still_manages_a_project_whose_key_used_up_its_request_limit() {
    let (server, project_url, leader, key, stranger) = limited().await;
    let keys_url = format!("{project_url}/keys");
    let session = server.fresh_session(&leader);
    let resp = server
        .client
        .post(&keys_url)
        .headers(session.clone())
        .json(&serde_json::json!({ "name": "second-key" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let second: JsonProjectKeyCreated = resp.json().await.expect("Failed to parse key");
    let org = server.create_org(&stranger, "Other Org").await;
    let other = server
        .create_project(&stranger, &org, "Other Project")
        .await;
    let other_key = server.create_project_key(&stranger, &other, "other").await;

    for _ in 0..PROJECT_LIMIT {
        let (status, body) = answer(&server, Method::GET, &project_url, bearer(key.as_ref())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    for key in [&key, &second.key] {
        let (status, body) = answer(&server, Method::GET, &project_url, bearer(key.as_ref())).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
        assert!(body.contains(PROJECT_LIMITED), "{body}");
    }
    let refused = bearer(other_key.key.as_ref());
    let (status, body) = answer(&server, Method::GET, &project_url, refused).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let listed = list_keys(&server, &keys_url, &session).await;
    assert_eq!(names(&listed), ["ci-key", "second-key"]);
    let used_up = format!("{keys_url}/{}", listed[0].uuid);
    for (method, url, expected) in [
        (Method::GET, &project_url, StatusCode::OK),
        (Method::DELETE, &used_up, StatusCode::NO_CONTENT),
        (Method::DELETE, &project_url, StatusCode::NO_CONTENT),
    ] {
        let what = format!("{method} {url}");
        let (status, body) = answer(&server, method, url, session.clone()).await;
        assert_eq!(status, expected, "{what}: {body}");
    }
}
