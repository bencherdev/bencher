#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! The `bmf_version` key of a report payload, end to end through ingest.
//!
//! The key is a contract: the Bencher Metric Format version it declares is what
//! the whole payload is. The `json` node parses with that version's leaf only, and
//! a payload whose parsed version differs from its declared version is refused
//! with a 400 that names both versions, where the expected one came from, and the
//! fixes. Fold is refused for every v1 payload, the empty payload included.
//!
//! The second section is the project's `bmf_version`: the version a payload that
//! declares none is read as. A new project starts at 1, a user who can edit a project
//! at 0 moves it to 1, only a server admin moves it back, and an explicit key wins over
//! it in either direction.

use bencher_api_tests::{TestServer, TestUser, helpers::grant_project_role};
use bencher_json::{BmfVersion, ProjectSlug};
use bencher_rbac::project::Role;
use http::StatusCode;

/// A BMF v0 payload: a benchmark maps straight to its measures.
fn v0_results() -> String {
    serde_json::json!({
        "bench_a": {
            "latency": {
                "value": 42.0,
                "lower_value": 40.0,
                "upper_value": 44.0,
            }
        }
    })
    .to_string()
}

/// A BMF v0 payload reporting one plain value, for the fold comparisons.
fn v0_value(value: f64) -> String {
    serde_json::json!({ "bench_a": { "latency": { "value": value } } }).to_string()
}

/// A BMF v1 payload: a benchmark maps to an array of variants.
fn v1_results() -> String {
    serde_json::json!({
        "bench_a": [{
            "parameters": { "size_mb": 16 },
            "measures": { "latency": { "value": 42.0 } },
        }]
    })
    .to_string()
}

/// The one payload both JSON leaves claim.
const EMPTY: &str = "{}";

/// A signed up user with an organization and a project to report into.
struct Fixture {
    project_slug: ProjectSlug,
    user: TestUser,
}

/// A fixture whose project is at version 0, as a project made before version 1 became the default.
async fn fixture(server: &TestServer, label: &str) -> Fixture {
    fixture_at(server, label, BmfVersion::V0).await
}

/// A fixture whose project is at the version every new project starts at, 1.
async fn v1_fixture(server: &TestServer, label: &str) -> Fixture {
    fixture_at(server, label, BmfVersion::V1).await
}

async fn fixture_at(server: &TestServer, label: &str, bmf_version: BmfVersion) -> Fixture {
    let user = server
        .signup("Test User", &format!("bmf{label}@example.com"))
        .await;
    let org = server.create_org(&user, &format!("Bmf Org {label}")).await;
    let name = format!("Bmf Project {label}");
    let project = if bmf_version == BmfVersion::V0 {
        server.create_v0_project(&user, &org, &name).await
    } else {
        server.create_project(&user, &org, &name).await
    };
    Fixture {
        project_slug: project.slug,
        user,
    }
}

/// One report request.
///
/// `bmf_version` tells the three cases apart that this file is about: `None` omits
/// the key from the body entirely, `Some(Value::Null)` sends it as `null`, and any
/// other `Some` sends that value. Omitted and `null` both deserialize to no
/// version, but only one of them is what a client that has never heard of the key
/// sends, so the absent case has to actually be absent.
#[derive(Default)]
struct Post<'a> {
    results: Vec<&'a str>,
    bmf_version: Option<serde_json::Value>,
    adapter: Option<&'a str>,
    fold: Option<&'a str>,
}

/// Post one report and return its status and body, whatever they are.
///
/// Every report a comparison uses carries the same `hash`, so they all resolve to
/// the same branch version and the responses differ only in minted identity.
async fn try_report(
    server: &TestServer,
    fixture: &Fixture,
    post: Post<'_>,
) -> (StatusCode, String) {
    let Post {
        results,
        bmf_version,
        adapter,
        fold,
    } = post;
    let settings = (adapter.is_some() || fold.is_some()).then(|| {
        serde_json::json!({
            "adapter": adapter,
            "fold": fold,
        })
    });
    let mut body = serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "hash": "bd8a3ef7c86f5cd1c96e2b5b8a0d3a1e6f4c9b27",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": results,
        "settings": settings,
    });
    if let Some(bmf_version) = bmf_version
        && let Some(object) = body.as_object_mut()
    {
        object.insert("bmf_version".to_owned(), bmf_version);
    }

    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/reports", fixture.project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&fixture.user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read the response");
    (status, body)
}

