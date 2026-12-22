#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for the formulas a plot draws, and for what it keeps of its view: the
//! metrics it draws, the lines it hides, the line it focuses, and its layout.

use bencher_api_tests::{
    TestServer, TestUser,
    helpers::{
        assert_no_open_transaction, base_timestamp, create_empty_variant, get_project_id,
        panic_at_the_next,
    },
};
use bencher_json::{
    BenchmarkUuid, BranchUuid, JsonPlot, MeasureUuid, ParameterSet, PlotUuid, TestbedUuid,
    VariantUuid,
};
use bencher_schema::{MIGRATIONS, context::DbConnection, schema};
use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _,
};
use diesel_migrations::MigrationHarness as _;
use http::{Method, StatusCode};
use serde_json::{Value, json};

const PLOT_VIEW_MIGRATION: &str = "20261008120000";
const PLOT_CLASSIC_METRICS_MIGRATION: &str = "20261019120000";
const PLOT_POINTS_MIGRATION: &str = "20261213120000";
const PLOT_FORMULAS_MIGRATION: &str = "20261223100000";

/// The fields that every plot reads with, whatever it keeps of its view.
const CLASSIC_FIELDS: [&str; 17] = [
    "benchmarks",
    "branches",
    "created",
    "formulas",
    "lower_boundary",
    "lower_value",
    "measures",
    "modified",
    "project",
    "testbeds",
    "title",
    "upper_boundary",
    "upper_value",
    "uuid",
    "window",
    "x_axis",
    "y_axis",
];

struct Dimensions {
    branch: BranchUuid,
    testbed: TestbedUuid,
    benchmark: BenchmarkUuid,
    measure: MeasureUuid,
}

struct Fixture {
    server: TestServer,
    user: TestUser,
    project_slug: String,
    dims: Dimensions,
}

async fn fixture(label: &str) -> Fixture {
    let server = TestServer::new().await;
    let user = server
        .signup("Plot User", &format!("{label}@example.com"))
        .await;
    let org = server.create_org(&user, &format!("Org {label}")).await;
    let project = server
        .create_project(&user, &org, &format!("Project {label}"))
        .await;
    let project_slug = project.slug.to_string();
    let dims = seed_dimensions(&server, get_project_id(&server, &project_slug));
    Fixture {
        server,
        user,
        project_slug,
        dims,
    }
}

