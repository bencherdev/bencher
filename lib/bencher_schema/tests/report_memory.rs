#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! The memory that a report takes follows its limits: its results take what it stores, not how much
//! its payloads hold, and the histories of its lines take what its checks may compare, also while they
//! are read.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
};

use bencher_json::{
    BmfVersion, DateTime, MetricName, ModelTest, ReportUuid, SampleSize, ThresholdUuid,
    project::report::{Adapter, Iteration, JsonFold, JsonReportSettings, MAX_CHECK_RESULTS},
};
use bencher_schema::{
    model::project::{
        ProjectId,
        report::{
            QueryReport,
            results::{
                ReportBmfVersion,
                detector::{Detector, Threshold, ThresholdModel, data::Histories},
                held::{HeldResults, ReportLimits},
                reader::ResultsReader,
            },
            warning::ReportWarnings,
        },
        threshold::model::ModelId,
    },
    run_migrations, schema,
};
use diesel::{
    Connection as _, IntoSql as _, Queryable, RunQueryDsl as _, SqliteConnection,
    connection::SimpleConnection as _, sql_types::Integer, sqlite::Sqlite,
};

static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST_HELD: AtomicUsize = AtomicUsize::new(0);

/// The system's allocator, counting the bytes that all threads hold, since the blocking pool reads
/// the results.
struct Counting;

#[expect(unsafe_code, reason = "an allocator is unsafe to implement")]
// SAFETY: every call goes to the system's allocator as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        MOST_HELD.fetch_max(held, Ordering::Relaxed);
        // SAFETY: the caller keeps the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller keeps the contract of `dealloc`, and `ptr` is from `System`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// A report with many times what it stores is read in less memory than its payloads take, whichever