/// Post one report, require it to be created, and return the normalized response.
async fn report(server: &TestServer, fixture: &Fixture, post: Post<'_>) -> serde_json::Value {
    let (status, body) = try_report(server, fixture, post).await;
    assert_eq!(status, StatusCode::CREATED, "POST report: {body}");
    let report: serde_json::Value =
        serde_json::from_str(&body).expect("Failed to parse the report");
    normalize(&report, &mut Vec::new())
}

/// Everything a report response says, minus the identity the server mints for it.
///
/// Two reports of the same payload are two rows, so their uuids and creation times
/// differ no matter what. Every uuid is replaced by the position it was first seen
/// at, which keeps aliasing intact: a uuid that repeats within a response still
/// repeats after normalization, and a response that names one uuid where the other
/// names two still differs. Everything else, every measured value, every count,
/// every alert, and the echoed adapter, is compared as it came off the wire.
fn normalize(value: &serde_json::Value, ids: &mut Vec<String>) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) => {
            if is_uuid(s) {
                let index = ids.iter().position(|id| id == s).unwrap_or_else(|| {
                    ids.push(s.clone());
                    ids.len() - 1
                });
                serde_json::Value::String(format!("<uuid {index}>"))
            } else {
                value.clone()
            }
        },
        serde_json::Value::Array(array) => {
            serde_json::Value::Array(array.iter().map(|v| normalize(v, ids)).collect())
        },
        serde_json::Value::Object(object) => serde_json::Value::Object(
            object
                .iter()
                .map(|(key, value)| {
                    let value = if matches!(key.as_str(), "created" | "modified") {
                        serde_json::json!("<time>")
                    } else {
                        normalize(value, ids)
                    };
                    (key.clone(), value)
                })
                .collect(),
        ),
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            value.clone()
        },
    }
}

/// How many iterations a report response carries, which is what the metric row
/// count follows.
fn iterations(report: &serde_json::Value) -> usize {
    report
        .get("results")
        .and_then(serde_json::Value::as_array)
        .expect("Report results")
        .len()
}

/// How many reports the project holds, so a rejection can be shown to create none.
async fn report_count(server: &TestServer, fixture: &Fixture) -> usize {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}/reports", fixture.project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&fixture.user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "GET reports");
    let reports: serde_json::Value = resp.json().await.expect("Failed to parse the reports");
    reports.as_array().expect("Reports are an array").len()
}

/// Post one report, require a 400, and return the body so the caller can say what
/// the refusal has to name.
async fn refused(server: &TestServer, fixture: &Fixture, post: Post<'_>) -> String {
    let (status, body) = try_report(server, fixture, post).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "POST report: {body}");
    body
}

/// Where the version a refused report was read at came from.
#[derive(Clone, Copy)]
enum Source {
    Declared,
    Project,
}

/// A refusal under the contract names the parsed version, the expected one and
/// where it came from, and every fix, and carries no adapter hint since the adapter is
/// right and the version is wrong.
fn assert_refusal(body: &str, parsed: u8, expected: u8, source: Source) {
    let mut phrases = match source {
        Source::Declared => vec![
            format!("the report declared `bmf_version` {expected}"),
            format!("Send BMF version {expected} results"),
            format!("declare `bmf_version` {parsed}."),
        ],
        Source::Project => vec![
            format!(
                "declared no `bmf_version`, so it was read at its project's BMF version, {expected}"
            ),
            format!("Send BMF version {expected} results"),
            format!("declare `bmf_version` {parsed} through the API"),
        ],
    };
    phrases.extend([
        if parsed == 1 {
            "A user who can edit the project can also move it to BMF version 1".to_owned()
        } else {
            "A server admin can also move the project to BMF version 0".to_owned()
        },
        format!("`bencher project update --bmf-version {parsed}`"),
        format!(
            "With a current `bencher` CLI, pass `--adapter json_v{parsed}` (upgrade if it does not know the flag)."
        ),
    ]);
    for phrase in std::iter::once(format!("parsed as BMF version {parsed}")).chain(phrases) {
        assert!(
            body.contains(&phrase),
            "expected `{phrase}` in the refusal: {body}"
        );
    }
    assert!(
        !body.contains("right adapter"),
        "expected no adapter hint on a version refusal: {body}"
    );
    assert!(
        !body.contains(&format!("json_v{expected}")),
        "expected no adapter that declares the version the results did not parse at: {body}"
    );
    assert!(
        !body.contains(mover(expected)),
        "expected no one named for the move the other way: {body}"
    );
}

