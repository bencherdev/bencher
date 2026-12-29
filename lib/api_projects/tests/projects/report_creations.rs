#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! What a report creates is held to the project's daily limits, counted once for each kind and
//! not for each item.
//!
//! The statement count is process wide, so it needs nextest's process per test.

use std::sync::Mutex;

use bencher_api_tests::{TestServer, helpers::get_project_id};
use bencher_schema::schema;
use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    connection::{Instrumentation, InstrumentationEvent, set_default_instrumentation},
};
use http::StatusCode;
use serde_json::{Value, json};

/// How many items of one kind a report creates before it counts the project's again.
const CREATIONS_PER_COUNT: usize = 1 << 8;

/// The kinds that a report creates for its results, by table.
const KINDS: [&str; 3] = ["benchmark", "variant", "measure"];

static COUNTS: Mutex<Vec<&str>> = Mutex::new(Vec::new());

// Fails if a report counts the project's benchmarks, variants, or measures for each one it
// creates, or once for its thresholds and once more for its results.
#[tokio::test]
async fn a_report_counts_each_kind_once() {
    let project = Project::new("countonce", u32::MAX).await;
    let results = json!({
        "first": [variant(1, &["latency", "one"]), variant(2, &["two"])],
        "second": [variant(1, &["latency", "three"]), variant(2, &["one"])],
    });
    let model = json!({ "test": "static", "upper_boundary": 10.0 });
    let models = ["four", "five"]
        .map(|measure| json!({ "measure": measure, "metric": "value", "model": model }));
    let report = project.report(&results, &json!({ "models": models })).await;
    assert_eq!(report["warnings"], Value::Null);
    assert_eq!(Project::counts(), [1, 1, 1]);
    assert_eq!(project.created(), [2, 2 + 4, 6]);
}

// Fails if a report never counts again, so that reports side by side pass the limit by all that
// each of them creates, or if it counts again before it created as many as one count allows.
#[tokio::test]
async fn a_report_counts_again_after_many_creations() {
    let project = Project::new("countagain", u32::MAX).await;
    let variants = |from: usize, count: usize| {
        let variants = (from..from + count)
            .map(|n| variant(n, &["latency"]))
            .collect::<Vec<_>>();
        json!({ "bench": variants })
    };
    project
        .report(&variants(0, CREATIONS_PER_COUNT), &Value::Null)
        .await;
    assert_eq!(Project::counts(), [1, 1, 1]);
    project
        .report(
            &variants(CREATIONS_PER_COUNT, CREATIONS_PER_COUNT + 1),
            &Value::Null,
        )
        .await;
    assert_eq!(Project::counts(), [0, 2, 0]);
}

// Fails if a report past a limit counts for each item that it skips, if it creates more or fewer
// than what is left, or if it loses an item that the project already holds.
#[tokio::test]
async fn a_report_past_a_limit_counts_no_more() {
    let project = Project::new("pastlimit", 8).await;
    let held = json!({ "z-held": [variant(1000, &["z-held"])] });
    let first = project.report(&held, &Value::Null).await;
    assert_eq!(first["warnings"], Value::Null);
    let before = project.created();
    Project::counts();

    // Each sorts before what the project holds, so the limit is reached first.
    let measures = (0..20).map(|n| format!("m-{n:02}")).collect::<Vec<_>>();
    let mut names = measures.iter().map(String::as_str).collect::<Vec<_>>();
    names.push("z-held");
    let mut results = json!({ "z-held": [variant(1000, &names)] });
    for n in 0..20 {
        results[format!("b-{n:02}")] = json!([variant(0, &["z-held"])]);
    }
    let report = project.report(&results, &Value::Null).await;

    assert_eq!(Project::counts(), [1, 1, 1]);
    // 7 new benchmarks fit, each with the empty variant it is born with, and the 2 variants of the
    // held benchmark leave room for 6, of which the births of the first 3 take their part.
    let after = project.created();
    assert_eq!(after[0], 8, "{before:?} {after:?}");
    assert_eq!(after[2], 8, "{before:?} {after:?}");
    let skipped = |resource: &str, count: usize| json!({ "resource": resource, "action": "skip", "count": count });
    assert_eq!(
        report["warnings"],
        json!([
            skipped("benchmark", 13),
            skipped("variant", 7 - 3),
            skipped("measure", 20 - (8 - before[2])),
        ])
    );
    let held = report["results"][0]
        .as_array()
        .expect("The report has no results")
        .iter()
        .find(|result| result["benchmark"]["name"] == "z-held")
        .expect("The held benchmark is lost");
    assert!(
        held["measures"]
            .as_array()
            .expect("The result has no measures")
            .iter()
            .any(|measure| measure["measure"]["name"] == "z-held"),
        "{held}"
    );
}

