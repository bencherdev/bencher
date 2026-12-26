#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! What the report, the console's report, and the console's plot say of a line that a changepoint
//! model watches.

use bencher_api_tests::{TestServer, TestUser};
use bencher_json::urlencoded::to_urlencoded_element_list;
use http::{Method, StatusCode};
use serde_json::{Value, json};

struct Fixture {
    user: TestUser,
    slug: String,
}

impl Fixture {
    async fn new(server: &TestServer, label: &str) -> Self {
        let user = server
            .signup("Test User", &format!("watch{label}@example.com"))
            .await;
        let org = server
            .create_org(&user, &format!("Watch Org {label}"))
            .await;
        let project = server
            .create_project(&user, &org, &format!("Watch Project {label}"))
            .await;
        Self {
            user,
            slug: project.slug.to_string(),
        }
    }

    async fn send(
        &self,
        server: &TestServer,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Value {
        let mut request = server.client.request(method, server.api_url(path)).header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&self.user.token),
        );
        if let Some(body) = body {
            request = request.json(body);
        }
        let resp = request.send().await.expect("Request failed");
        let status = resp.status();
        let text = resp.text().await.expect("Failed to read the response");
        assert!(
            matches!(status, StatusCode::OK | StatusCode::CREATED),
            "{path}: {status} {text}"
        );
        serde_json::from_str(&text).expect("Failed to parse the response")
    }

    /// Report on the branch `main` and the testbed `localhost`, as [`Fixture::report_on`] does.
    async fn report(&self, server: &TestServer, day: u8, thresholds: Option<Value>) -> Value {
        self.report_on(server, ["main", "localhost"], day, 1.0, thresholds)
            .await
    }

    /// Report 1 benchmark with 2 variants, each with the 4 measures at a value, on a branch and a
    /// testbed on a day.
    async fn report_on(
        &self,
        server: &TestServer,
        [branch, testbed]: [&str; 2],
        day: u8,
        value: f64,
        thresholds: Option<Value>,
    ) -> Value {
        let variant = |size: u8| {
            let measures = MEASURES
                .iter()
                .map(|measure| ((*measure).to_owned(), json!({ "value": value })))
                .collect::<serde_json::Map<_, _>>();
            json!({ "parameters": { "size": size }, "measures": measures })
        };
        let results = json!({ "bench": [variant(1), variant(2)] });
        let body = json!({
            "branch": branch,
            "testbed": testbed,
            "start_time": format!("2024-01-{day:02}T00:00:00Z"),
            "end_time": format!("2024-01-{day:02}T00:01:00Z"),
            "results": [results.to_string()],
            "bmf_version": 1,
            "thresholds": thresholds,
            "settings": { "adapter": "json" },
        });
        let path = format!("/v0/projects/{}/reports", self.slug);
        self.send(server, Method::POST, &path, Some(&body)).await
    }

    async fn get(&self, server: &TestServer, path: &str) -> Value {
        self.send(server, Method::GET, path, None).await
    }

    /// The UUIDs of the thresholds that hold a changepoint model, by measure.
    async fn watching(&self, server: &TestServer, measure: &str) -> Vec<Value> {
        let thresholds = self
            .get(
                server,
                &format!("/v0/projects/{}/thresholds?per_page=64", self.slug),
            )
            .await;
        thresholds
            .as_array()
            .expect("a list of thresholds")
            .iter()
            .filter(|threshold| {
                threshold["measure"]["slug"] == measure && !threshold["changepoint_model"].is_null()
            })
            .map(|threshold| threshold["uuid"].clone())
            .collect()
    }
}

const MEASURES: [&str; 4] = ["both", "changepoint-only", "neither", "percentage-only"];

/// A percentage model, a changepoint model, or both on their measures, for the variant of size 1
/// alone.
fn thresholds() -> Value {
    let entry = |measure: &str, model: Value| {
        json!({
            "measure": measure,
            "metric": "value",
            "parameters": [{ "size": 1 }],
            "model": model,
        })
    };
    let percentage = json!({ "test": "percentage", "upper_boundary": 0.25 });
    let changepoint = json!({
        "test": "changepoint",
        "max_sample_size": 50,
        "upper_boundary": 0.05,
        "significance": 0.001,
    });
    json!({ "models": [
        entry("percentage-only", percentage.clone()),
        entry("both", percentage),
        entry("both", changepoint.clone()),
        entry("changepoint-only", changepoint),
    ] })
}