/// Who a refusal names to move a project to `to`: its editors move it up to version 1, and
/// only a server admin moves it back.
fn mover(to: u8) -> &'static str {
    if to == 1 {
        "user who can edit the project"
    } else {
        "server admin"
    }
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(index, c)| match index {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A payload with no `bmf_version` key at all is version 0.
///
/// An explicit `null` says the same thing, and both say what an explicit 0 says.
#[tokio::test]
async fn report_absent_bmf_version_is_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "absent").await;
    let results = v0_results();

    let absent = report(
        &server,
        &fixture,
        Post {
            results: vec![&results],
            bmf_version: None,
            ..Post::default()
        },
    )
    .await;
    let null = report(
        &server,
        &fixture,
        Post {
            results: vec![&results],
            bmf_version: Some(serde_json::Value::Null),
            ..Post::default()
        },
    )
    .await;
    let zero = report(
        &server,
        &fixture,
        Post {
            results: vec![&results],
            bmf_version: Some(serde_json::json!(0)),
            ..Post::default()
        },
    )
    .await;

    assert_eq!(absent, zero);
    assert_eq!(null, zero);
    server.close().await;
}

/// A v1 payload ingests at version 1 through the `json` node, without naming a leaf.
#[tokio::test]
async fn report_bmf_version_1_ingests_a_v1_payload() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "v1").await;
    let results = v1_results();

    let one = report(
        &server,
        &fixture,
        Post {
            results: vec![&results],
            bmf_version: Some(serde_json::json!(1)),
            ..Post::default()
        },
    )
    .await;

    // The variant's parameters are the proof the v1 shape was read: a v0
    // payload has no parameters to report.
    let parameters = one
        .pointer("/results/0/0/variant/parameters")
        .and_then(serde_json::Value::as_object)
        .expect("Report result variant");
    assert!(!parameters.is_empty(), "{one}");

    server.close().await;
}

/// A v1 payload declared as version 0, or with no key, is refused by name: there
/// is no undeclared path to v1.
///
/// Kills: a refusal that names the declaration for a version that came from the
/// project, or the project for a declared one.
#[tokio::test]
async fn report_bmf_version_0_refuses_a_v1_payload() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "v1atv0").await;
    let results = v1_results();

    for (bmf_version, source) in [
        (None, Source::Project),
        (Some(serde_json::json!(0)), Source::Declared),
    ] {
        let body = refused(
            &server,
            &fixture,
            Post {
                results: vec![&results],
                bmf_version,
                ..Post::default()
            },
        )
        .await;
        assert_refusal(&body, 1, 0, source);
    }

    server.close().await;
}

/// A v0 payload declared as version 1 is refused by name.
#[tokio::test]
async fn report_bmf_version_1_refuses_a_v0_payload() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "v0atv1").await;
    let results = v0_results();

    let body = refused(
        &server,
        &fixture,
        Post {
            results: vec![&results],
            bmf_version: Some(serde_json::json!(1)),
            ..Post::default()
        },
    )
    .await;
    assert_refusal(&body, 0, 1, Source::Declared);

    server.close().await;
}

/// An unknown version is rejected before anything is created, and the rejection
/// names the accepted versions.
///
/// Every rejected shape is here, because two different messages carry the list: an
/// integer outside the range is reported by the validation error and anything that
/// is not an unsigned integer at all is reported by the deserializer.
#[tokio::test]
async fn report_unknown_bmf_version_is_rejected() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "unknown").await;
    let results = v0_results();

    for version in [
        serde_json::json!(2),
        serde_json::json!(255),
        serde_json::json!(256),
        serde_json::json!(-1),
        serde_json::json!("1"),
        serde_json::json!(1.5),
        serde_json::json!(true),
    ] {
        let body = refused(
            &server,
            &fixture,
            Post {
                results: vec![&results],
                bmf_version: Some(version.clone()),
                ..Post::default()
            },
        )
        .await;
        assert!(
            body.contains("0 or 1"),
            "expected the rejection of {version} to name the accepted versions: {body}"
        );
        assert_eq!(
            report_count(&server, &fixture).await,
            0,
            "expected the rejection of {version} to create nothing"
        );
    }

    server.close().await;
}