// Fails if the empty variant that a new benchmark is born with is not one of the variants that
// the limit counts.
#[tokio::test]
async fn a_new_benchmark_takes_one_of_the_variants() {
    let project = Project::new("births", 10).await;
    let variants = [1, 2, 3].map(|n| variant(n, &["latency"]));
    let results = json!({ "a": variants, "b": variants, "c": variants, "d": variants });
    let report = project.report(&results, &Value::Null).await;
    // 3 births and 7 more variants fill the limit, and the fourth benchmark still fits its own.
    assert_eq!(project.created()[..2], [4, 4 + 7]);
    assert_eq!(
        report["warnings"],
        json!([{ "resource": "variant", "action": "skip", "count": 5 }])
    );
}

struct Project {
    server: TestServer,
    token: String,
    slug: String,
    id: i32,
}

impl Project {
    async fn new(label: &str, limit: u32) -> Self {
        set_default_instrumentation(record_counts).expect("Failed to record the counts");
        let server = TestServer::new_with_creation_limits(limit, limit).await;
        let user = server
            .signup("Report User", &format!("{label}@example.com"))
            .await;
        let org = server.create_org(&user, label).await;
        let project = server.create_project(&user, &org, label).await;
        let slug = project.slug.to_string();
        let id = get_project_id(&server, &slug);
        Self::counts();
        Self {
            server,
            token: user.token.clone(),
            slug,
            id,
        }
    }

    /// Create a report of BMF version 1 results, with its thresholds.
    async fn report(&self, results: &Value, thresholds: &Value) -> Value {
        let resp = self
            .server
            .client
            .post(
                self.server
                    .api_url(&format!("/v0/projects/{}/reports", self.slug)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.token),
            )
            .json(&json!({
                "branch": "main",
                "testbed": "localhost",
                "start_time": "2026-01-01T00:00:00Z",
                "end_time": "2026-01-01T00:00:01Z",
                "bmf_version": 1,
                "thresholds": thresholds,
                "results": [results.to_string()],
            }))
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let body = resp.json().await.expect("Failed to parse response");
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    }

    /// How often each of [`KINDS`] was counted since this was last read.
    fn counts() -> [usize; 3] {
        let counts = std::mem::take(&mut *COUNTS.lock().expect("Failed to read the counts"));
        KINDS.map(|kind| counts.iter().filter(|counted| **counted == kind).count())
    }

    /// How many of each of [`KINDS`] the project holds.
    fn created(&self) -> [usize; 3] {
        let mut conn = self.server.db_conn();
        let benchmarks: i64 = schema::benchmark::table
            .filter(schema::benchmark::project_id.eq(self.id))
            .count()
            .get_result(&mut conn)
            .expect("Failed to count the benchmarks");
        let variants: i64 = schema::variant::table
            .inner_join(schema::benchmark::table)
            .filter(schema::benchmark::project_id.eq(self.id))
            .count()
            .get_result(&mut conn)
            .expect("Failed to count the variants");
        let measures: i64 = schema::measure::table
            .filter(schema::measure::project_id.eq(self.id))
            .count()
            .get_result(&mut conn)
            .expect("Failed to count the measures");
        [benchmarks, variants, measures]
            .map(|created| usize::try_from(created).expect("Invalid count"))
    }
}

fn variant(n: usize, measures: &[&str]) -> Value {
    let measures = measures
        .iter()
        .map(|measure| ((*measure).to_owned(), json!({ "value": 1.0 })))
        .collect::<serde_json::Map<_, _>>();
    json!({ "parameters": { "n": n }, "measures": measures })
}

/// Records each count of what a project created of one of [`KINDS`] in the rate limit window.
#[expect(clippy::unnecessary_wraps, reason = "the signature diesel asks for")]
fn record_counts() -> Option<Box<dyn Instrumentation>> {
    Some(Box::new(|event: InstrumentationEvent<'_>| {
        let InstrumentationEvent::StartQuery { query, .. } = event else {
            return;
        };
        let query = query.to_string();
        let counted = KINDS.into_iter().find(|kind| {
            query.starts_with("SELECT COUNT(*)")
                && query.contains(&format!("`{kind}`.`created` >="))
        });
        if let Some(counted) = counted {
            COUNTS
                .lock()
                .expect("Failed to record a count")
                .push(counted);
        }
    }))
}