/// The metric of a measure in the report's result for the variant of a size.
fn metric<'r>(report: &'r Value, size: u8, measure: &str) -> &'r Value {
    let result = report["results"][0]
        .as_array()
        .expect("an iteration")
        .iter()
        .find(|result| result["variant"]["parameters"]["size"] == size)
        .expect("the variant's result");
    let measure = result["measures"]
        .as_array()
        .expect("measures")
        .iter()
        .find(|report_measure| report_measure["measure"]["slug"] == measure)
        .expect("the measure");
    &measure["metrics"][0]
}

/// A line's measure, whether a threshold checked it, and the test and threshold of the changepoint
/// model that watches it.
type ConsoleLine = (String, bool, Option<(Value, Value)>);

/// Each measure's stored line at a size, as a console response says it.
fn console_lines(console: &Value, size: u8) -> Vec<ConsoleLine> {
    let mut lines = console["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .filter(|line| {
            line.get("measure").is_some()
                && at(console, line, "variant")["parameters"]["size"] == size
        })
        .map(|line| {
            let watcher = line.get("changepoint_model").map(|_| {
                let model = at(console, line, "changepoint_model");
                (model["test"].clone(), model["threshold"].clone())
            });
            (
                at(console, line, "measure")["slug"]
                    .as_str()
                    .expect("a slug")
                    .to_owned(),
                line.get("model").is_some(),
                watcher,
            )
        })
        .collect::<Vec<_>>();
    lines.sort_by(|(a, ..), (b, ..)| a.cmp(b));
    lines
}

/// What a line's index points at in its response's table.
fn at<'r>(console: &'r Value, line: &Value, field: &str) -> &'r Value {
    let table = match field {
        "changepoint_model" => "models".to_owned(),
        field => format!("{field}s"),
    };
    let index = line[field].as_u64().expect("an index");
    &console[&table][usize::try_from(index).expect("a small index")]
}

/// The plot of every measure's lines in a report, and of twice the watched measure's.
async fn plot(server: &TestServer, f: &Fixture, report: &Value) -> Value {
    let uuid = |value: &Value| value["uuid"].as_str().expect("a UUID").to_owned();
    let result = &report["results"][0][0];
    let measures = result["measures"]
        .as_array()
        .expect("measures")
        .iter()
        .map(|measure| uuid(&measure["measure"]))
        .collect::<Vec<_>>()
        .join(",");
    let formulas = json!({ "expression": "2 * changepoint_only", "units": "x" });
    // Encoded as an element of the list, then as a value of the query string.
    let formulas = to_urlencoded_element_list(&[to_urlencoded_element_list(&[formulas])]);
    f.get(
        server,
        &format!(
            "/v0/console/projects/{slug}/perf?branches={branch}&testbeds={testbed}&benchmarks={benchmark}&measures={measures}&formulas={formulas}&metrics=value&start_time=1704067200000&end_time=1706745600000",
            slug = f.slug,
            branch = uuid(&report["branch"]),
            testbed = uuid(&report["testbed"]),
            benchmark = uuid(&result["benchmark"]),
        ),
    )
    .await
}