/// An explicitly named leaf parses its one shape whatever was declared, so it is
/// held to the contract like any other adapter.
#[tokio::test]
async fn report_explicit_leaf_is_held_to_the_contract() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "leaf").await;
    let v1 = v1_results();
    let v0 = v0_results();

    let one = report(
        &server,
        &fixture,
        Post {
            results: vec![&v1],
            bmf_version: Some(serde_json::json!(1)),
            adapter: Some("json_v1"),
            ..Post::default()
        },
    )
    .await;
    assert_eq!(iterations(&one), 1, "json_v1 at version 1 ingests");

    let body = refused(
        &server,
        &fixture,
        Post {
            results: vec![&v1],
            bmf_version: Some(serde_json::json!(0)),
            adapter: Some("json_v1"),
            ..Post::default()
        },
    )
    .await;
    assert_refusal(&body, 1, 0, Source::Declared);

    let body = refused(
        &server,
        &fixture,
        Post {
            results: vec![&v0],
            bmf_version: Some(serde_json::json!(1)),
            adapter: Some("json_v0"),
            ..Post::default()
        },
    )
    .await;
    assert_refusal(&body, 0, 1, Source::Declared);

    server.close().await;
}

/// libtest's JSON output, which only a version 1 leaf reads.
const RUST_BENCH_JSON: &str =
    include_str!("../../../bencher_adapter/tool_output/rust/bench/json.txt");

/// An adapter with no version 0 tree refuses a version 0 report with a 400 that names the
/// adapter and the version, and the fix for where the version came from; once its project
/// is at version 1, the same report lands.
///
/// Kills: the generic adapter 400 for a version 1 only adapter, a refusal that names the
/// project for a declared version, a declared refusal without the editors' move, and a
/// refusal that names a server admin for the move up.
#[tokio::test]
async fn report_version_1_only_adapter_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "v1only").await;
    let post = |bmf_version| Post {
        results: vec![RUST_BENCH_JSON],
        bmf_version,
        adapter: Some("rust_bench_json"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post(None)).await;
    assert!(
        body.contains(
            "`rust_bench_json` reads results at BMF version 1 only, and this project is at BMF version 0. A user who can edit the project can move it to BMF version 1 with `bencher project update --bmf-version 1`."
        ),
        "{body}"
    );
    assert!(!body.contains("right adapter"), "{body}");

    let body = refused(&server, &fixture, post(Some(serde_json::json!(0)))).await;
    for phrase in [
        "`rust_bench_json` reads results at BMF version 1 only",
        "the report declared `bmf_version` 0",
        "Declare `bmf_version` 1",
        "A user who can edit the project can also move it to BMF version 1 with `bencher project update --bmf-version 1`.",
    ] {
        assert!(body.contains(phrase), "expected `{phrase}`: {body}");
    }
    assert!(!body.contains("this project is at"), "{body}");

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post(None)).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// fio's JSON, which only a version 1 leaf reads.
const FIO_JSON: &str =
    include_str!("../../../bencher_adapter/tool_output/storage/fio/randread.json");