#[expect(clippy::expect_used, reason = "test helper seeding plot dimensions")]
fn seed_dimensions(server: &TestServer, project_id: i32) -> Dimensions {
    let now = base_timestamp();
    let branch = BranchUuid::new();
    let testbed = TestbedUuid::new();
    let benchmark = BenchmarkUuid::new();
    let measure = MeasureUuid::new();

    let mut conn = server.db_conn();
    diesel::insert_into(schema::branch::table)
        .values((
            schema::branch::uuid.eq(&branch),
            schema::branch::project_id.eq(project_id),
            schema::branch::name.eq("main"),
            schema::branch::slug.eq(&format!("main-{branch}")),
            schema::branch::created.eq(&now),
            schema::branch::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert branch");
    diesel::insert_into(schema::testbed::table)
        .values((
            schema::testbed::uuid.eq(&testbed),
            schema::testbed::project_id.eq(project_id),
            schema::testbed::name.eq("localhost"),
            schema::testbed::slug.eq(&format!("localhost-{testbed}")),
            schema::testbed::created.eq(&now),
            schema::testbed::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert testbed");
    diesel::insert_into(schema::benchmark::table)
        .values((
            schema::benchmark::uuid.eq(&benchmark),
            schema::benchmark::project_id.eq(project_id),
            schema::benchmark::name.eq("bench"),
            schema::benchmark::slug.eq(&format!("bench-{benchmark}")),
            schema::benchmark::created.eq(&now),
            schema::benchmark::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert benchmark");
    let benchmark_id: i32 = schema::benchmark::table
        .filter(schema::benchmark::uuid.eq(&benchmark))
        .select(schema::benchmark::id)
        .first(&mut conn)
        .expect("Failed to get benchmark ID");
    create_empty_variant(&mut conn, benchmark_id);
    diesel::insert_into(schema::measure::table)
        .values((
            schema::measure::uuid.eq(&measure),
            schema::measure::project_id.eq(project_id),
            schema::measure::name.eq("latency"),
            schema::measure::slug.eq(&format!("latency-{measure}")),
            schema::measure::units.eq("nanoseconds"),
            schema::measure::scale.eq("[]"),
            schema::measure::created.eq(&now),
            schema::measure::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert measure");

    Dimensions {
        branch,
        testbed,
        benchmark,
        measure,
    }
}

impl Fixture {
    /// A new plot body with every required field, plus `extra`.
    fn new_plot(&self, extra: &Value) -> Value {
        let mut plot = json!({
            "title": "Pinned",
            "lower_value": false,
            "upper_value": false,
            "lower_boundary": false,
            "upper_boundary": true,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [self.dims.branch],
            "testbeds": [self.dims.testbed],
            "benchmarks": [self.dims.benchmark],
            "measures": [self.dims.measure],
        });
        if let (Some(plot), Some(extra)) = (plot.as_object_mut(), extra.as_object()) {
            plot.extend(extra.clone());
        }
        plot
    }

    fn plots_url(&self) -> String {
        self.server
            .api_url(&format!("/v0/projects/{}/plots", self.project_slug))
    }

    fn plot_url(&self, plot: PlotUuid) -> String {
        self.server
            .api_url(&format!("/v0/projects/{}/plots/{plot}", self.project_slug))
    }

    #[expect(clippy::expect_used, reason = "test helper sending a request")]
    async fn send(
        &self,
        method: Method,
        url: String,
        body: Option<&Value>,
    ) -> (StatusCode, String) {
        let mut request = self.server.client.request(method, url).header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&self.user.token),
        );
        if let Some(body) = body {
            request = request.json(body);
        }
        let resp = request.send().await.expect("Request failed");
        let status = resp.status();
        (
            status,
            resp.text().await.expect("Failed to read the response"),
        )
    }

    async fn try_create(&self, extra: &Value) -> (StatusCode, String) {
        self.send(Method::POST, self.plots_url(), Some(&self.new_plot(extra)))
            .await
    }

    async fn try_patch(&self, plot: PlotUuid, patch: &Value) -> (StatusCode, String) {
        self.send(Method::PATCH, self.plot_url(plot), Some(patch))
            .await
    }

    /// Create a plot and return its raw response body.
    async fn create(&self, extra: &Value) -> Value {
        let (status, body) = self.try_create(extra).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        parse(&body)
    }

    /// Patch a plot and return its raw response body.
    async fn patch(&self, plot: PlotUuid, patch: &Value) -> Value {
        let (status, body) = self.try_patch(plot, patch).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        parse(&body)
    }

    /// Read a plot back, alone and from the list, and return both raw bodies.
    #[expect(clippy::expect_used, reason = "test helper reading a plot")]
    async fn read(&self, plot: PlotUuid) -> (Value, Value) {
        let (status, one) = self.send(Method::GET, self.plot_url(plot), None).await;
        assert_eq!(status, StatusCode::OK, "{one}");
        let (status, list) = self.send(Method::GET, self.plots_url(), None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let listed = parse(&list)
            .as_array()
            .and_then(|plots| {
                plots
                    .iter()
                    .find(|listed| listed.get("uuid") == Some(&json!(plot)))
                    .cloned()
            })
            .expect("The list holds the plot");
        (parse(&one), listed)
    }

    /// Assert that every read of a plot carries exactly `view`, and nothing else of it.
    async fn assert_view(&self, plot: &Value, view: &Value) {
        let uuid = uuid_of(plot);
        let (one, listed) = self.read(uuid).await;
        for (read, body) in [("response", plot), ("get", &one), ("list", &listed)] {
            assert_eq!(view_of(body), *view, "{read}: {body}");
        }
    }

    fn measure(&self, name: &str) -> MeasureUuid {
        let project_id = get_project_id(&self.server, &self.project_slug);
        insert_measure(&self.server, project_id, name)
    }

    /// A new benchmark whose one variant has `parameters`.
    #[expect(clippy::expect_used, reason = "test helper seeding a benchmark")]
    fn benchmark_with(&self, name: &str, parameters: &str) -> BenchmarkUuid {
        let benchmark = BenchmarkUuid::new();
        let now = base_timestamp();
        let mut conn = self.server.db_conn();
        diesel::insert_into(schema::benchmark::table)
            .values((
                schema::benchmark::uuid.eq(&benchmark),
                schema::benchmark::project_id.eq(get_project_id(&self.server, &self.project_slug)),
                schema::benchmark::name.eq(name),
                schema::benchmark::slug.eq(name),
                schema::benchmark::created.eq(&now),
                schema::benchmark::modified.eq(&now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert a benchmark");
        let benchmark_id: i32 = schema::benchmark::table
            .filter(schema::benchmark::uuid.eq(&benchmark))
            .select(schema::benchmark::id)
            .first(&mut conn)
            .expect("Failed to get the benchmark ID");
        diesel::insert_into(schema::variant::table)
            .values((
                schema::variant::uuid.eq(VariantUuid::new()),
                schema::variant::benchmark_id.eq(benchmark_id),
                schema::variant::parameters.eq(parameters
                    .parse::<ParameterSet>()
                    .expect("Failed to parse the parameters")),
                schema::variant::created.eq(&now),
                schema::variant::modified.eq(&now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert a variant");
        benchmark
    }

    #[expect(clippy::expect_used, reason = "test helper deleting a measure")]
    fn delete_measure(&self, measure: MeasureUuid) {
        let deleted =
            diesel::delete(schema::measure::table.filter(schema::measure::uuid.eq(&measure)))
                .execute(&mut self.server.db_conn())
                .expect("Failed to delete a measure");
        assert_eq!(deleted, 1, "a measure to delete");
    }

    /// Assert that every read of a plot carries exactly `formulas`, and `measures` beside them.
    async fn assert_formulas(&self, plot: &Value, formulas: &Value, measures: &[MeasureUuid]) {
        let (one, listed) = self.read(uuid_of(plot)).await;
        for (read, body) in [("response", plot), ("get", &one), ("list", &listed)] {
            assert_eq!(body.get("formulas"), Some(formulas), "{read}: {body}");
            assert_eq!(
                body.get("measures"),
                Some(&json!(measures)),
                "{read}: {body}"
            );
        }
    }
}

#[expect(clippy::expect_used, reason = "test helper parsing a response")]
fn parse(body: &str) -> Value {
    serde_json::from_str(body).expect("Failed to parse the response")
}

#[expect(clippy::expect_used, reason = "test helper reading a plot")]
fn uuid_of(plot: &Value) -> PlotUuid {
    serde_json::from_value::<JsonPlot>(plot.clone())
        .expect("Failed to parse the plot")
        .uuid
}

/// The view fields a plot body carries, absent ones left out.
fn view_of(plot: &Value) -> Value {
    let mut view = serde_json::Map::new();
    for field in ["metrics", "hidden", "focus", "layout"] {
        if let Some(value) = plot.get(field) {
            view.insert(field.to_owned(), value.clone());
        }
    }
    Value::Object(view)
}

fn fields_of(plot: &Value) -> Vec<String> {
    let mut fields = plot
        .as_object()
        .map_or_default(|plot| plot.keys().cloned().collect::<Vec<_>>());
    fields.sort();
    fields
}

// Create, get, and list carry every view field exactly as it was written, with
// duplicate metrics and hidden lines collapsed in the order they were first written.
#[tokio::test]
async fn plot_view_round_trips() {
    let f = fixture("plotviewroundtrip").await;
    let plot = f
        .create(&json!({
            "metrics": ["p99", "value", "p99"],
            "hidden": ["1a2b3c4d5e6", "zz_TOP-9", "1a2b3c4d5e6"],
            "focus": "0123456789abcdef",
            "layout": "stacked",
        }))
        .await;
    f.assert_view(
        &plot,
        &json!({
            "metrics": ["p99", "value"],
            "hidden": ["1a2b3c4d5e6", "zz_TOP-9"],
            "focus": "0123456789abcdef",
            "layout": "stacked",
        }),
    )
    .await;

    let dual = f.create(&json!({ "layout": "dual" })).await;
    f.assert_view(&dual, &json!({ "layout": "dual" })).await;
}

// A patch sets, changes, and clears each view field on its own, and a patch that
// leaves a field out leaves it alone.
#[tokio::test]
async fn plot_view_patch_sets_changes_and_clears() {
    let f = fixture("plotviewpatch").await;
    let plot = f.create(&json!({})).await;
    let uuid = uuid_of(&plot);
    f.assert_view(&plot, &json!({})).await;

    let set = json!({
        "metrics": ["value"],
        "hidden": ["a1"],
        "focus": "a1",
        "layout": "stacked",
    });
    let updated = f.patch(uuid, &set).await;
    f.assert_view(&updated, &set).await;

    let changed = json!({
        "metrics": ["lower_value", "upper_value"],
        "hidden": ["b2", "c3"],
        "focus": "c3",
        "layout": "dual",
    });
    let updated = f.patch(uuid, &changed).await;
    f.assert_view(&updated, &changed).await;

    let untouched = f.patch(uuid, &json!({ "lower_value": true })).await;
    assert_eq!(
        untouched.get("lower_value"),
        Some(&json!(true)),
        "{untouched}"
    );
    f.assert_view(&untouched, &changed).await;

    // A `null` title takes the other variant of the patch, which carries the view too.
    let mut remaining = json!({
        "metrics": ["value", "upper_value"],
        "hidden": ["d4", "c3"],
        "focus": "b2",
        "layout": "stacked",
    });
    let mut retitle = remaining.clone();
    if let Some(retitle) = retitle.as_object_mut() {
        retitle.insert("title".to_owned(), Value::Null);
    }
    let retitled = f.patch(uuid, &retitle).await;
    assert_eq!(retitled.get("title"), Some(&Value::Null), "{retitled}");
    f.assert_view(&retitled, &remaining).await;
    // The classic console clears a title without naming the view, which keeps it.
    let untitled = f
        .patch(uuid, &json!({ "title": null, "lower_value": false }))
        .await;
    f.assert_view(&untitled, &remaining).await;

    for field in ["focus", "metrics", "layout", "hidden"] {
        let cleared = f.patch(uuid, &json!({ field: null })).await;
        if let Some(remaining) = remaining.as_object_mut() {
            remaining.remove(field);
        }
        f.assert_view(&cleared, &remaining).await;
    }
    assert_eq!(remaining, json!({}), "every field was cleared");

    // An empty list clears the lists the way `null` does.
    f.patch(uuid, &json!({ "metrics": ["value"], "hidden": ["a1"] }))
        .await;
    let emptied = f.patch(uuid, &json!({ "metrics": [], "hidden": [] })).await;
    f.assert_view(&emptied, &json!({})).await;
}

// A plot that keeps no view reads exactly as a plot made before plots could keep one,
// however the absence was spelled.
#[tokio::test]
async fn plot_without_a_view_reads_as_before() {
    let f = fixture("plotviewclassic").await;
    for extra in [
        json!({}),
        json!({ "metrics": null, "hidden": null, "focus": null, "layout": null }),
        json!({ "metrics": [], "hidden": [] }),
    ] {
        let plot = f.create(&extra).await;
        let (one, listed) = f.read(uuid_of(&plot)).await;
        for (read, body) in [("response", &plot), ("get", &one), ("list", &listed)] {
            assert_eq!(fields_of(body), CLASSIC_FIELDS, "{extra} {read}: {body}");
        }
    }
}

// The view is refused with a 400 past its caps or with a malformed value, on create
// and on patch, and accepted at its caps.
#[tokio::test]
async fn plot_view_limits_are_refused() {
    let f = fixture("plotviewlimits").await;
    let plot = uuid_of(&f.create(&json!({})).await);

    let metrics = |n: usize| (0..n).map(|i| format!("m{i}")).collect::<Vec<_>>();
    let keys = |n: usize| (0..n).map(|i| format!("k{i}")).collect::<Vec<_>>();
    let refused = [
        (json!({ "metrics": metrics(33) }), "at most 32 metrics"),
        (
            json!({ "metrics": vec!["value"; 33] }),
            "at most 32 metrics",
        ),
        (json!({ "metrics": [""] }), "metric name"),
        (json!({ "hidden": keys(65) }), "at most 64 lines"),
        (json!({ "hidden": vec!["k"; 65] }), "at most 64 lines"),
        (json!({ "hidden": ["0123456789abcdefg"] }), "line key"),
        (json!({ "hidden": [""] }), "line key"),
        (json!({ "hidden": ["a/b"] }), "line key"),
        (json!({ "hidden": ["a.b"] }), "line key"),
        (json!({ "focus": "0123456789abcdefg" }), "line key"),
        (json!({ "focus": "" }), "line key"),
        (json!({ "focus": "a+b" }), "line key"),
        (json!({ "layout": "grid" }), "grid"),
    ];
    for (view, refusal) in &refused {
        for (status, body) in [f.try_create(view).await, f.try_patch(plot, view).await] {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{view}: {body}");
            assert!(body.contains(refusal), "{view}: {body}");
        }
    }

    let at_caps = json!({
        "metrics": metrics(32),
        "hidden": keys(64),
        "focus": "0123456789abcdef",
    });
    let created = f.create(&at_caps).await;
    f.assert_view(&created, &at_caps).await;
    let patched = f.patch(plot, &at_caps).await;
    f.assert_view(&patched, &at_caps).await;
}

/// One row per plot: every column a plot had before it could keep a view.
const PLOT_ROWS: &str = "SELECT json_array(id, uuid, project_id, rank, title, lower_value, upper_value, lower_boundary, upper_boundary, x_axis, y_axis, window, hex(parameters), created, modified) AS row FROM plot ORDER BY id";
/// One row per plot: its view columns.
const VIEW_ROWS: &str =
    "SELECT json_array(id, layout, metrics, hidden, focus) AS row FROM plot ORDER BY id";
/// One row per plot component.
const COMPONENT_ROWS: &str =
    "SELECT json_array('branch', plot_id, branch_id, rank) AS row FROM plot_branch
    UNION ALL SELECT json_array('testbed', plot_id, testbed_id, rank) FROM plot_testbed
    UNION ALL SELECT json_array('benchmark', plot_id, benchmark_id, rank) FROM plot_benchmark
    ORDER BY row";
/// The table `plot` as written.
const PLOT_TABLE: &str =
    "SELECT sql AS row FROM sqlite_master WHERE type = 'table' AND name = 'plot'";
/// Every column `plot` had before it could keep a view or its formulas, and every foreign key of `plot`.
const PLOT_SCHEMA: &str = "SELECT json_array(name, type, \"notnull\", dflt_value, pk) AS row FROM pragma_table_info('plot') WHERE name NOT IN ('points', 'formulas', 'layout', 'metrics', 'hidden', 'focus')
    UNION ALL SELECT json_array(\"table\", \"from\", \"to\", on_update, on_delete) FROM pragma_foreign_key_list('plot')
    ORDER BY row";
/// Every row whose foreign key points nowhere.
const BROKEN_KEYS: &str =
    "SELECT json_array(\"table\", rowid, parent, fkid) AS row FROM pragma_foreign_key_check";
/// Every index on `plot`, as written.
const PLOT_INDEXES: &str = "SELECT json_array(name, sql) AS row FROM sqlite_master WHERE tbl_name = 'plot' AND type = 'index' ORDER BY name";

#[derive(diesel::QueryableByName)]
struct RawRow {
    #[diesel(sql_type = diesel::sql_types::Text)]
    row: String,
}

#[expect(clippy::expect_used, reason = "test helper reading raw rows")]
fn raw_rows(conn: &mut DbConnection, query: &str) -> Vec<String> {
    diesel::sql_query(query)
        .load::<RawRow>(conn)
        .expect("Failed to read the rows")
        .into_iter()
        .map(|raw| raw.row)
        .collect()
}

/// Revert every migration down to and including the plot view migration.
fn revert_migration(conn: &mut DbConnection) {
    revert_through(conn, PLOT_VIEW_MIGRATION);
}

/// Revert every migration down to and including `migration`.
#[expect(clippy::expect_used, reason = "test helper reverting a migration")]
fn revert_through(conn: &mut DbConnection, migration: &str) {
    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    loop {
        let version = conn
            .revert_last_migration(MIGRATIONS)
            .expect("Failed to revert a migration");
        if version.to_string() == migration {
            break;
        }
    }
    conn.batch_execute("PRAGMA foreign_keys = ON")
        .expect("Failed to enable foreign keys");
}

#[expect(
    clippy::expect_used,
    reason = "test helper setting a project's version"
)]
fn set_bmf_version(conn: &mut DbConnection, project_id: i32, version: i32) {
    diesel::update(schema::project::table.filter(schema::project::id.eq(project_id)))
        .set(schema::project::bmf_version.eq(version))
        .execute(conn)
        .expect("Failed to set the project's BMF version");
}

#[expect(clippy::expect_used, reason = "test helper applying migrations")]
fn apply_migration(conn: &mut DbConnection) {
    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    conn.run_pending_migrations(MIGRATIONS)
        .expect("Failed to apply the migrations");
    conn.batch_execute("PRAGMA foreign_keys = ON")
        .expect("Failed to enable foreign keys");
}

// Kills: a create that panics in its own transaction, or in the one that gives every plot a new rank
// to make room for it, and leaves that transaction open on the writer.
#[tokio::test]
async fn plot_create_that_panics_is_rolled_back() {
    let f = fixture("plotpanic").await;
    f.create(&json!({})).await;
    let plots = |f: &Fixture| {
        schema::plot::table
            .select(schema::plot::rank)
            .load::<i64>(&mut f.server.db_conn())
            .expect("Failed to load the ranks")
    };
    // No rank is left below the only plot's.
    diesel::update(schema::plot::table)
        .set(schema::plot::rank.eq(0))
        .execute(&mut f.server.db_conn())
        .expect("Failed to set the rank");

    for write in ["UPDATE `plot` SET `rank`", "INSERT INTO `plot_benchmark`"] {
        let writer = &f.server.context().database.connection;
        let before = plots(&f);
        panic_at_the_next(&mut *writer.lock().await, write);

        let created = f
            .server
            .client
            .post(f.plots_url())
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&f.user.token),
            )
            .json(&f.new_plot(&json!({})))
            .send()
            .await;

        assert!(
            !created.is_ok_and(|resp| resp.status().is_success()),
            "{write}: the create panics"
        );
        assert_no_open_transaction(&mut *writer.lock().await);
        assert_eq!(plots(&f), before, "{write}");
        f.create(&json!({})).await;
        assert_eq!(plots(&f).len(), before.len() + 1, "{write}");
    }
}

// Kills: a plot created past the limit, a limit off by one either way, a limit
// that counts plots since deleted, and one that counts other projects' plots.
#[tokio::test]
async fn plot_create_keeps_at_most_64_plots() {
    let f = fixture("plotlimit").await;
    let org = f.server.create_org(&f.user, "Other Org").await;
    let other = f.server.create_project(&f.user, &org, "Other").await;
    diesel::insert_into(schema::plot::table)
        .values((
            schema::plot::uuid.eq(PlotUuid::new().to_string()),
            schema::plot::project_id.eq(get_project_id(&f.server, other.slug.as_ref())),
            schema::plot::rank.eq(1i64),
            schema::plot::lower_value.eq(false),
            schema::plot::upper_value.eq(false),
            schema::plot::lower_boundary.eq(false),
            schema::plot::upper_boundary.eq(false),
            schema::plot::x_axis.eq(0),
            schema::plot::y_axis.eq(0),
            schema::plot::points.eq(0),
            schema::plot::window.eq(604_800i64),
            schema::plot::formulas.eq("[]"),
            schema::plot::created.eq(0i64),
            schema::plot::modified.eq(0i64),
        ))
        .execute(&mut f.server.db_conn())
        .expect("Failed to insert another project's plot");
    let mut first = None;
    for _ in 0..64 {
        first = Some(f.create(&json!({})).await);
    }
    let (status, body) = f.try_create(&json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("at most 64 plots"), "{body}");

    let first = uuid_of(&first.expect("a plot"));
    let (status, body) = f.send(Method::DELETE, f.plot_url(first), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    f.create(&json!({})).await;
}

// The migration down and up keeps every plot, column for column, with its components,
// its table, and its index; only the view it kept is dropped on the way down.
// The server keeps serving on its own threads while this test's connection holds a lock.
#[tokio::test(flavor = "multi_thread")]
async fn plot_view_migration_down_and_up_keeps_every_plot() {
    let f = fixture("plotviewmigration").await;
    // A deleted first plot leaves a gap in the IDs, so a renumbered row shows.
    let deleted = uuid_of(&f.create(&json!({})).await);
    let classic = f.create(&json!({})).await;
    let (status, body) = f.send(Method::DELETE, f.plot_url(deleted), None).await;
    assert!(status.is_success(), "{body}");
    let filtered = f
        .create(&json!({ "parameters": [{ "size": 1 }, { "size": 2 }] }))
        .await;
    let viewed = f
        .create(&json!({
            "metrics": ["value"],
            "hidden": ["a1", "b2"],
            "focus": "a1",
            "layout": "stacked",
        }))
        .await;
    let mut before = Vec::new();
    for plot in [&classic, &filtered] {
        before.push(f.read(uuid_of(plot)).await);
    }

    let mut conn = f.server.db_conn();
    let rows = raw_rows(&mut conn, PLOT_ROWS);
    let components = raw_rows(&mut conn, COMPONENT_ROWS);
    let indexes = raw_rows(&mut conn, PLOT_INDEXES);
    let table = raw_rows(&mut conn, PLOT_TABLE);
    let schema = raw_rows(&mut conn, PLOT_SCHEMA);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(components.len(), 9, "{components:?}");

    revert_migration(&mut conn);
    assert_eq!(
        raw_rows(&mut conn, PLOT_ROWS),
        rows,
        "down keeps every plot"
    );
    assert_eq!(
        raw_rows(&mut conn, COMPONENT_ROWS),
        components,
        "down keeps every component"
    );
    assert_eq!(
        raw_rows(&mut conn, PLOT_INDEXES),
        indexes,
        "down keeps every index"
    );
    assert_eq!(
        raw_rows(&mut conn, PLOT_SCHEMA),
        schema,
        "down keeps every constraint"
    );
    assert_eq!(
        raw_rows(&mut conn, BROKEN_KEYS),
        Vec::<String>::new(),
        "down breaks no key"
    );

    apply_migration(&mut conn);
    assert_eq!(raw_rows(&mut conn, PLOT_ROWS), rows, "up keeps every plot");
    assert_eq!(
        raw_rows(&mut conn, COMPONENT_ROWS),
        components,
        "up keeps every component"
    );
    assert_eq!(
        raw_rows(&mut conn, PLOT_INDEXES),
        indexes,
        "up keeps every index"
    );
    assert_eq!(
        raw_rows(&mut conn, PLOT_TABLE),
        table,
        "up writes the same table"
    );
    assert_eq!(
        raw_rows(&mut conn, BROKEN_KEYS),
        Vec::<String>::new(),
        "up breaks no key"
    );
    let ids = raw_rows(
        &mut conn,
        "SELECT CAST(id AS TEXT) AS row FROM plot ORDER BY id",
    );
    let unviewed = ids
        .iter()
        .map(|id| format!("[{id},null,null,null,null]"))
        .collect::<Vec<_>>();
    assert_eq!(raw_rows(&mut conn, VIEW_ROWS), unviewed, "the view is gone");

    let mut after = Vec::new();
    for plot in [&classic, &filtered] {
        after.push(f.read(uuid_of(plot)).await);
    }
    assert_eq!(after, before, "a plot without a view reads the same");
    f.assert_view(&f.read(uuid_of(&viewed)).await.0, &json!({}))
        .await;
}

/// One row per plot: its title and its metrics as stored.
const METRIC_ROWS: &str = "SELECT json_array(title, metrics) AS row FROM plot ORDER BY id";

#[expect(clippy::expect_used, reason = "test helper inserting a plot")]
fn insert_plot(
    conn: &mut DbConnection,
    project_id: i32,
    title: &str,
    (lower_value, upper_value): (bool, bool),
    metrics: Option<&str>,
) {
    diesel::insert_into(schema::plot::table)
        .values((
            schema::plot::uuid.eq(PlotUuid::new().to_string()),
            schema::plot::project_id.eq(project_id),
            schema::plot::rank.eq(1i64),
            schema::plot::title.eq(title),
            schema::plot::lower_value.eq(lower_value),
            schema::plot::upper_value.eq(upper_value),
            schema::plot::lower_boundary.eq(true),
            schema::plot::upper_boundary.eq(true),
            schema::plot::x_axis.eq(0),
            schema::plot::y_axis.eq(0),
            schema::plot::points.eq(0),
            schema::plot::window.eq(604_800i64),
            schema::plot::formulas.eq("[]"),
            schema::plot::metrics.eq(metrics),
            schema::plot::created.eq(0i64),
            schema::plot::modified.eq(0i64),
        ))
        .execute(conn)
        .expect("Failed to insert a plot");
}

// Kills: metrics written for a version 1 project's pins, over metrics a pin
// already names, without a bound the pin showed or with one it hid, in another
// format than the column's own, an up that writes again when run twice, and a
// down that clears metrics up did not write, a version 1 pin's included, or
// leaves those it did.
#[tokio::test(flavor = "multi_thread")]
async fn plot_classic_metrics_migration_draws_each_classic_pin_as_before() {
    let f = fixture("plotclassicmetrics").await;
    let org = f.server.create_org(&f.user, "Org Version One").await;
    let other = f.server.create_project(&f.user, &org, "Version One").await;
    let v0 = get_project_id(&f.server, &f.project_slug);
    let v1 = get_project_id(&f.server, other.slug.as_ref());
    let mut conn = f.server.db_conn();
    set_bmf_version(&mut conn, v0, 0);
    for (project, title, bounds, metrics) in [
        (v0, "value", (false, false), None),
        (v0, "lower", (true, false), None),
        (v0, "upper", (false, true), None),
        (v0, "both", (true, true), None),
        (v0, "named", (true, false), Some(r#"["p99"]"#)),
        (
            v0,
            "chosen",
            (false, false),
            Some(r#"["value","lower_value"]"#),
        ),
        (v1, "version one", (true, true), None),
        (
            v1,
            "version one value",
            (false, false),
            Some(r#"["value"]"#),
        ),
    ] {
        insert_plot(&mut conn, project, title, bounds, metrics);
    }
    let before = raw_rows(&mut conn, METRIC_ROWS);

    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    loop {
        let reverted = conn
            .revert_last_migration(MIGRATIONS)
            .expect("Failed to revert the migration");
        if reverted.to_string() == PLOT_CLASSIC_METRICS_MIGRATION {
            break;
        }
    }
    assert_eq!(
        raw_rows(&mut conn, METRIC_ROWS),
        before,
        "down on no pin it wrote"
    );
    conn.run_pending_migrations(MIGRATIONS)
        .expect("Failed to apply the migration");
    let migrated = vec![
        r#"["value","[\"value\"]"]"#,
        r#"["lower","[\"value\",\"lower_value\"]"]"#,
        r#"["upper","[\"value\",\"upper_value\"]"]"#,
        r#"["both","[\"value\",\"lower_value\",\"upper_value\"]"]"#,
        r#"["named","[\"p99\"]"]"#,
        r#"["chosen","[\"value\",\"lower_value\"]"]"#,
        r#"["version one",null]"#,
        r#"["version one value","[\"value\"]"]"#,
    ];
    assert_eq!(raw_rows(&mut conn, METRIC_ROWS), migrated, "up");
    conn.batch_execute(include_str!(
        "../../../bencher_schema/migrations/2026-10-19-120000_plot_classic_metrics/up.sql"
    ))
    .expect("Failed to run up again");
    assert_eq!(raw_rows(&mut conn, METRIC_ROWS), migrated, "up again");

    loop {
        let reverted = conn
            .revert_last_migration(MIGRATIONS)
            .expect("Failed to revert the migration");
        if reverted.to_string() == PLOT_CLASSIC_METRICS_MIGRATION {
            break;
        }
    }
    assert_eq!(raw_rows(&mut conn, METRIC_ROWS), before, "down");
    conn.run_pending_migrations(MIGRATIONS)
        .expect("Failed to apply the migration");
    conn.batch_execute("PRAGMA foreign_keys = ON")
        .expect("Failed to enable foreign keys");

    let (status, body) = f.send(Method::GET, f.plots_url(), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let lower = parse(&body)
        .as_array()
        .and_then(|plots| {
            plots
                .iter()
                .find(|plot| plot.get("title") == Some(&json!("lower")))
                .cloned()
        })
        .unwrap_or_default();
    assert_eq!(lower.get("metrics"), Some(&json!(["value", "lower_value"])));
}

/// A plot body's Points, or `None` when it leaves them out.
fn points_of(plot: &Value) -> Option<&Value> {
    plot.get("points")
}

/// Assert that every read of a plot carries `points`, or leaves them out when `None`.
async fn assert_points(f: &Fixture, plot: &Value, points: Option<&str>) {
    let (one, listed) = f.read(uuid_of(plot)).await;
    let expected = points.map(|points| json!(points));
    for (read, body) in [("response", plot), ("get", &one), ("list", &listed)] {
        assert_eq!(points_of(body), expected.as_ref(), "{read}: {body}");
    }
}

// Kills: a pin that loses its Points on create, on a patch, or on a patch of the other
// variant, a patch that leaves Points out and changes them, a Reports pin that reads
// differently than one made before pins kept Points, and a value outside the two refused
// as anything but a bad request.
#[tokio::test]
async fn plot_points_round_trip_and_patch() {
    let f = fixture("plotpoints").await;
    let median = f.create(&json!({ "points": "median" })).await;
    assert_points(&f, &median, Some("median")).await;
    for extra in [json!({}), json!({ "points": "reports" })] {
        let reports = f.create(&extra).await;
        assert_points(&f, &reports, None).await;
        assert_eq!(fields_of(&reports), CLASSIC_FIELDS, "{extra}: {reports}");
    }

    let uuid = uuid_of(&median);
    let untouched = f.patch(uuid, &json!({ "lower_value": true })).await;
    assert_points(&f, &untouched, Some("median")).await;
    let reports = f.patch(uuid, &json!({ "points": "reports" })).await;
    assert_points(&f, &reports, None).await;
    let retitled = f
        .patch(uuid, &json!({ "title": null, "points": "median" }))
        .await;
    assert_eq!(retitled.get("title"), Some(&Value::Null), "{retitled}");
    assert_points(&f, &retitled, Some("median")).await;

    for (status, body) in [
        f.try_create(&json!({ "points": "mean" })).await,
        f.try_patch(uuid, &json!({ "points": "mean" })).await,
    ] {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
}

/// One row per plot: every column but its Points and its formulas.
const UNPOINTED_ROWS: &str = "SELECT json_array(id, uuid, project_id, rank, title, lower_value, upper_value, lower_boundary, upper_boundary, x_axis, y_axis, layout, window, hex(parameters), metrics, hidden, focus, created, modified) AS row FROM plot ORDER BY id";
/// One row per plot: its Points.
const POINTS_ROWS: &str = "SELECT json_array(id, points) AS row FROM plot ORDER BY id";
/// Every column of `plot` but its Points and its formulas, and every foreign key of `plot`.
const UNPOINTED_SCHEMA: &str = "SELECT json_array(name, type, \"notnull\", dflt_value, pk) AS row FROM pragma_table_info('plot') WHERE name NOT IN ('points', 'formulas')
    UNION ALL SELECT json_array(\"table\", \"from\", \"to\", on_update, on_delete) FROM pragma_foreign_key_list('plot')
    ORDER BY row";
/// The columns of `plot` in order.
const PLOT_COLUMNS: &str = "SELECT name AS row FROM pragma_table_info('plot') ORDER BY cid";

// Kills: a down or an up that drops, renumbers, or changes a plot or its components,
// loses an index or a key, or leaves the table other than it was, an up that leaves a
// pin with no Points or other than Reports, and Points out of their place after the
// y axis.
// The server keeps serving on its own threads while this test's connection holds a lock.
#[tokio::test(flavor = "multi_thread")]
async fn plot_points_migration_down_and_up_keeps_every_plot() {
    let f = fixture("plotpointsmigration").await;
    let deleted = uuid_of(&f.create(&json!({})).await);
    let reports = f.create(&json!({ "layout": "stacked" })).await;
    let (status, body) = f.send(Method::DELETE, f.plot_url(deleted), None).await;
    assert!(status.is_success(), "{body}");
    let median = f
        .create(&json!({ "points": "median", "metrics": ["value"], "focus": "a1" }))
        .await;

    let mut conn = f.server.db_conn();
    let rows = raw_rows(&mut conn, UNPOINTED_ROWS);
    let components = raw_rows(&mut conn, COMPONENT_ROWS);
    let indexes = raw_rows(&mut conn, PLOT_INDEXES);
    let table = raw_rows(&mut conn, PLOT_TABLE);
    let schema = raw_rows(&mut conn, UNPOINTED_SCHEMA);
    let columns = raw_rows(&mut conn, PLOT_COLUMNS);
    let ids = raw_rows(
        &mut conn,
        "SELECT CAST(id AS TEXT) AS row FROM plot ORDER BY id",
    );
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        raw_rows(&mut conn, POINTS_ROWS),
        vec![format!("[{},0]", ids[0]), format!("[{},1]", ids[1])],
        "Reports and Median as stored"
    );
    let y_axis = columns
        .iter()
        .position(|column| column == "y_axis")
        .expect("a y axis");
    assert_eq!(columns.get(y_axis + 1).map(String::as_str), Some("points"));

    revert_through(&mut conn, PLOT_POINTS_MIGRATION);
    assert_eq!(
        raw_rows(&mut conn, UNPOINTED_ROWS),
        rows,
        "down keeps every plot"
    );
    assert_eq!(
        raw_rows(&mut conn, COMPONENT_ROWS),
        components,
        "down keeps every component"
    );
    assert_eq!(
        raw_rows(&mut conn, PLOT_INDEXES),
        indexes,
        "down keeps every index"
    );
    assert_eq!(
        raw_rows(&mut conn, UNPOINTED_SCHEMA),
        schema,
        "down keeps every other column and key"
    );
    assert_eq!(
        raw_rows(&mut conn, BROKEN_KEYS),
        Vec::<String>::new(),
        "down breaks no key"
    );

    apply_migration(&mut conn);
    assert_eq!(
        raw_rows(&mut conn, UNPOINTED_ROWS),
        rows,
        "up keeps every plot"
    );
    assert_eq!(
        raw_rows(&mut conn, COMPONENT_ROWS),
        components,
        "up keeps every component"
    );
    assert_eq!(
        raw_rows(&mut conn, PLOT_INDEXES),
        indexes,
        "up keeps every index"
    );
    assert_eq!(
        raw_rows(&mut conn, PLOT_TABLE),
        table,
        "up writes the same table"
    );
    assert_eq!(
        raw_rows(&mut conn, BROKEN_KEYS),
        Vec::<String>::new(),
        "up breaks no key"
    );
    assert_eq!(
        raw_rows(&mut conn, POINTS_ROWS),
        vec![format!("[{},0]", ids[0]), format!("[{},0]", ids[1])],
        "every pin draws Reports again"
    );
    drop(conn);
    assert_points(&f, &f.read(uuid_of(&reports)).await.0, None).await;
    assert_points(&f, &f.read(uuid_of(&median)).await.0, None).await;
}

/// Insert a measure named `name`, which is also its slug, into a project.
#[expect(clippy::expect_used, reason = "test helper inserting a measure")]
fn insert_measure(server: &TestServer, project_id: i32, name: &str) -> MeasureUuid {
    let measure = MeasureUuid::new();
    let now = base_timestamp();
    diesel::insert_into(schema::measure::table)
        .values((
            schema::measure::uuid.eq(&measure),
            schema::measure::project_id.eq(project_id),
            schema::measure::name.eq(name),
            schema::measure::slug.eq(name),
            schema::measure::units.eq("nanoseconds (ns)"),
            schema::measure::scale.eq("[]"),
            schema::measure::created.eq(&now),
            schema::measure::modified.eq(&now),
        ))
        .execute(&mut server.db_conn())
        .expect("Failed to insert a measure");
    measure
}

/// The formula that a plot's measure is.
fn plain(measure: MeasureUuid) -> Value {
    json!({ "expression": "m", "variables": { "m": { "measure": measure } } })
}

/// A formula over `t`, which reads `measure`.
fn over(expression: &str, measure: MeasureUuid) -> Value {
    json!({
        "expression": expression,
        "variables": { "t": { "measure": measure } },
        "units": "operations / second (ops/s)",
    })
}

/// The status, the code, and the message of a refusal.
fn refusal((status, body): &(StatusCode, String)) -> String {
    let error = parse(body);
    let field = |field: &str| {
        error
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    format!(
        "{} {}: {}",
        status.as_u16(),
        field("error_code"),
        // The last line links the code's docs page.
        field("message").lines().next().unwrap_or_default()
    )
}

// Kills: formulas that a create drops, reorders, or puts before the measures, a name that is
// not bound in the answer, a named metric or a named formula listed as a plain measure, and a
// create that still needs measures.
#[tokio::test]
async fn plot_formulas_round_trip() {
    let f = fixture("plotformulas").await;
    let time = f.measure("wall-time");
    let latency = f.dims.measure;
    let p99 =
        json!({ "expression": "t", "variables": { "t": { "measure": time, "metric": "p99" } } });
    let named = json!({
        "name": "Clock",
        "expression": "(t)",
        "variables": { "t": { "measure": latency } },
    });
    let rate = json!({ "name": "Rate", "expression": "1e9 / wall_time", "units": "ops" });
    let bound = json!({
        "name": "Rate",
        "expression": "1e9 / wall_time",
        "variables": { "wall_time": { "measure": time } },
        "units": "ops",
    });
    let plain_time = json!({ "expression": "wall_time" });
    let bound_time = json!({
        "expression": "wall_time",
        "variables": { "wall_time": { "measure": time } },
    });

    let both = f
        .create(&json!({ "formulas": [rate, p99, plain_time] }))
        .await;
    f.assert_formulas(
        &both,
        &json!([plain(latency), bound, p99, bound_time]),
        &[latency, time],
    )
    .await;

    let mut alone = f.new_plot(&json!({ "formulas": [named, rate] }));
    alone
        .as_object_mut()
        .expect("a plot")
        .remove("measures")
        .expect("the measures");
    let (status, body) = f.send(Method::POST, f.plots_url(), Some(&alone)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    f.assert_formulas(&parse(&body), &json!([named, bound]), &[])
        .await;
}

// Kills: a second formula that draws what one before it draws and is kept, or that wins over it,
// and a limit that counts them.
#[tokio::test]
async fn plot_formulas_collapse_before_they_are_counted() {
    let f = fixture("plotformulascollapse").await;
    let latency = f.dims.measure;
    let first = over("1 / t", latency);
    let mut second = over("(1 / (t))", latency);
    if let Some(second) = second.as_object_mut() {
        second.insert("name".to_owned(), json!("Second"));
    }
    let mut formulas = vec![first.clone(), second, plain(latency)];
    let mut kept = vec![plain(latency), first];
    for number in 2..8 {
        let formula = over(&format!("{number} / t"), latency);
        formulas.push(formula.clone());
        kept.push(formula);
    }
    let measures = vec![latency; 9];
    let eight = json!({ "measures": measures, "formulas": formulas });
    let plot = f.create(&eight).await;
    f.assert_formulas(&plot, &json!(kept), &[latency]).await;
    let other = uuid_of(&f.create(&json!({})).await);
    f.assert_formulas(&f.patch(other, &eight).await, &json!(kept), &[latency])
        .await;

    formulas.push(over("8 / t", latency));
    let nine = json!({ "measures": measures, "formulas": formulas });
    for answer in [f.try_create(&nine).await, f.try_patch(other, &nine).await] {
        assert_eq!(
            refusal(&answer),
            "400 plot_invalid: A plot may have at most 8 measures and formulas"
        );
    }
}

// Kills: a formula saved that cannot draw, on create or on patch, and a refusal with no code or
// one that does not say which formula and why.
#[tokio::test]
async fn plot_formulas_that_cannot_draw_are_refused() {
    let f = fixture("plotformulasrefused").await;
    let latency = f.dims.measure;
    let measures = (0..8)
        .map(|index| f.measure(&format!("measure-{index}")))
        .collect::<Vec<_>>();
    let sum = json!({
        "expression": "a + b + c + d + e + f + g + h",
        "variables": "abcdefgh"
            .chars()
            .map(String::from)
            .zip(measures.iter().map(|measure| json!({ "measure": measure })))
            .collect::<serde_json::Map<_, _>>(),
        "units": "x",
    });
    let t = json!({ "t": { "measure": latency } });
    let plot = f.create(&json!({})).await;
    for (view, expected) in [
        (
            json!({ "measures": [], "formulas": [] }),
            "400 plot_invalid: A plot must have at least one measure or formula",
        ),
        (
            json!({ "formulas": [over("1 / t", latency), { "expression": "1 / gone", "units": "x" }] }),
            "400 plot_invalid: Formula 2: gone is not bound",
        ),
        (
            json!({ "formulas": [{ "expression": "1 / t", "variables": t }] }),
            "400 plot_invalid: Formula 1: no units",
        ),
        (
            json!({ "formulas": [{ "expression": "1 + 2", "units": "x" }] }),
            "400 plot_invalid: Formula 1: no measure",
        ),
        (
            json!({ "formulas": [{ "expression": "t", "variables": t, "units": "seconds (s)" }], "measures": [] }),
            "400 plot_invalid: A formula that is only a measure has the units of that measure, `nanoseconds`",
        ),
        (
            json!({ "measures": [latency], "formulas": [sum] }),
            "400 plot_invalid: The formulas of a plot may read at most 8 measures",
        ),
    ] {
        for answer in [
            f.try_create(&view).await,
            f.try_patch(uuid_of(&plot), &view).await,
        ] {
            assert_eq!(refusal(&answer), expected, "{view}");
        }
    }
    for formula in [
        json!({ "expression": "log(t)", "variables": t, "units": "x" }),
        json!({ "expression": "t", "variables": { "t": { "measure": latency, "parameters": {} } } }),
    ] {
        let view = json!({ "formulas": [formula] });
        for answer in [
            f.try_create(&view).await,
            f.try_patch(uuid_of(&plot), &view).await,
        ] {
            assert_eq!(answer.0, StatusCode::BAD_REQUEST, "{view}: {}", answer.1);
        }
    }
    f.assert_formulas(&plot, &json!([plain(latency)]), &[latency])
        .await;
}

// Kills: `measures` alone that drops another formula, even for the measure it names, moves one
// when nothing changed, keeps the order that the plot had, or is refused on a plot with none, and
// `formulas` that keep what the plot had.
#[tokio::test]
async fn plot_measures_alone_replace_only_the_plain_measures() {
    let f = fixture("plotmeasuresalone").await;
    let latency = f.dims.measure;
    let time = f.measure("wall-time");
    let rate = over("1 / t", latency);
    let clock = json!({
        "name": "Clock",
        "expression": "t",
        "variables": { "t": { "measure": time } },
    });
    let bound = json!({ "expression": "t", "variables": { "t": { "measure": latency } } });
    let saved = json!([rate, bound, clock]);
    let plot = f
        .create(&json!({ "measures": [], "formulas": saved }))
        .await;
    let uuid = uuid_of(&plot);
    f.assert_formulas(&plot, &saved, &[latency]).await;

    let same = f
        .patch(
            uuid,
            &json!({ "measures": [latency], "title": "Round trip" }),
        )
        .await;
    assert_eq!(same.get("title"), Some(&json!("Round trip")));
    f.assert_formulas(&same, &saved, &[latency]).await;
    let same = f
        .patch(uuid, &json!({ "measures": vec![latency; 9] }))
        .await;
    f.assert_formulas(&same, &saved, &[latency]).await;

    let changed = f
        .patch(uuid, &json!({ "title": null, "measures": [time, latency] }))
        .await;
    f.assert_formulas(&changed, &json!([plain(latency), rate, clock]), &[latency])
        .await;

    let size = f.measure("size");
    for measures in [[latency, size], [size, latency]] {
        let ordered = f.patch(uuid, &json!({ "measures": measures })).await;
        let [first, second] = measures.map(plain);
        f.assert_formulas(&ordered, &json!([first, second, rate, clock]), &measures)
            .await;
    }

    let none = f.patch(uuid, &json!({ "measures": [] })).await;
    f.assert_formulas(&none, &json!([rate, clock]), &[]).await;
    let same = f.patch(uuid, &json!({ "measures": [] })).await;
    f.assert_formulas(&same, &json!([rate, clock]), &[]).await;

    let replaced = f
        .patch(
            uuid,
            &json!({ "measures": [time], "formulas": [over("2 / t", time)] }),
        )
        .await;
    f.assert_formulas(
        &replaced,
        &json!([plain(time), over("2 / t", time)]),
        &[time],
    )
    .await;
    let replaced = f.patch(uuid, &json!({ "formulas": [rate] })).await;
    f.assert_formulas(&replaced, &json!([rate]), &[]).await;
    let untouched = f.patch(uuid, &json!({ "window": 604_800 })).await;
    f.assert_formulas(&untouched, &json!([rate]), &[]).await;
}

// Kills: a list of measures that is worked through, however long it is, while no other request can
// write: a refusal that waits for the write lock answers 503.
#[tokio::test]
async fn plot_measures_past_the_cap_are_refused_before_the_write() {
    let f = fixture("plotmeasurescap").await;
    let plot = f.create(&json!({})).await;
    let measures = (0..9)
        .map(|index| f.measure(&format!("measure-{index}")))
        .collect::<Vec<_>>();

    let lock = f.server.hold_the_write_lock();
    let answer = f
        .try_patch(uuid_of(&plot), &json!({ "measures": measures }))
        .await;
    drop(lock);
    assert_eq!(
        refusal(&answer),
        "400 plot_invalid: A plot may have at most 8 measures and formulas"
    );
}

// Kills: a name bound on a patch to a parameter of no benchmark, or of the benchmarks that the
// same patch replaces.
#[tokio::test]
async fn plot_formulas_patch_binds_the_parameters_of_the_plots_benchmarks() {
    let f = fixture("plotformulasparameters").await;
    let sized = f.benchmark_with("sized", r#"{"input-size": 64}"#);
    let threaded = f.benchmark_with("threaded", r#"{"threads": 4}"#);
    let uuid = uuid_of(&f.create(&json!({ "benchmarks": [sized] })).await);
    let formulas = |name: &str| {
        json!([{
            "expression": format!("{name} / t"),
            "variables": { "t": { "measure": f.dims.measure } },
            "units": "x",
        }])
    };
    let binding = |plot: &Value, name: &str| {
        plot.pointer(&format!("/formulas/0/variables/{name}"))
            .cloned()
    };

    let kept = f
        .patch(uuid, &json!({ "formulas": formulas("input_size") }))
        .await;
    assert_eq!(
        binding(&kept, "input_size"),
        Some(json!({ "parameter": "input-size" })),
        "{kept}"
    );
    let moved = json!({ "benchmarks": [threaded], "formulas": formulas("input_size") });
    assert_eq!(
        refusal(&f.try_patch(uuid, &moved).await),
        "400 plot_invalid: Formula 1: input_size is not bound"
    );
    let moved = json!({ "benchmarks": [threaded], "formulas": formulas("threads") });
    let moved = f.patch(uuid, &moved).await;
    assert_eq!(
        binding(&moved, "threads"),
        Some(json!({ "parameter": "threads" })),
        "{moved}"
    );
}

// Kills: a measure of another project, or of none, saved on a plot; a plot whose measure is gone
// that cannot be saved again, or that loses its formula; a measure that is gone still listed;
// and a measure that is gone taken on a plot that never read it.
#[tokio::test]
async fn plot_formulas_read_only_measures_the_project_has_or_the_plot_had() {
    let f = fixture("plotformulasgone").await;
    let org = f.server.create_org(&f.user, "Other Org").await;
    let other = f.server.create_project(&f.user, &org, "Other").await;
    let other_id = get_project_id(&f.server, other.slug.as_ref());
    let theirs = insert_measure(&f.server, other_id, "theirs");
    let latency = f.dims.measure;
    let time = f.measure("wall-time");
    let plot = f
        .create(&json!({ "measures": [time, latency], "formulas": [over("1 / t", time)] }))
        .await;
    let uuid = uuid_of(&plot);

    for unknown in [theirs, MeasureUuid::new()] {
        for view in [
            json!({ "measures": [latency, unknown] }),
            json!({ "formulas": [plain(latency), over("1 / t", unknown)] }),
        ] {
            for answer in [f.try_create(&view).await, f.try_patch(uuid, &view).await] {
                assert!(
                    refusal(&answer).starts_with("404 measure_not_found: "),
                    "{view}: {}",
                    answer.1
                );
            }
        }
    }

    f.delete_measure(time);
    let saved = json!([plain(time), plain(latency), over("1 / t", time)]);
    f.assert_formulas(&f.read(uuid).await.0, &saved, &[latency])
        .await;
    let again = f
        .patch(uuid, &json!({ "window": 604_800, "formulas": saved }))
        .await;
    f.assert_formulas(&again, &saved, &[latency]).await;
    let again = f.patch(uuid, &json!({ "measures": [latency] })).await;
    f.assert_formulas(&again, &saved, &[latency]).await;
    let again = f.patch(uuid, &json!({ "measures": [latency, time] })).await;
    let reordered = json!([plain(latency), plain(time), over("1 / t", time)]);
    f.assert_formulas(&again, &reordered, &[latency]).await;

    let never = uuid_of(&f.create(&json!({})).await);
    for answer in [
        f.try_create(&json!({ "formulas": [over("1 / t", time)] }))
            .await,
        f.try_patch(never, &json!({ "formulas": [over("1 / t", time)] }))
            .await,
        f.try_patch(never, &json!({ "measures": [latency, time] }))
            .await,
    ] {
        assert!(
            refusal(&answer).starts_with("404 measure_not_found: "),
            "{}",
            answer.1
        );
    }
}

// Kills a read that validates a stored formula, which would fail every plot of the project.
#[tokio::test]
async fn plot_formulas_of_a_newer_server_fail_no_read() {
    let f = fixture("plotformulasnewer").await;
    let latency = f.dims.measure;
    let plot = f.create(&json!({})).await;
    let newer = json!([plain(latency), over("log2(t)", latency)]);
    diesel::update(schema::plot::table)
        .set(schema::plot::formulas.eq(newer.to_string()))
        .execute(&mut f.server.db_conn())
        .expect("Failed to store a newer formula");
    f.assert_formulas(&f.read(uuid_of(&plot)).await.0, &newer, &[latency])
        .await;
}

/// One row per plot: its formulas as stored.
const FORMULA_ROWS: &str = "SELECT formulas AS row FROM plot ORDER BY id";
/// One row per measure of a plot, in their order.
const MEASURE_ROWS: &str = "SELECT json_array(plot_id, measure.uuid, rank) AS row FROM plot_measure
    JOIN measure ON measure.id = measure_id ORDER BY plot_id, rank";
/// The table `plot_measure` and its index, as written.
const MEASURE_TABLE: &str = "SELECT sql AS row FROM sqlite_master WHERE tbl_name = 'plot_measure' AND sql IS NOT NULL ORDER BY name";

/// What [`MEASURE_TABLE`] reads where plots have measures.
const MEASURE_TABLES: [&str; 2] = [
    "CREATE INDEX index_plot_measure_measure ON plot_measure(measure_id)",
    "CREATE TABLE plot_measure (
    plot_id INTEGER NOT NULL,
    measure_id INTEGER NOT NULL,
    rank BIGINT NOT NULL,
    FOREIGN KEY (plot_id) REFERENCES plot (id) ON DELETE CASCADE,
    FOREIGN KEY (measure_id) REFERENCES measure (id) ON DELETE CASCADE,
    PRIMARY KEY (plot_id, measure_id)
)",
];

// Kills: an up that loses a measure of a plot or their order, writes another formula than a new
// plot does, or leaves a plot with no measures without a list; a down that keeps another formula
// as a measure, trips on a measure that is there twice or is gone, or spaces the ranks unlike a
// new plot; and either that changes the rest of a plot, or leaves its tables other than they were.
#[tokio::test(flavor = "multi_thread")]
async fn plot_formulas_migration_down_and_up_keeps_every_measure() {
    let f = fixture("plotformulasmigration").await;
    let latency = f.dims.measure;
    let time = f.measure("wall-time");
    let gone = f.measure("gone");
    let spaces = ('\0'..=char::MAX)
        .filter(|character| character.is_whitespace())
        .collect::<String>();
    let deleted = uuid_of(&f.create(&json!({})).await);
    let two = f.create(&json!({ "measures": [time, latency] })).await;
    let (status, body) = f.send(Method::DELETE, f.plot_url(deleted), None).await;
    assert!(status.is_success(), "{body}");
    let mixed = f
        .create(&json!({
            "measures": [],
            "points": "median",
            "metrics": ["value"],
            "formulas": [
                over("1 / t", latency),
                { "expression": "( (t) )", "variables": { "t": { "measure": time, "metric": "p99" } } },
                plain(gone),
                { "expression": format!("(({spaces}t))"), "variables": { "t": { "measure": latency } } },
                { "name": "Time", "expression": "t", "variables": { "t": { "measure": time } } },
            ],
        }))
        .await;
    let derived = f
        .create(&json!({ "measures": [], "formulas": [over("1 / t", latency)] }))
        .await;
    f.delete_measure(gone);

    let mut conn = f.server.db_conn();
    let ids = raw_rows(
        &mut conn,
        "SELECT CAST(id AS TEXT) AS row FROM plot ORDER BY id",
    );
    let [two_id, mixed_id, _] = &ids[..] else {
        panic!("3 plots: {ids:?}");
    };
    let rows = raw_rows(&mut conn, UNPOINTED_ROWS);
    let points = raw_rows(&mut conn, POINTS_ROWS);
    let components = raw_rows(&mut conn, COMPONENT_ROWS);
    let indexes = raw_rows(&mut conn, PLOT_INDEXES);
    let table = raw_rows(&mut conn, PLOT_TABLE);
    let columns = raw_rows(&mut conn, PLOT_COLUMNS);
    let place = columns
        .iter()
        .position(|column| column == "formulas")
        .expect("the formulas");
    assert_eq!(
        columns[place - 1..=place + 1],
        ["parameters", "formulas", "metrics"]
    );
    let kept = |conn: &mut DbConnection, way: &str| {
        assert_eq!(raw_rows(conn, UNPOINTED_ROWS), rows, "{way} keeps a plot");
        assert_eq!(raw_rows(conn, POINTS_ROWS), points, "{way} keeps Points");
        assert_eq!(raw_rows(conn, COMPONENT_ROWS), components, "{way}");
        assert_eq!(raw_rows(conn, PLOT_INDEXES), indexes, "{way}");
        assert_eq!(raw_rows(conn, BROKEN_KEYS), Vec::<String>::new(), "{way}");
    };

    revert_through(&mut conn, PLOT_FORMULAS_MIGRATION);
    kept(&mut conn, "down");
    let third = 3_074_457_345_618_258_602i64;
    let measures = vec![
        format!(r#"[{two_id},"{time}",{third}]"#),
        format!(r#"[{two_id},"{latency}",{}]"#, third * 2),
        format!(r#"[{mixed_id},"{time}",{third}]"#),
        format!(r#"[{mixed_id},"{latency}",{}]"#, third * 2),
    ];
    assert_eq!(raw_rows(&mut conn, MEASURE_ROWS), measures);
    assert_eq!(raw_rows(&mut conn, MEASURE_TABLE), MEASURE_TABLES);
    // Ranks may be against the order of the rows.
    conn.batch_execute(&format!(
        "UPDATE plot_measure SET rank = -rank WHERE plot_id = {mixed_id}"
    ))
    .expect("Failed to turn the measures around");

    apply_migration(&mut conn);
    kept(&mut conn, "up");
    assert_eq!(raw_rows(&mut conn, PLOT_TABLE), table, "up");
    assert_eq!(
        raw_rows(&mut conn, FORMULA_ROWS),
        [
            json!([plain(time), plain(latency)]).to_string(),
            json!([plain(latency), plain(time)]).to_string(),
            "[]".to_owned(),
        ]
    );
    assert_eq!(raw_rows(&mut conn, MEASURE_TABLE), Vec::<String>::new());
    drop(conn);

    let read = f.read(uuid_of(&two)).await.0;
    assert_eq!(read, two, "a plot of measures reads as it did");
    f.assert_formulas(
        &f.read(uuid_of(&mixed)).await.0,
        &json!([plain(latency), plain(time)]),
        &[latency, time],
    )
    .await;
    f.assert_formulas(&f.read(uuid_of(&derived)).await.0, &json!([]), &[])
        .await;
}