// Kills a report that names no watcher, that names one for a variant its filter leaves out or for a
// threshold with a metric model alone, or that leaves it out where a threshold checks too, and a
// console line that names a model for a checked line or a calculated one, or the wrong one for an
// unchecked line.
#[tokio::test]
async fn each_response_says_which_lines_a_changepoint_model_watches() {
    let server = TestServer::new().await;
    let f = Fixture::new(&server, "slots").await;
    let created = f.report(&server, 1, Some(thresholds())).await;
    let uuid = created["uuid"].as_str().expect("a UUID");
    let read = f
        .get(&server, &format!("/v0/projects/{}/reports/{uuid}", f.slug))
        .await;
    let both = f.watching(&server, "both").await;
    let only = f.watching(&server, "changepoint-only").await;
    assert_eq!((both.len(), only.len()), (1, 1));

    for report in [&created, &read] {
        let watchers = |size, measure| metric(report, size, measure).get("changepoint_thresholds");
        assert_eq!(watchers(1, "both"), Some(&json!(both)));
        assert_eq!(watchers(1, "changepoint-only"), Some(&json!(only)));
        assert_eq!(watchers(1, "percentage-only"), None);
        assert_eq!(watchers(1, "neither"), None);
        for measure in MEASURES {
            assert_eq!(watchers(2, measure), None, "{measure}");
        }
    }

    let console = f
        .get(
            &server,
            &format!("/v0/console/projects/{}/reports/{uuid}", f.slug),
        )
        .await;
    let plot = plot(&server, &f, &created).await;
    let watcher = Some((json!("changepoint"), only[0].clone()));
    for response in [&console, &plot] {
        assert_eq!(
            console_lines(response, 1),
            [
                ("both".to_owned(), true, None),
                ("changepoint-only".to_owned(), false, watcher.clone()),
                ("neither".to_owned(), false, None),
                ("percentage-only".to_owned(), true, None),
            ],
            "{response}"
        );
        assert_eq!(
            console_lines(response, 2),
            MEASURES.map(|measure| (measure.to_owned(), false, None)),
            "{response}"
        );
    }
    let calculated = plot["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .filter(|line| line.get("measure").is_none())
        .map(|line| line.get("changepoint_model"))
        .collect::<Vec<_>>();
    assert_eq!(calculated, [None, None], "{plot}");
}

// Kills a watcher stored with the report: a report from before the changepoint model is watched once
// the model is set, and is not once it is removed.
#[tokio::test]
async fn an_older_report_says_what_watches_its_lines_now() {
    let server = TestServer::new().await;
    let f = Fixture::new(&server, "now").await;
    let before = f.report(&server, 1, None).await;
    let path = format!(
        "/v0/projects/{}/reports/{}",
        f.slug,
        before["uuid"].as_str().expect("a UUID")
    );
    let watchers = |report: &Value| {
        metric(report, 1, "changepoint-only")
            .get("changepoint_thresholds")
            .cloned()
    };
    assert_eq!(watchers(&before), None);

    f.report(&server, 2, Some(thresholds())).await;
    let only = f.watching(&server, "changepoint-only").await;
    assert_eq!(watchers(&f.get(&server, &path).await), Some(json!(only)));

    let reset = json!({ "models": [], "reset": true });
    f.report(&server, 3, Some(reset)).await;
    assert_eq!(watchers(&f.get(&server, &path).await), None);
}

// Kills a metric that lists every threshold that watches its line, however many there are, and one
// that lists other than the first in UUID order.
#[tokio::test]
async fn a_metric_lists_the_first_thresholds_that_watch_it() {
    let server = TestServer::new().await;
    let f = Fixture::new(&server, "first").await;
    let entries = (0..9)
        .map(|n| {
            json!({
                "measure": "changepoint-only",
                "metric": "value",
                "parameters": [{ "size": 1 }, { "n": n }],
                "model": {
                    "test": "changepoint",
                    "max_sample_size": 50,
                    "upper_boundary": 0.05,
                    "significance": 0.001,
                },
            })
        })
        .collect::<Vec<_>>();
    let created = f
        .report(&server, 1, Some(json!({ "models": entries })))
        .await;
    let mut watching = f.watching(&server, "changepoint-only").await;
    assert_eq!(watching.len(), 9);
    watching.sort_by_key(ToString::to_string);
    watching.truncate(8);
    assert_eq!(
        metric(&created, 1, "changepoint-only").get("changepoint_thresholds"),
        Some(&json!(watching))
    );
    let expanded = f
        .get(
            &server,
            &format!("/v0/projects/{}/reports?expand=true", f.slug),
        )
        .await;
    assert_eq!(expanded[0]["results"], created["results"]);
}

// Kills a page whose later reports lose the thresholds that watch their lines, one that gives them
// those of another branch or testbed, and one that expands a report to other than what it is alone.
#[tokio::test]
async fn an_expanded_page_holds_each_report_as_it_is_alone() {
    let server = TestServer::new().await;
    let f = Fixture::new(&server, "page").await;
    let lines = [
        ["main", "one"],
        ["main", "two"],
        ["feature", "one"],
        ["feature", "two"],
    ];
    for day in 1..=2 {
        for line in lines {
            f.report_on(&server, line, day, f64::from(day), Some(thresholds()))
                .await;
        }
    }
    let path = format!("/v0/projects/{}/reports", f.slug);
    let page = f.get(&server, &format!("{path}?expand=true")).await;
    let page = page.as_array().expect("a page");
    let mut watching = Vec::new();
    for report in page {
        let uuid = report["uuid"].as_str().expect("a UUID");
        let alone = f.get(&server, &format!("{path}/{uuid}")).await;
        for part in ["results", "alerts", "counts"] {
            assert_eq!(report[part], alone[part], "{uuid} {part}");
        }
        watching.push(metric(report, 1, "changepoint-only")["changepoint_thresholds"].clone());
    }
    let alerts = |report: &Value| !report["alerts"].as_array().expect("alerts").is_empty();
    assert_eq!(page.iter().filter(|report| alerts(report)).count(), 4);
    // One of its own for each branch and testbed.
    assert_eq!(watching.len(), 2 * lines.len());
    watching.sort_by_key(ToString::to_string);
    watching.dedup();
    assert_eq!(watching.len(), lines.len());
    assert!(watching.iter().all(|thresholds| thresholds[0].is_string()));
}