/// fio refuses a version 0 project by name, and lands once the project is at version 1.
///
/// Kills: fio given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_fio_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "fiov1only").await;
    let post = || Post {
        results: vec![FIO_JSON],
        adapter: Some("storage_fio"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`storage_fio` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// iperf3's JSON, which only a version 1 leaf reads.
const IPERF3_JSON: &str =
    include_str!("../../../bencher_adapter/tool_output/network/iperf3/tcp.json");

/// iperf3 refuses a version 0 project by name, and lands once the project is at version 1.
///
/// Kills: iperf3 given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_iperf3_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "iperf3v1only").await;
    let post = || Post {
        results: vec![IPERF3_JSON],
        adapter: Some("network_iperf3"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`network_iperf3` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// nanobench's markdown table, which only a version 1 leaf reads.
const NANOBENCH_TABLE: &str =
    include_str!("../../../bencher_adapter/tool_output/cpp/nanobench/bitcoin_stdout.md");

/// nanobench refuses a version 0 project by name, and lands once the project is at version 1.
///
/// Kills: nanobench given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_nanobench_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "nanobenchv1only").await;
    let post = || Post {
        results: vec![NANOBENCH_TABLE],
        adapter: Some("cpp_nanobench"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`cpp_nanobench` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// pyperf's JSON file, which only a version 1 leaf reads.
const PYPERF_SUITE: &str =
    include_str!("../../../bencher_adapter/tool_output/python/pyperf/suite_fast.json");

/// pyperf refuses a version 0 project by name, and lands once the project is at version 1.
///
/// Kills: pyperf given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_pyperf_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "pyperfv1only").await;
    let post = || Post {
        results: vec![PYPERF_SUITE],
        adapter: Some("python_pyperf"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`python_pyperf` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// Reassure's `.perf` file, which only a version 1 leaf reads.
const REASSURE_CURRENT: &str =
    include_str!("../../../bencher_adapter/tool_output/js/reassure/current.perf");

/// Reassure refuses a version 0 project by name, and lands once the project is at version 1.
///
/// Kills: Reassure given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_reassure_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "reassurev1only").await;
    let post = || Post {
        results: vec![REASSURE_CURRENT],
        adapter: Some("js_reassure"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`js_reassure` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// Swift package-benchmark's Influx export, which only a version 1 leaf reads.
const SWIFT_INFLUX: &str =
    include_str!("../../../bencher_adapter/tool_output/swift/benchmark/influx_insert.csv");

/// Swift package-benchmark refuses a version 0 project by name, and lands once the project is at
/// version 1.
///
/// Kills: Swift package-benchmark given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_swift_benchmark_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "swiftv1only").await;
    let post = || Post {
        results: vec![SWIFT_INFLUX],
        adapter: Some("swift_benchmark"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`swift_benchmark` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// kotlinx-benchmark's report for a Native target, which only a version 1 leaf reads.
const KOTLINX: &str =
    include_str!("../../../bencher_adapter/tool_output/kotlin/kotlinx/params_linuxX64.json");
/// Swift package-benchmark's JMH export, which no leaf reads.
const SWIFT_JMH: &str =
    include_str!("../../../bencher_adapter/tool_output/swift/benchmark/jmh_insert.json");

/// kotlinx-benchmark refuses a version 0 project by name, and lands once the project is at
/// version 1.
///
/// Kills: kotlinx-benchmark given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_kotlinx_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "kotlinxv1only").await;
    let post = || Post {
        results: vec![KOTLINX],
        adapter: Some("kotlin_kotlinx"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`kotlin_kotlinx` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// `java_jmh` refuses a JMH-shaped report that no benchmark of it names its JMH version with a
/// 400 that names the adapter or format that reads it and no adapter hint, under `java_jmh` and
/// `magic` alike.
///
/// Kills: the generic 400, which dumps the results and asks whether the adapter is right.
#[tokio::test]
async fn report_java_jmh_names_the_reader_of_a_lookalike() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "jmhlookalike").await;
    set_bmf_version(&server, &fixture, BmfVersion::V1).await;

    for (results, adapter, expected) in [
        (
            KOTLINX,
            Some("java_jmh"),
            "`java_jmh` reads JMH 1.19 or later, and these results are a kotlinx-benchmark report: read it with `kotlin_kotlinx`",
        ),
        (
            SWIFT_JMH,
            Some("java_jmh"),
            "`java_jmh` reads JMH 1.19 or later, and these results are a Swift package-benchmark JMH export: run the benchmarks with `--format influx` and read that with `swift_benchmark`",
        ),
        (
            SWIFT_JMH,
            None,
            "these results are a Swift package-benchmark JMH export",
        ),
    ] {
        let body = refused(
            &server,
            &fixture,
            Post {
                results: vec![results],
                adapter,
                ..Post::default()
            },
        )
        .await;
        assert!(body.contains(expected), "{adapter:?}: {body}");
        assert!(!body.contains("right adapter"), "{adapter:?}: {body}");
    }

    server.close().await;
}

/// A `PHPBench` dump file, which only a version 1 leaf reads.
const PHPBENCH: &str = include_str!("../../../bencher_adapter/tool_output/php/phpbench/dump.xml");

/// `PHPBench` refuses a version 0 project by name, and lands once the project is at version 1.
///
/// Kills: `PHPBench` given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_phpbench_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "phpbenchv1only").await;
    let post = || Post {
        results: vec![PHPBENCH],
        adapter: Some("php_phpbench"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`php_phpbench` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// A `bench` run of one command, which only a version 1 leaf reads.
const HASKELL_CRITERION: &str =
    include_str!("../../../bencher_adapter/tool_output/haskell/criterion/bench_single.json");

/// Haskell criterion refuses a version 0 project by name, and lands once the project is at
/// version 1.
///
/// Kills: Haskell criterion given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_haskell_criterion_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "haskellv1only").await;
    let post = || Post {
        results: vec![HASKELL_CRITERION],
        adapter: Some("haskell_criterion"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`haskell_criterion` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// A Lighthouse Result, which only a version 1 leaf reads.
const LIGHTHOUSE: &str =
    include_str!("../../../bencher_adapter/tool_output/web/lighthouse/perf_only.json");
/// A Lighthouse Result of a page that failed to load, with its runtime error.
const LIGHTHOUSE_NOT_FOUND: &str =
    include_str!("../../../bencher_adapter/tool_output/web/lighthouse/not_found.json");

/// Lighthouse refuses a version 0 project by name, and lands once the project is at version 1.
///
/// Kills: Lighthouse given a version 0 parser, or left to the generic adapter 400.
#[tokio::test]
async fn report_lighthouse_refuses_version_0() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "lighthousev1only").await;
    let post = || Post {
        results: vec![LIGHTHOUSE],
        adapter: Some("web_lighthouse"),
        ..Post::default()
    };

    let body = refused(&server, &fixture, post()).await;
    assert!(
        body.contains(
            "`web_lighthouse` reads results at BMF version 1 only, and this project is at BMF version 0."
        ),
        "{body}"
    );

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let landed = report(&server, &fixture, post()).await;
    assert_eq!(iterations(&landed), 1, "{landed}");

    server.close().await;
}

/// A Lighthouse Result with a runtime error gets a 400 that names the page and Lighthouse's
/// error code with no adapter hint, under `web_lighthouse` and `magic` alike.
///
/// Kills: the generic 400, which dumps the result and asks whether the adapter is right.
#[tokio::test]
async fn report_lighthouse_runtime_error_names_its_code() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "lighthousefailed").await;
    set_bmf_version(&server, &fixture, BmfVersion::V1).await;

    for adapter in [Some("web_lighthouse"), None] {
        let body = refused(
            &server,
            &fixture,
            Post {
                results: vec![LIGHTHOUSE_NOT_FOUND],
                adapter,
                ..Post::default()
            },
        )
        .await;
        assert!(
            body.contains(
                "`web_lighthouse` read a run that failed: Lighthouse 13.6.0 could not measure http://localhost:8080/missing.html: ERRORED_DOCUMENT_REQUEST: "
            ),
            "{adapter:?}: {body}"
        );
        assert!(!body.contains("right adapter"), "{adapter:?}: {body}");
    }

    server.close().await;
}

/// An adapter with a version 0 tree that does not claim the output keeps the generic 400
/// at version 0, with its adapter hint.
///
/// Kills: the version 1 only refusal for an adapter that has a version 0 tree.
#[tokio::test]
async fn report_unclaimed_output_keeps_the_adapter_hint() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "unclaimed").await;

    let body = refused(
        &server,
        &fixture,
        Post {
            results: vec![RUST_BENCH_JSON],
            adapter: Some("rust_bench"),
            ..Post::default()
        },
    )
    .await;
    assert!(body.contains("right adapter"), "{body}");
    assert!(
        !body.contains("reads results at BMF version 1 only"),
        "{body}"
    );

    server.close().await;
}

/// At version 0 an empty iteration folds beside the v0 iterations as it always
/// has: one folded iteration, which is what the metric row count follows.
#[tokio::test]
async fn report_fold_folds_v0_with_an_empty_iteration() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "fold").await;
    let ten = v0_value(10.0);
    let twenty = v0_value(20.0);

    for fold in ["min", "max", "mean", "median"] {
        let folded = report(
            &server,
            &fixture,
            Post {
                results: vec![EMPTY, &ten, &twenty],
                bmf_version: Some(serde_json::json!(0)),
                fold: Some(fold),
                ..Post::default()
            },
        )
        .await;
        assert_eq!(iterations(&folded), 1, "{fold}");
        assert_eq!(
            folded.get("warnings"),
            None,
            "a fold at version 0: {folded}"
        );
    }

    server.close().await;
}

/// A v1 payload refuses fold: the refusal is a warning and an unfolded ingest,
/// never a rejection, because a harness upgrade must not turn a pipeline red.
///
/// Kills: a refused fold with no warning, and a warning counted per iteration.
#[tokio::test]
async fn report_fold_is_refused_for_a_v1_payload() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "foldv1").await;
    let v1 = v1_results();

    let unfolded = report(
        &server,
        &fixture,
        Post {
            results: vec![&v1, &v1],
            bmf_version: Some(serde_json::json!(1)),
            fold: Some("mean"),
            ..Post::default()
        },
    )
    .await;
    // Unfolded: one iteration per result, which is what refusing the fold means.
    assert_eq!(
        iterations(&unfolded),
        2,
        "a refused fold ingests one iteration per result"
    );
    assert_eq!(
        unfolded["warnings"],
        serde_json::json!([{ "resource": "fold", "action": "ignore", "count": 1 }]),
        "{unfolded}"
    );

    server.close().await;
}

/// An empty payload declared as version 1 is a v1 payload, so it refuses fold too
/// and still ingests: an empty iteration writes no rows either way, so the
/// response cannot tell folded from unfolded, and the adapter's unit test pins it.
#[tokio::test]
async fn report_fold_is_refused_for_an_empty_v1_payload() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "foldempty").await;

    let unfolded = report(
        &server,
        &fixture,
        Post {
            results: vec![EMPTY],
            bmf_version: Some(serde_json::json!(1)),
            fold: Some("mean"),
            ..Post::default()
        },
    )
    .await;
    assert_eq!(
        iterations(&unfolded),
        0,
        "an empty iteration writes no rows"
    );
    assert_eq!(
        unfolded["warnings"],
        serde_json::json!([{ "resource": "fold", "action": "ignore", "count": 1 }]),
        "{unfolded}"
    );

    server.close().await;
}

// --- The project's version ---

/// GET one project as `user`.
async fn get_project(
    server: &TestServer,
    user: &TestUser,
    project: &ProjectSlug,
) -> serde_json::Value {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    assert_eq!(status, StatusCode::OK, "GET project: {status}");
    resp.json().await.expect("Failed to parse the project")
}

/// PATCH one project with whatever body, and return its status and body.
async fn try_patch(
    server: &TestServer,
    user: &TestUser,
    project: &ProjectSlug,
    body: &serde_json::Value,
) -> (StatusCode, String) {
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(body)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read the response");
    (status, body)
}

/// Move the project's `bmf_version` as its fixture's user, the server admin.
async fn set_bmf_version(server: &TestServer, fixture: &Fixture, bmf_version: BmfVersion) {
    let (status, body) = try_patch(
        server,
        &fixture.user,
        &fixture.project_slug,
        &serde_json::json!({ "bmf_version": bmf_version }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "PATCH bmf_version: {body}");
}

/// A new project is at version 1, in the create response and on a GET alike.
#[tokio::test]
async fn project_bmf_version_defaults_to_1() {
    let server = TestServer::new().await;
    let user = server.signup("Bmf User", "bmfdefault@example.com").await;
    let org = server.create_org(&user, "Bmf Default Org").await;

    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{}/projects", org.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "name": "Bmf Default Project" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: serde_json::Value = resp.json().await.expect("Failed to parse the project");
    assert_eq!(created["bmf_version"], serde_json::json!(1), "{created}");

    let slug: ProjectSlug = created["slug"]
        .as_str()
        .expect("the project has a slug")
        .parse()
        .expect("the slug is valid");
    let project = get_project(&server, &user, &slug).await;
    assert_eq!(project["bmf_version"], serde_json::json!(1), "{project}");

    server.close().await;
}

/// A payload with no key is read at the project's version.
///
/// On a project at 1 the absent key, `null`, and an explicit 1 all read a v1
/// payload the same way, and a v0 payload with no key meets the contract as
/// version 1.
#[tokio::test]
async fn absent_bmf_version_is_the_projects_version() {
    let server = TestServer::new().await;
    let fixture = v1_fixture(&server, "absentv1").await;
    let v1 = v1_results();
    let v0 = v0_results();

    let absent = report(
        &server,
        &fixture,
        Post {
            results: vec![&v1],
            bmf_version: None,
            ..Post::default()
        },
    )
    .await;
    let parameters = absent
        .pointer("/results/0/0/variant/parameters")
        .and_then(serde_json::Value::as_object)
        .expect("Report result variant");
    assert!(!parameters.is_empty(), "{absent}");

    let null = report(
        &server,
        &fixture,
        Post {
            results: vec![&v1],
            bmf_version: Some(serde_json::Value::Null),
            ..Post::default()
        },
    )
    .await;
    let one = report(
        &server,
        &fixture,
        Post {
            results: vec![&v1],
            bmf_version: Some(serde_json::json!(1)),
            ..Post::default()
        },
    )
    .await;
    assert_eq!(absent, one);
    assert_eq!(null, one);

    let body = refused(
        &server,
        &fixture,
        Post {
            results: vec![&v0],
            bmf_version: None,
            ..Post::default()
        },
    )
    .await;
    assert_refusal(&body, 0, 1, Source::Project);

    server.close().await;
}

/// The project's version is a default, not a ceiling: a declared key is read as
/// declared on any project, in either direction.
#[tokio::test]
async fn explicit_bmf_version_wins_over_the_projects_version() {
    let server = TestServer::new().await;
    let at_one = v1_fixture(&server, "atone").await;
    let at_zero = fixture(&server, "atzero").await;
    let v0 = v0_results();
    let v1 = v1_results();

    report(
        &server,
        &at_one,
        Post {
            results: vec![&v0],
            bmf_version: Some(serde_json::json!(0)),
            ..Post::default()
        },
    )
    .await;
    report(
        &server,
        &at_zero,
        Post {
            results: vec![&v1],
            bmf_version: Some(serde_json::json!(1)),
            ..Post::default()
        },
    )
    .await;

    server.close().await;
}

/// Nothing ratchets: the admin moves the version up and back down.
#[tokio::test]
async fn admin_moves_the_project_bmf_version_both_ways() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "bothways").await;

    set_bmf_version(&server, &fixture, BmfVersion::V1).await;
    let project = get_project(&server, &fixture.user, &fixture.project_slug).await;
    assert_eq!(project["bmf_version"], serde_json::json!(1), "{project}");

    set_bmf_version(&server, &fixture, BmfVersion::V0).await;
    let project = get_project(&server, &fixture.user, &fixture.project_slug).await;
    assert_eq!(project["bmf_version"], serde_json::json!(0), "{project}");

    server.close().await;
}

/// A user who can edit a project sends only `bmf_version: 1`: a refused patch applies
/// nothing, the rest of it included, and the same patch without the field is the patch it
/// has always been.
///
/// The second user owns their own organization and project, so they are allowed to edit it.
/// The only thing standing between them and version 0 is the admin check.
///
/// Kills: an editor allowed to send version 0 on a project already at 0, and a refused patch
/// that applies the rest of its fields.
#[tokio::test]
async fn editor_cannot_send_bmf_version_0() {
    let server = TestServer::new().await;
    // The first signup is the server admin, so the second one is not.
    let _admin = fixture(&server, "owner").await;
    let user = server.signup("Other User", "bmfother@example.com").await;
    let org = server.create_org(&user, "Bmf Other Org").await;
    let project = server
        .create_v0_project(&user, &org, "Bmf Other Project")
        .await;

    let (status, body) = try_patch(
        &server,
        &user,
        &project.slug,
        &serde_json::json!({ "name": "Bmf Renamed Project", "bmf_version": 0 }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("bmf_version"), "{body}");
    let unchanged = get_project(&server, &user, &project.slug).await;
    assert_eq!(unchanged["name"], serde_json::json!("Bmf Other Project"));
    assert_eq!(unchanged["bmf_version"], serde_json::json!(0));

    let (status, body) = try_patch(
        &server,
        &user,
        &project.slug,
        &serde_json::json!({ "name": "Bmf Renamed Project" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let renamed = get_project(&server, &user, &project.slug).await;
    assert_eq!(renamed["name"], serde_json::json!("Bmf Renamed Project"));
    assert_eq!(renamed["bmf_version"], serde_json::json!(0));

    server.close().await;
}

/// A user who can edit the project moves it to version 1, sends 1 again with nothing to
/// move, and cannot move it back; a user who can only view it moves nothing.
///
/// Kills: an editor refused the move up, an editor refused the same version, an editor
/// allowed the move back, and a viewer allowed the move up.
#[tokio::test]
async fn editor_moves_the_project_to_bmf_version_1() {
    let server = TestServer::new().await;
    let fixture = fixture(&server, "editor").await;
    let developer = server
        .signup("Developer User", "bmfdeveloper@example.com")
        .await;
    grant_project_role(
        &server,
        &developer,
        fixture.project_slug.as_ref(),
        Role::Developer,
    );
    let viewer = server.signup("Viewer User", "bmfviewer@example.com").await;
    grant_project_role(
        &server,
        &viewer,
        fixture.project_slug.as_ref(),
        Role::Viewer,
    );
    let version = |project: serde_json::Value| project["bmf_version"].clone();

    let (status, body) = try_patch(
        &server,
        &viewer,
        &fixture.project_slug,
        &serde_json::json!({ "bmf_version": 1 }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "viewer: {body}");
    let project = get_project(&server, &developer, &fixture.project_slug).await;
    assert_eq!(version(project), serde_json::json!(0));

    for (bmf_version, expected_status, expected_version) in [
        (1, StatusCode::OK, 1),
        (1, StatusCode::OK, 1),
        (0, StatusCode::FORBIDDEN, 1),
    ] {
        let (status, body) = try_patch(
            &server,
            &developer,
            &fixture.project_slug,
            &serde_json::json!({ "bmf_version": bmf_version }),
        )
        .await;
        assert_eq!(status, expected_status, "send {bmf_version}: {body}");
        let project = get_project(&server, &developer, &fixture.project_slug).await;
        assert_eq!(
            version(project),
            serde_json::json!(expected_version),
            "send {bmf_version}"
        );
    }

    server.close().await;
}