/// of its limits it passes, and also when it folds.
///
/// Kills: payloads that are copied or read all at once, results that are held until the last
/// payload is read, and a limit that is not kept while they are read.
#[tokio::test]
async fn a_report_is_read_in_less_memory_than_its_payloads() {
    let benchmarks: Vec<_> = (0..64)
        .map(|benchmark| format!(r#""bench-{benchmark}":{{"latency":{{"value":1}}}}"#))
        .collect();
    let payload = format!("{{{}}}", benchmarks.join(","));
    let iterations = vec![vec![payload.as_str()]; 1 << 11];
    let payloads = payload.len() * iterations.len();

    let few_iterations = ReportLimits {
        iterations: 8,
        ..ReportLimits::MAX
    };
    let few_rows = ReportLimits {
        rows: 512,
        ..ReportLimits::MAX
    };
    for (limits, fold) in [
        (few_iterations, None),
        (few_rows, None),
        (few_rows, Some(JsonFold::Max)),
    ] {
        let settings = JsonReportSettings::default();
        let version = ReportBmfVersion::new(None, BmfVersion::V0);
        let warnings = &mut ReportWarnings::default();
        let mut reader = ResultsReader::new(Adapter::JsonV0, &settings, version, warnings);
        let held = HeldResults::new(limits, fold, BmfVersion::V0);

        let before = HELD.load(Ordering::Relaxed);
        MOST_HELD.store(before, Ordering::Relaxed);
        let held = reader.read_all(&iterations, held).await.unwrap();
        let most = MOST_HELD.load(Ordering::Relaxed) - before;

        let case = format!("{limits:?} {fold:?}");
        assert!(most < payloads, "{most} of {payloads} bytes: {case}");
        assert!(!held.finish().0.is_empty(), "{case}");
    }
}

/// Each value that a report's checks may compare takes at most 16 bytes, also when every result has
/// the version and the start time of the report, so that the history keeps what orders them, and
/// also once the report's own results join them.
///
/// Kills: a history that keeps the rows as they are read, or room for more of them, one that makes
/// room for many results when it takes 1 more, and a limit that lets a report hold more than its
/// checks may compare.
#[test]
fn the_histories_of_a_report_take_16_bytes_for_each_value() {
    const LINES: i32 = 16;
    // Fewer than a check compares with, so that a line grows with the report's own result.
    const RESULTS: usize = MAX_CHECK_RESULTS.div_euclid(2);
    let most_comparisons = RESULTS * usize::try_from(LINES).unwrap();
    let mut conn = tied_reports(LINES + 1, RESULTS);
    let report = schema::report::table
        .first::<QueryReport>(&mut conn)
        .unwrap();
    let detector = detector(&mut conn, &report, None);
    let log = slog::Logger::root(slog::Discard, slog::o!());

    let mut histories = Histories::new(&report, DateTime::TEST, most_comparisons);
    let before = HELD.load(Ordering::Relaxed);
    for line in 1..=LINES + 1 {
        let variant_id = id(&mut conn, line);
        let history = histories
            .next_check(&log, &mut conn, &detector, variant_id)
            .unwrap();
        let compared = history.map(|history| {
            let compared = history.results().data.len();
            history.add(Iteration::default(), 1.0);
            compared
        });
        assert_eq!(compared, (line <= LINES).then_some(RESULTS));
    }
    let held = HELD.load(Ordering::Relaxed) - before;

    // Besides the values, a line takes its entry and 1 own result, and the connection caches the
    // statement.
    let most = 16 * most_comparisons + (1 << 14);
    assert!(held <= most, "{held} bytes are held, not {most}");
}

/// The history of a line is read in the memory of twice the results that a check compares with, also
/// when a version has many more, which all tie.
///
/// Kills: a read that holds all results of a version before it chooses the newest.
#[test]
fn a_history_is_read_in_memory_for_twice_its_results() {
    const COMPARED: u32 = 1 << 8;
    let results = 1 << 14;
    let mut conn = tied_reports(1, results);
    let report = schema::report::table
        .first::<QueryReport>(&mut conn)
        .unwrap();
    let max_sample_size = SampleSize::try_from(COMPARED).unwrap();
    let detector = detector(&mut conn, &report, Some(max_sample_size));
    let log = slog::Logger::root(slog::Discard, slog::o!());
    let variant_id = id(&mut conn, 1);

    let mut histories = Histories::new(&report, DateTime::TEST, usize::MAX);
    let before = HELD.load(Ordering::Relaxed);
    MOST_HELD.store(before, Ordering::Relaxed);
    let history = histories
        .next_check(&log, &mut conn, &detector, variant_id)
        .unwrap();
    let compared = history.map(|history| history.results().data.len());
    let most = MOST_HELD.load(Ordering::Relaxed) - before;

    let expected = usize::try_from(COMPARED).unwrap();
    assert_eq!(compared, Some(expected));
    // A result is read with what orders it, in 32 bytes, and the connection caches the statements.
    let limit = 2 * expected * 32 + (1 << 14);
    assert!(most <= limit, "{most} bytes were held, not {limit}");
}

/// A threshold on the first measure of the report.
fn detector(
    conn: &mut SqliteConnection,
    report: &QueryReport,
    max_sample_size: Option<SampleSize>,
) -> Detector {
    Detector {
        head_id: report.head_id,
        testbed_id: report.testbed_id,
        spec_id: None,
        measure_id: id(conn, 1),
        threshold: Threshold {
            id: id(conn, 1),
            uuid: ThresholdUuid::default(),
            project_id: ProjectId::default(),
            parameters: None,
            metric: MetricName::value(),
            model: ThresholdModel {
                id: ModelId::default(),
                test: ModelTest::Iqr,
                min_sample_size: None,
                max_sample_size,
                window: None,
                lower_boundary: None,
                upper_boundary: None,
            },
        },
        family: None,
    }
}

/// A database with a report to check and `others` more, each of these with 1 result on every line,
/// and all with 1 version and 1 start time.
fn tied_reports(lines: i32, others: usize) -> SqliteConnection {
    let mut conn = SqliteConnection::establish(":memory:").expect("Failed to open a database");
    run_migrations(&mut conn).expect("Failed to run the migrations");
    let uuid = ReportUuid::new();
    let now = DateTime::TEST.timestamp();
    // The first report is the one under check.
    let reports = others + 1;
    conn.batch_execute(&format!(
        "PRAGMA foreign_keys = OFF;
        INSERT INTO head_version (head_id, version_id) VALUES (1, 1);
        WITH RECURSIVE number (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM number WHERE n < {reports})
        INSERT INTO report (uuid, project_id, head_id, version_id, testbed_id, adapter, start_time, end_time, created)
        SELECT iif(n = 1, '{uuid}', n), 1, 1, 1, 1, 0, {now}, {now}, {now} FROM number;
        WITH RECURSIVE line (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM line WHERE n < {lines})
        INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
        SELECT report.id || '-' || line.n, report.id, 0, 1, line.n
        FROM report CROSS JOIN line WHERE report.id > 1;
        INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
        SELECT id, id, 1, 'value', id FROM report_benchmark;"
    ))
    .expect("Failed to add the reports");
    conn
}

fn id<I>(conn: &mut SqliteConnection, id: i32) -> I
where
    I: Queryable<Integer, Sqlite> + 'static,
{
    diesel::select(id.into_sql::<Integer>())
        .get_result(conn)
        .expect("Failed to make an ID")
}
