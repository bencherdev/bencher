use std::{
    cmp::Reverse,
    collections::{HashMap, hash_map::Entry},
};

use bencher_boundary::MetricsData;
use bencher_json::{DateTime, MetricName, Window, project::report::Iteration};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, QueryResult, RunQueryDsl,
    connection::DefaultLoadingMode,
    query_builder::{AstPass, Query, QueryFragment, QueryId},
    sql_types::{BigInt, Double, Integer, Nullable, Text},
    sqlite::Sqlite,
};
use dropshot::HttpError;
use slog::{Logger, warn};

use super::Detector;
use crate::{
    context::DbConnection,
    error::{ErrorCode, api_error},
    model::{
        project::{
            branch::{head::HeadId, version::VersionId},
            measure::MeasureId,
            report::{QueryReport, ReportId, whole_report},
            testbed::TestbedId,
            threshold::ThresholdId,
            variant::VariantId,
        },
        spec::SpecId,
    },
    schema,
};

/// The most reports that a read walks without a look at how many results its line has.
const FIRST_WALK: usize = 1 << 7;

/// The most reports that a read walks for each result that its line has.
const REPORTS_PER_RESULT: usize = 1 << 2;

/// The results wanted for each spare report that a read plans to walk, as a line misses from some.
const RESULTS_PER_SPARE_REPORT: usize = 1 << 3;

/// The most results that a read of the branch wants for SQLite to be the one that orders them.
const ORDERED_BY_SQLITE: usize = 1 << 7;

/// The most results that a read holds for each one that it wants, when it orders them itself.
const HELD_PER_RESULT: usize = 1 << 1;

/// The history of each line that a report checks, which it reads once for each threshold.
///
/// The results of other reports count as they are at that read, so all iterations of the report are
/// compared with 1 state of them. Its own results join them here, once each is checked.
#[derive(Debug)]
pub struct Histories {
    report: OwnReport,
    /// How many more values the checks may compare, or `None` once one did not fit.
    left: Option<usize>,
    walk: Walk,
    lines: HashMap<(ThresholdId, VariantId), History>,
}

impl Histories {
    pub fn new(report: &QueryReport, now: DateTime, most_comparisons: usize) -> Self {
        Self {
            report: OwnReport {
                id: report.id,
                version_id: report.version_id,
                start_time: report.start_time.timestamp(),
                now: now.timestamp(),
            },
            left: Some(most_comparisons),
            walk: Walk::default(),
            lines: HashMap::new(),
        }
    }

    /// The history that the next check compares with, or `None` when the report skips the check: the
    /// first one with more values than the report may still compare, and each one after it.
    pub fn next_check(
        &mut self,
        log: &Logger,
        conn: &mut DbConnection,
        detector: &Detector,
        variant_id: VariantId,
    ) -> Result<Option<&mut History>, HttpError> {
        let Some(left) = self.left else {
            return Ok(None);
        };
        let history = match self.lines.entry((detector.threshold.id, variant_id)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(History::read(
                log,
                conn,
                self.report,
                &mut self.walk,
                left,
                detector,
                variant_id,
            )?),
        };
        self.left = left.checked_sub(history.results.data.len());
        if self.left.is_none() {
            warn!(
                log,
                "Skipped the checks of report ({}) that are past its limit of comparisons",
                self.report.id
            );
        }
        Ok(self.left.map(|_left| history))
    }
}

/// The report under check, by what orders its results among those of other reports.
#[derive(Debug, Clone, Copy)]
struct OwnReport {
    id: ReportId,
    version_id: VersionId,
    start_time: i64,
    /// When it is checked, which is where the window of each model ends.
    now: i64,
}

/// The newest results of a line, which a threshold compares the next one with.
#[derive(Debug)]
pub struct History {
    results: MetricsData,
    limit: usize,
    /// Where the report's own results go, or `None` when the window of the model leaves them out.
    place: Option<Place>,
    /// Whether the report under check has added a result, also one that the window leaves out.
    #[cfg(feature = "plus")]
    has_own: bool,
}

impl History {
    fn read(
        log: &Logger,
        conn: &mut DbConnection,
        report: OwnReport,
        walk: &mut Walk,
        left: usize,
        detector: &Detector,
        variant_id: VariantId,
    ) -> Result<Self, HttpError> {
        let model = &detector.threshold.model;
        let start_time = model
            .window
            .and_then(|window| window_start(log, report.now, window));
        let limit = model.history_limit();
        let rows = HistoryQuery {
            report_id: report.id,
            head_id: detector.head_id,
            testbed_id: detector.testbed_id,
            variant_id,
            measure_id: detector.measure_id,
            metric_name: detector.threshold.metric.clone(),
            spec_id: detector.spec_id,
            start_time,
            // 1 more than may still be compared, which tells a history that does not fit.
            limit: limit.min(left.saturating_add(1)),
        }
        .read(conn, walk)
        .map_err(|e| api_error(ErrorCode::HistoryUnavailable, e))?;

        Ok(Self {
            results: MetricsData {
                data: rows.iter().map(|row| row.value).collect(),
            },
            limit,
            place: start_time
                .is_none_or(|start_time| report.start_time >= start_time)
                .then(|| Place::new(report, &rows)),
            #[cfg(feature = "plus")]
            has_own: false,
        })
    }

    pub fn results(&self) -> &MetricsData {
        &self.results
    }

    /// Whether the report under check has checked this line before.
    #[cfg(feature = "plus")]
    pub fn has_own(&self) -> bool {
        self.has_own
    }

    /// Add the report's own result of an iteration, which is later than each that it added before.
    pub fn add(&mut self, iteration: Iteration, value: f64) {
        let Self {
            results: MetricsData { data },
            limit,
            place,
            #[cfg(feature = "plus")]
            has_own,
        } = self;
        #[cfg(feature = "plus")]
        {
            *has_own = true;
        }
        if let Some(index) = place.as_ref().map(|place| place.of(iteration))
            && index < *limit
        {
            data.truncate(*limit - 1);
            // Without this, `insert` doubles the room of the history.
            data.reserve_exact(1);
            data.insert(index, value);
        }
    }
}

/// When the window of a model starts.
fn window_start(log: &Logger, now: i64, window: Window) -> Option<i64> {
    let start_time = now.checked_sub(window.into());
    if start_time.is_none() {
        debug_assert!(false, "window > i64::MIN");
        warn!(
            log,
            "Window is too large, ignoring. But this should never happen: window {window} > i64::MIN for now {now}"
        );
    }
    start_time
}

/// Where the results of the report under check go among those of other reports.
#[derive(Debug)]
struct Place {
    report_id: ReportId,
    /// How many results come first for their version and start time.
    newer: usize,
    /// The iteration and the report of each result with the version and start time of the report
    /// under check, in order.
    tied: Box<[(u32, Reverse<ReportId>)]>,
}

impl Place {
    fn new(report: OwnReport, rows: &[HistoryRow]) -> Self {
        let own = (report.version_id, report.start_time);
        let newer = rows.partition_point(|row| (row.version_id, row.start_time) > own);
        let tied = rows
            .iter()
            .skip(newer)
            .take_while(|row| (row.version_id, row.start_time) == own)
            .map(|row| (row.iteration.0, Reverse(row.report_id)))
            .collect();
        Self {
            report_id: report.id,
            newer,
            tied,
        }
    }

    /// The index of an iteration that is later than each one added before.
    fn of(&self, iteration: Iteration) -> usize {
        let own = (iteration.0, Reverse(self.report_id));
        self.newer + self.tied.partition_point(|&other| other > own)
    }
}

/// A result of another report, with what orders it.
#[derive(diesel::Queryable)]
struct HistoryRow {
    value: f64,
    version_id: VersionId,
    start_time: i64,
    iteration: Iteration,
    report_id: ReportId,
}

/// The results of a line in every whole report but `report_id`, newest first.
struct HistoryQuery {
    report_id: ReportId,
    head_id: HeadId,
    testbed_id: TestbedId,
    variant_id: VariantId,
    measure_id: MeasureId,
    metric_name: MetricName,
    spec_id: Option<SpecId>,
    start_time: Option<i64>,
    limit: usize,
}

impl HistoryQuery {
    /// Walk the branch from its newest version for as long as the line has enough results for that,
    /// and otherwise read these instead. So a read costs in proportion to the reports of the branch
    /// or to the results of the line, whichever are fewer.
    ///
    /// The first read of a report also counts what it plans to walk. The limit can be another one for
    /// each read, so all whose limits round up to the same power of 2 share the count.
    fn read(&self, conn: &mut DbConnection, walk: &mut Walk) -> QueryResult<Vec<HistoryRow>> {
        let mut rows = Vec::new();
        let mut newest = None;
        let mut walked = 0;
        let planned = self.limit.next_power_of_two();
        let mut next = FIRST_WALK.max(planned + planned.div_euclid(RESULTS_PER_SPARE_REPORT));
        loop {
            let Stretch { reports, after } =
                walk.stretch(conn, self.head_id, self.testbed_id, newest, next)?;
            walked += reports;
            let few = walked.div_euclid(REPORTS_PER_RESULT);
            if walked > FIRST_WALK && !self.line_has_more(conn, few)? {
                return self.newest_of(conn, Start::Line, self.limit);
            }

            let start = Start::Branch { newest, after };
            rows.extend(self.newest_of(conn, start, self.limit - rows.len())?);
            if after.is_none() || rows.len() == self.limit {
                return Ok(rows);
            }
            newest = after;
            next = walked;
        }
    }

    /// Whether the line has more results than this, on all branches and testbeds together.
    fn line_has_more(&self, conn: &mut DbConnection, results: usize) -> QueryResult<bool> {
        schema::report_benchmark::table
            .filter(schema::report_benchmark::variant_id.eq(self.variant_id))
            // The newest are on the pages that the history is read from next.
            .order(schema::report_benchmark::report_id.desc())
            .select(schema::report_benchmark::report_id)
            .offset(to_i64(results))
            .first::<ReportId>(conn)
            .optional()
            .map(|report_id| report_id.is_some())
    }

    /// The newest results among those that a statement finds, in order.
    fn newest_of(
        &self,
        conn: &mut DbConnection,
        start: Start,
        limit: usize,
    ) -> QueryResult<Vec<HistoryRow>> {
        // SQLite drops early what is too old, but sorts each version on its own, which costs more than
        // 1 sort of them all.
        if limit > ORDERED_BY_SQLITE
            && matches!(start, Start::Branch { .. })
            && let Some(rows) = self.newest_by_version(conn, start, limit)?
        {
            return Ok(rows);
        }
        let statement = HistoryStatement {
            query: self,
            start,
            limit: Some(to_i64(limit)),
        };
        statement.load(conn)
    }

    /// The newest results of a walk, or `None` when their versions have more than a read may hold.
    fn newest_by_version(
        &self,
        conn: &mut DbConnection,
        start: Start,
        limit: usize,
    ) -> QueryResult<Option<Vec<HistoryRow>>> {
        let mut rows: Vec<HistoryRow> = Vec::new();
        let statement = HistoryStatement {
            query: self,
            start,
            limit: None,
        };
        for row in statement.load_iter::<HistoryRow, DefaultLoadingMode>(conn)? {
            let row = row?;
            if rows.len() >= limit {
                if rows
                    .last()
                    .is_none_or(|last| last.version_id > row.version_id)
                {
                    break;
                }
                if rows.len() >= limit.saturating_mul(HELD_PER_RESULT) {
                    return Ok(None);
                }
            }
            rows.push(row);
        }
        rows.sort_unstable_by_key(|row| {
            let newest = (row.version_id, row.start_time, row.iteration.0);
            (Reverse(newest), row.report_id)
        });
        rows.truncate(limit);
        Ok(Some(rows))
    }
}

/// How the reads of a report walk its branch: each stretch by the version it starts at, or `None` for
/// the newest, and by how many reports it may have.
#[derive(Debug, Default)]
struct Walk {
    stretches: HashMap<(Option<VersionId>, usize), Stretch>,
}

/// Versions of a branch that follow each other, with all of their reports on the testbed.
#[derive(Debug, Clone, Copy)]
struct Stretch {
    /// How many reports are walked, where a version without one counts as 1.
    reports: usize,
    /// The first version that is too much, or `None` at the end of the branch.
    after: Option<VersionId>,
}

impl Walk {
    fn stretch(
        &mut self,
        conn: &mut DbConnection,
        head_id: HeadId,
        testbed_id: TestbedId,
        newest: Option<VersionId>,
        most: usize,
    ) -> QueryResult<Stretch> {
        #[derive(diesel::QueryableByName)]
        struct Row {
            #[diesel(sql_type = BigInt)]
            reports: i64,
            #[diesel(sql_type = Nullable<Integer>)]
            oldest: Option<VersionId>,
        }

        let entry = match self.stretches.entry((newest, most)) {
            Entry::Occupied(entry) => return Ok(*entry.get()),
            Entry::Vacant(entry) => entry,
        };
        let Row { reports, oldest } = diesel::sql_query(
            "SELECT count(*) AS reports, min(version_id) AS oldest FROM ( \
                SELECT head_version.version_id FROM head_version \
                LEFT JOIN report ON report.version_id = head_version.version_id \
                    AND report.testbed_id = ? \
                WHERE head_version.head_id = ? AND head_version.version_id <= coalesce(?, ?) \
                ORDER BY head_version.version_id DESC LIMIT ? \
            )",
        )
        .bind::<Integer, _>(testbed_id)
        .bind::<Integer, _>(head_id)
        .bind::<Nullable<Integer>, _>(newest)
        .bind::<Integer, _>(i32::MAX)
        .bind::<BigInt, _>(to_i64(most.saturating_add(1)))
        .get_result(conn)?;
        let reports = usize::try_from(reports).unwrap_or(usize::MAX);
        Ok(*entry.insert(Stretch {
            reports: reports.min(most),
            after: oldest.filter(|_| reports > most),
        }))
    }
}

fn to_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// 1 statement of a read.
struct HistoryStatement<'q> {
    query: &'q HistoryQuery,
    start: Start,
    /// How many of the newest results it gives, in order, or `None` for all of them by version only.
    limit: Option<i64>,
}

/// Where a statement starts, which decides what it costs.
#[derive(Debug, Clone, Copy)]
enum Start {
    /// At the versions of the branch, from `newest` as far as `after`, which is left out.
    Branch {
        newest: Option<VersionId>,
        after: Option<VersionId>,
    },
    /// At all results of the line.
    Line,
}

impl Query for HistoryStatement<'_> {
    type SqlType = (Double, Integer, BigInt, Integer, Integer);
}

impl QueryId for HistoryStatement<'_> {
    type QueryId = ();
    // The optional filters change the SQL, so the prepared statement cache has to key
    // on the text it builds rather than on this type.
    const HAS_STATIC_QUERY_ID: bool = false;
}

impl<Conn> RunQueryDsl<Conn> for HistoryStatement<'_> {}

impl QueryFragment<Sqlite> for HistoryStatement<'_> {
    fn walk_ast<'b>(&'b self, mut pass: AstPass<'_, 'b, Sqlite>) -> QueryResult<()> {
        let Self {
            query,
            start,
            limit,
        } = self;
        let HistoryQuery {
            report_id,
            head_id,
            testbed_id,
            variant_id,
            measure_id,
            metric_name,
            spec_id,
            start_time,
            limit: _,
        } = query;
        pass.push_sql(
            "SELECT metric.value, head_version.version_id, report.start_time, report_benchmark.iteration, report.id \
             FROM ",
        );
        pass.push_sql(match start {
            Start::Branch { .. } => {
                "head_version \
                 CROSS JOIN report \
                 CROSS JOIN report_benchmark INDEXED BY index_report_benchmark_variant_report"
            },
            Start::Line => {
                "report_benchmark INDEXED BY index_report_benchmark_variant_report \
                 CROSS JOIN report \
                 CROSS JOIN head_version"
            },
        });
        pass.push_sql(" CROSS JOIN metric WHERE head_version.head_id = ");
        pass.push_bind_param::<Integer, _>(head_id)?;
        pass.push_sql(" AND report.testbed_id = ");
        pass.push_bind_param::<Integer, _>(testbed_id)?;
        pass.push_sql(" AND report_benchmark.variant_id = ");
        pass.push_bind_param::<Integer, _>(variant_id)?;
        pass.push_sql(" AND metric.measure_id = ");
        pass.push_bind_param::<Integer, _>(measure_id)?;
        pass.push_sql(" AND metric.name = ");
        pass.push_bind_param::<Text, _>(metric_name)?;
        pass.push_sql(
            " AND report.version_id = head_version.version_id \
             AND report_benchmark.report_id = report.id \
             AND metric.report_benchmark_id = report_benchmark.id",
        );
        if let Some(spec_id) = spec_id {
            pass.push_sql(" AND report.spec_id = ");
            pass.push_bind_param::<Integer, _>(spec_id)?;
        }
        if let Some(start_time) = start_time {
            pass.push_sql(" AND report.start_time >= ");
            pass.push_bind_param::<BigInt, _>(start_time)?;
        }
        if let Start::Branch { newest, after } = start {
            if let Some(newest) = newest {
                pass.push_sql(" AND head_version.version_id <= ");
                pass.push_bind_param::<Integer, _>(newest)?;
            }
            if let Some(after) = after {
                pass.push_sql(" AND head_version.version_id > ");
                pass.push_bind_param::<Integer, _>(after)?;
            }
        }
        pass.push_sql(" AND report.id <> ");
        pass.push_bind_param::<Integer, _>(report_id)?;
        pass.push_sql(" AND ");
        pass.push_sql(&whole_report("report.id"));
        pass.push_sql(" ORDER BY head_version.version_id DESC");
        if let Some(limit) = limit {
            // Results that tie on all 3 come in the order of their reports, as SQLite walks them. With
            // a 4th term for that, it would sort the whole history, and not stop at the limit.
            pass.push_sql(", report.start_time DESC, report_benchmark.iteration DESC LIMIT ");
            pass.push_bind_param::<BigInt, _>(limit)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cmp::Reverse,
        num::NonZeroU32,
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
    };

    use bencher_json::{
        DateTime, MetricName, ModelTest, ParameterSet, SampleSize, ThresholdUuid, Window,
        project::report::Iteration,
    };
    use diesel::{
        ExpressionMethods as _, IntoSql as _, QueryDsl as _, RunQueryDsl as _, SqliteConnection,
        connection::SimpleConnection as _,
        sql_types::{BigInt, Double, Integer, Nullable},
        sqlite::ProgressDecision,
    };
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{Histories, History};
    use crate::{
        model::{
            project::{
                ProjectId,
                benchmark::BenchmarkId,
                branch::{head::HeadId, version::VersionId},
                measure::MeasureId,
                report::{
                    QueryReport, ReportId,
                    results::detector::{
                        Detector,
                        threshold::{Threshold, ThresholdModel},
                    },
                },
                testbed::TestbedId,
                threshold::{ThresholdId, model::ModelId},
                variant::VariantId,
            },
            spec::SpecId,
        },
        schema,
        test_util::{
            CreateSpecArgs, create_base_entities, create_benchmark, create_branch_with_head,
            create_head_version, create_measure, create_metric, create_named_metric, create_report,
            create_report_benchmark, create_report_benchmark_for_variant, create_spec,
            create_testbed, create_variant, create_version, get_empty_variant, get_head_versions,
            set_report_spec, setup_test_db,
        },
    };

    const NOW: i64 = 4_000_000_000;
    const DAY: u32 = 86_400;
    /// The second where the window of a day starts.
    const DAY_START: i64 = NOW - 86_400;

    struct Fixture {
        conn: SqliteConnection,
        project: ProjectId,
        /// A report with no metric on the line, which each history checks but a job report's own.
        checked: ReportId,
        main_head: HeadId,
        feature_head: HeadId,
        testbed: TestbedId,
        other_testbed: TestbedId,
        benchmark: BenchmarkId,
        variant: VariantId,
        measure: MeasureId,
        spec: SpecId,
    }

    fn uuid(n: u32) -> String {
        format!("00000000-0000-0000-0000-{n:012}")
    }

    struct Seed<'a> {
        conn: &'a mut SqliteConnection,
        project_id: ProjectId,
        next: u32,
    }

    impl Seed<'_> {
        fn uuid(&mut self) -> String {
            self.next += 1;
            uuid(self.next)
        }

        fn report(
            &mut self,
            head_id: HeadId,
            version_id: VersionId,
            testbed_id: TestbedId,
            start_time: i64,
        ) -> ReportId {
            let report_uuid = self.uuid();
            let report_id = create_report(
                self.conn,
                &report_uuid,
                self.project_id,
                head_id,
                version_id,
                testbed_id,
            );
            diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
                .set(schema::report::start_time.eq(start_time))
                .execute(self.conn)
                .expect("Failed to set report start time");
            report_id
        }
    }

    /// Main holds versions 0, 1, and its own 2; the feature branch is cloned from
    /// main at version 1 and adds its own 2.
    #[expect(
        clippy::too_many_lines,
        reason = "one fixture seeds every history case"
    )]
    fn fixture() -> Fixture {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let mut seed = Seed {
            conn: &mut conn,
            project_id: base.project_id,
            next: 100,
        };
        let project_id = base.project_id;

        let main =
            create_branch_with_head(seed.conn, project_id, &uuid(1), "main", "main", &uuid(2));
        let feature = create_branch_with_head(
            seed.conn,
            project_id,
            &uuid(3),
            "feature",
            "feature",
            &uuid(4),
        );
        let testbed = create_testbed(seed.conn, project_id, &uuid(5), "one", "one");
        let other_testbed = create_testbed(seed.conn, project_id, &uuid(6), "two", "two");
        let benchmark = create_benchmark(seed.conn, project_id, &uuid(7), "bench", "bench");
        let other_benchmark = create_benchmark(seed.conn, project_id, &uuid(8), "other", "other");
        let variant = get_empty_variant(seed.conn, benchmark);
        let other_variant = create_variant(
            seed.conn,
            benchmark,
            &"{\"n\":1}".parse::<ParameterSet>().expect("parameters"),
        );
        let measure = create_measure(seed.conn, project_id, &uuid(9), "latency", "latency");
        let other_measure = create_measure(seed.conn, project_id, &uuid(10), "memory", "memory");
        let spec = create_spec(
            seed.conn,
            CreateSpecArgs {
                uuid: &uuid(11),
                name: "spec",
                slug: "spec",
                os: "linux",
                architecture: "x86_64",
                cpu: 1,
                memory: 1,
                disk: 1,
                network: false,
            },
        );

        let v0 = create_version(seed.conn, project_id, &uuid(12), 0, None);
        let v1 = create_version(seed.conn, project_id, &uuid(13), 1, None);
        let v2_feature = create_version(seed.conn, project_id, &uuid(14), 2, None);
        let v2_main = create_version(seed.conn, project_id, &uuid(15), 2, None);
        for version_id in [v0, v1, v2_main] {
            create_head_version(seed.conn, main.head_id, version_id);
        }
        for version_id in [v0, v1, v2_feature] {
            create_head_version(seed.conn, feature.head_id, version_id);
        }

        let test = DateTime::TEST.timestamp();
        // The oldest version's report starts last, so version order must win.
        let r0 = seed.report(main.head_id, v0, testbed, NOW + 1);
        let r1a = seed.report(main.head_id, v1, testbed, test);
        let r1b = seed.report(main.head_id, v1, testbed, test);
        let r1c = seed.report(main.head_id, v1, testbed, NOW);
        let r2f = seed.report(feature.head_id, v2_feature, testbed, NOW);
        let r2m = seed.report(main.head_id, v2_main, testbed, test);
        let r2f_other_testbed = seed.report(feature.head_id, v2_feature, other_testbed, NOW);
        for report_id in [r0, r1a, r2f] {
            set_report_spec(seed.conn, report_id, spec);
        }

        for (report_id, iteration, value) in [
            (r0, 0, 1.0),
            (r1a, 0, 2.0),
            (r1b, 1, 2.1),
            (r1a, 2, 2.2),
            (r1c, 0, 2.5),
            (r2f, 0, 3.0),
            (r2m, 0, 4.0),
            (r2f_other_testbed, 0, 30.0),
        ] {
            let rb_uuid = seed.uuid();
            let rb = create_report_benchmark(seed.conn, &rb_uuid, report_id, iteration, benchmark);
            let metric_uuid = seed.uuid();
            create_metric(seed.conn, &metric_uuid, rb, measure, value);
        }

        let rb_uuid = seed.uuid();
        let rb = create_report_benchmark(seed.conn, &rb_uuid, r2f, 1, benchmark);
        let metric_uuid = seed.uuid();
        create_metric(seed.conn, &metric_uuid, rb, other_measure, 90.0);
        let metric_uuid = seed.uuid();
        create_named_metric(
            seed.conn,
            &metric_uuid,
            rb,
            measure,
            &MetricName::lower_value(),
            91.0,
        );
        let rb_uuid = seed.uuid();
        let rb = create_report_benchmark_for_variant(
            seed.conn,
            &rb_uuid,
            r2f,
            2,
            benchmark,
            other_variant,
        );
        let metric_uuid = seed.uuid();
        create_metric(seed.conn, &metric_uuid, rb, measure, 92.0);
        let rb_uuid = seed.uuid();
        let rb = create_report_benchmark(seed.conn, &rb_uuid, r2f, 3, other_benchmark);
        let metric_uuid = seed.uuid();
        create_metric(seed.conn, &metric_uuid, rb, measure, 93.0);

        let checked = seed.report(main.head_id, v2_main, testbed, test);

        Fixture {
            conn,
            project: project_id,
            checked,
            main_head: main.head_id,
            feature_head: feature.head_id,
            testbed,
            other_testbed,
            benchmark,
            variant,
            measure,
            spec,
        }
    }

    fn history(
        fixture: &mut Fixture,
        head_id: HeadId,
        spec: bool,
        window: Option<u32>,
        max_sample_size: Option<u32>,
    ) -> Vec<f64> {
        let checked = fixture.checked;
        history_of(fixture, checked, head_id, spec, window, max_sample_size)
    }

    /// The history the check of `report_id` reads.
    fn history_of(
        fixture: &mut Fixture,
        report_id: ReportId,
        head_id: HeadId,
        spec: bool,
        window: Option<u32>,
        max_sample_size: Option<u32>,
    ) -> Vec<f64> {
        let model = ThresholdModel {
            window: window.map(|window| Window::try_from(window).expect("window")),
            ..model(ModelTest::TTest, None, max_sample_size)
        };
        history_for(fixture, report_id, head_id, spec, model)
    }

    fn model(
        test: ModelTest,
        min_sample_size: Option<u32>,
        max_sample_size: Option<u32>,
    ) -> ThresholdModel {
        let sample_size = |size| SampleSize::try_from(size).expect("sample size");
        ThresholdModel {
            id: ModelId::default(),
            test,
            min_sample_size: min_sample_size.map(sample_size),
            max_sample_size: max_sample_size.map(sample_size),
            window: None,
            lower_boundary: None,
            upper_boundary: None,
        }
    }

    /// The history that the first check of `report_id` by `model` compares with.
    fn history_for(
        fixture: &mut Fixture,
        report_id: ReportId,
        head_id: HeadId,
        spec: bool,
        model: ThresholdModel,
    ) -> Vec<f64> {
        let mut histories = histories(&mut fixture.conn, report_id, usize::MAX);
        check(&mut histories, fixture, head_id, spec, model)
            .expect("The report skipped the check")
            .results()
            .data
            .clone()
    }

    fn histories(
        conn: &mut SqliteConnection,
        report_id: ReportId,
        most_comparisons: usize,
    ) -> Histories {
        let report = schema::report::table
            .filter(schema::report::id.eq(report_id))
            .first::<QueryReport>(conn)
            .expect("Failed to get the report");
        let now = DateTime::try_from(NOW).expect("now");
        Histories::new(&report, now, most_comparisons)
    }

    /// The history that the next check compares with, by the only threshold.
    fn check<'h>(
        histories: &'h mut Histories,
        fixture: &mut Fixture,
        head_id: HeadId,
        spec: bool,
        model: ThresholdModel,
    ) -> Option<&'h mut History> {
        check_by(
            ThresholdId::default(),
            histories,
            fixture,
            head_id,
            spec,
            model,
        )
    }

    /// The history that the next check compares with, by 1 of several thresholds.
    fn check_by<'h>(
        threshold_id: ThresholdId,
        histories: &'h mut Histories,
        fixture: &mut Fixture,
        head_id: HeadId,
        spec: bool,
        model: ThresholdModel,
    ) -> Option<&'h mut History> {
        let detector = Detector {
            head_id,
            testbed_id: fixture.testbed,
            spec_id: spec.then_some(fixture.spec),
            measure_id: fixture.measure,
            threshold: Threshold {
                id: threshold_id,
                uuid: ThresholdUuid::default(),
                project_id: ProjectId::default(),
                parameters: None,
                metric: MetricName::value(),
                model,
            },
            family: None,
        };
        let log = slog::Logger::root(slog::Discard, slog::o!());
        histories
            .next_check(&log, &mut fixture.conn, &detector, fixture.variant)
            .expect("Failed to read the history")
    }

    #[test]
    fn a_history_is_newest_version_first() {
        let mut fixture = fixture();
        let (main, feature) = (fixture.main_head, fixture.feature_head);
        let day = Some(DAY);

        assert_eq!(
            history(&mut fixture, feature, false, None, None),
            [3.0, 2.5, 2.2, 2.1, 2.0, 1.0]
        );
        assert_eq!(
            history(&mut fixture, main, false, None, None),
            [4.0, 2.5, 2.2, 2.1, 2.0, 1.0]
        );
        assert_eq!(
            history(&mut fixture, feature, false, None, Some(4)),
            [3.0, 2.5, 2.2, 2.1]
        );
        assert_eq!(
            history(&mut fixture, feature, true, None, None),
            [3.0, 2.2, 2.0, 1.0]
        );
        assert_eq!(
            history(&mut fixture, feature, true, None, Some(3)),
            [3.0, 2.2, 2.0]
        );
        assert_eq!(
            history(&mut fixture, feature, false, day, None),
            [3.0, 2.5, 1.0]
        );
        assert_eq!(
            history(&mut fixture, feature, false, day, Some(2)),
            [3.0, 2.5]
        );
        assert_eq!(history(&mut fixture, feature, true, day, None), [3.0, 1.0]);
        assert_eq!(history(&mut fixture, feature, true, day, Some(1)), [3.0]);
        assert_eq!(history(&mut fixture, main, true, day, Some(8)), [1.0]);
    }

    /// Another report on a testbed, newer than every one of main, with `count` results on the line,
    /// each with its iteration as its value.
    fn add_results(fixture: &mut Fixture, testbed: TestbedId, count: i32) {
        let Fixture {
            conn,
            checked,
            benchmark,
            variant,
            measure,
            ..
        } = fixture;
        diesel::sql_query(
            "INSERT INTO report (uuid, project_id, head_id, version_id, testbed_id, adapter, start_time, end_time, created) \
            SELECT 'many', project_id, head_id, version_id, ?, adapter, ?, end_time, created \
            FROM report WHERE id = ?",
        )
        .bind::<Integer, _>(testbed)
        .bind::<BigInt, _>(NOW)
        .bind::<Integer, _>(*checked)
        .execute(conn)
        .expect("Failed to add the report");
        diesel::sql_query(
            "WITH RECURSIVE result (iteration) AS ( \
                SELECT 0 UNION ALL SELECT iteration + 1 FROM result WHERE iteration + 1 < ? \
            ) \
            INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id) \
            SELECT 'result-' || iteration, report.id, iteration, ?, ? \
            FROM report CROSS JOIN result WHERE report.uuid = 'many'",
        )
        .bind::<Integer, _>(count)
        .bind::<Integer, _>(*benchmark)
        .bind::<Integer, _>(*variant)
        .execute(conn)
        .expect("Failed to add the results");
        diesel::sql_query(
            "INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value) \
            SELECT 'metric-' || iteration, id, ?, 'value', iteration \
            FROM report_benchmark WHERE uuid LIKE 'result-%'",
        )
        .bind::<Integer, _>(*measure)
        .execute(conn)
        .expect("Failed to add the metrics");
    }

    /// Kills: a model with no maximum, or a larger one, that reads every result, a limit of 1 more
    /// or less, a smaller maximum that is lost, a static model that reads more than it needs or too
    /// little for its minimum, and a read for a model that never has enough results.
    #[test]
    fn a_history_is_at_most_the_newest_8_192_results() {
        let mut fixture = fixture();
        let (checked, main) = (fixture.checked, fixture.main_head);
        let testbed = fixture.testbed;
        add_results(&mut fixture, testbed, 8_200);

        for (test, min, max, expected) in [
            (ModelTest::TTest, None, None, 8_192),
            (ModelTest::TTest, None, Some(10_000), 8_192),
            (ModelTest::TTest, None, Some(8_191), 8_191),
            (ModelTest::TTest, Some(8_192), None, 8_192),
            (ModelTest::TTest, Some(8_193), None, 0),
            (ModelTest::Iqr, Some(u32::MAX), Some(u32::MAX), 0),
            (ModelTest::Static, None, None, 1),
            (ModelTest::Static, Some(3), None, 3),
            (ModelTest::Static, Some(8_193), None, 0),
            // A model from before the maximum had to be at least the minimum.
            (ModelTest::Static, Some(3), Some(2), 0),
        ] {
            let model = model(test, min, max);
            let history = history_for(&mut fixture, checked, main, false, model);
            let newest: Vec<_> = (0..8_200).rev().take(expected).map(f64::from).collect();
            assert!(
                history == newest,
                "{test:?} {min:?} {max:?}: {} results from {:?}, not {expected}",
                history.len(),
                history.first()
            );
        }
    }

    /// The checks of a report that may compare 9 values, of a line with 6. Each one counts what it
    /// compares, though all but the first of a threshold read nothing.
    ///
    /// Kills: a check with exactly the values that are left that is skipped, or one with 1 more that
    /// is made, a check that costs nothing when it reads nothing, one with no values that ends the
    /// checks, and one that is made after the first that does not fit.
    #[test]
    fn the_checks_end_with_the_first_that_does_not_fit() {
        let mut fixture = fixture();
        let (checked, main) = (fixture.checked, fixture.main_head);
        let never = model(ModelTest::TTest, Some(8_193), None);
        let two = model(ModelTest::TTest, None, Some(2));
        let one = model(ModelTest::Static, None, None);
        let all = model(ModelTest::TTest, None, None);

        for (most, checks) in [
            // 6 + 2 + 1 are the 9 values, and a check with none still fits.
            (
                9,
                vec![
                    (1, &all, Some(6)),
                    (2, &two, Some(2)),
                    (3, &one, Some(1)),
                    (4, &never, Some(0)),
                    (3, &one, None),
                    (4, &never, None),
                ],
            ),
            (
                8,
                vec![(1, &all, Some(6)), (1, &all, None), (3, &one, None)],
            ),
            (5, vec![(1, &all, None), (3, &one, None)]),
        ] {
            let mut histories = histories(&mut fixture.conn, checked, most);
            for (threshold, model, expected) in checks {
                let threshold_id = threshold_id(&mut fixture.conn, threshold);
                let history = check_by(
                    threshold_id,
                    &mut histories,
                    &mut fixture,
                    main,
                    false,
                    model.clone(),
                );
                let compared = history.map(|history| history.results().data.len());
                assert_eq!(compared, expected, "threshold {threshold} of {most}");
            }
        }
    }

    /// Where the reports of a branch are that have no result of the line.
    #[derive(Debug, Clone, Copy)]
    enum Quiet {
        /// Each on a version of its own.
        Versions,
        /// All on 1 version, the newest of the branch.
        OneVersion,
        /// On another testbed, each on a version of its own.
        AnotherTestbed,
    }

    /// Add `count` reports to main that are newer than each one it has.
    fn add_quiet_reports(fixture: &mut Fixture, quiet: Quiet, count: i32) {
        let testbed = match quiet {
            Quiet::Versions | Quiet::OneVersion => fixture.testbed,
            Quiet::AnotherTestbed => fixture.other_testbed,
        };
        let shared = matches!(quiet, Quiet::OneVersion);
        let Fixture {
            conn,
            project,
            main_head,
            ..
        } = fixture;
        diesel::sql_query(
            "INSERT INTO version (uuid, project_id, number) \
            WITH RECURSIVE added (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM added WHERE n < ?) \
            SELECT 'added-' || n, ?, 2 + n FROM added",
        )
        .bind::<Integer, _>(if shared { 1 } else { count })
        .bind::<Integer, _>(*project)
        .execute(conn)
        .expect("Failed to add the versions");
        diesel::sql_query(
            "INSERT INTO head_version (head_id, version_id) \
            SELECT ?, id FROM version WHERE uuid LIKE 'added-%'",
        )
        .bind::<Integer, _>(*main_head)
        .execute(conn)
        .expect("Failed to add the versions to the branch");
        diesel::sql_query(
            "INSERT INTO report (uuid, project_id, head_id, version_id, testbed_id, adapter, start_time, end_time, created) \
            WITH RECURSIVE added (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM added WHERE n < ?) \
            SELECT 'added-' || n, project_id, ?, version.id, ?, 0, ?, ?, ? \
            FROM added INNER JOIN version ON version.uuid = 'added-' || iif(?, 1, n)",
        )
        .bind::<Integer, _>(count)
        .bind::<Integer, _>(*main_head)
        .bind::<Integer, _>(testbed)
        .bind::<BigInt, _>(NOW)
        .bind::<BigInt, _>(NOW)
        .bind::<BigInt, _>(NOW)
        .bind::<diesel::sql_types::Bool, _>(shared)
        .execute(conn)
        .expect("Failed to add the reports");
    }

    /// The line has `results` on another testbed, and none in the `reports` of its branch, so each
    /// report is walked, and each result looked at, for nothing.
    ///
    /// Kills: a read that walks the whole branch for a line with few results, or that looks at all
    /// results of a line for a branch with few reports, one that asks for more than it could still
    /// save, a walk that counts versions and not the reports on them, or the other way around, one
    /// that learns more of the branch than its reads need, and one that looks at the line too often.
    #[test]
    fn a_read_costs_as_much_as_the_fewer_of_the_reports_and_the_results() {
        for quiet in [Quiet::Versions, Quiet::OneVersion, Quiet::AnotherTestbed] {
            for (reports, results) in [
                (1 << 14, 1),
                (1 << 13, 1 << 8),
                (1 << 15, 1 << 14),
                (1 << 6, 1 << 12),
            ] {
                let mut fixture = fixture();
                diesel::delete(schema::report_benchmark::table)
                    .execute(&mut fixture.conn)
                    .expect("Failed to empty the line");
                let other_testbed = fixture.other_testbed;
                add_results(&mut fixture, other_testbed, results);
                add_quiet_reports(&mut fixture, quiet, reports);
                for max in [2, 64, 8_192] {
                    let checked = fixture.checked;
                    let mut histories = histories(&mut fixture.conn, checked, usize::MAX);
                    let (none, first) = steps(&mut histories, &mut fixture, 1, max);
                    let (still_none, next) = steps(&mut histories, &mut fixture, 2, max);
                    assert_eq!((none, still_none), (0, 0));

                    let fewer = u32::try_from(reports.min(results)).expect("a count");
                    let case = format!("{quiet:?} {reports} {results} {max}: {first} {next}");
                    assert!(next <= 128 * (fewer + 32), "{case}");
                    // The first read of the report learns what there is to walk, for all of them.
                    assert!(first <= 512 * (fewer + 32) + 24 * max, "{case}");
                }
            }
        }
    }

    /// The line has its newest result in the newest report of a branch that is much longer than the
    /// first walk of a read, and its others at the oldest end. So a read has a result in hand when it
    /// turns from the branch to the line.
    ///
    /// Kills: a read that looks at the line only while it has found nothing, and one that adds what it
    /// has found to the results of the line, or that takes it off their limit.
    #[test]
    fn a_read_that_has_found_a_result_still_turns_to_its_line() {
        let mut fixture = fixture();
        add_quiet_reports(&mut fixture, Quiet::Versions, 1 << 14);
        let newest = schema::report::table
            .order(schema::report::version_id.desc())
            .select(schema::report::id)
            .first::<ReportId>(&mut fixture.conn)
            .expect("Failed to get the newest report");
        add_result(&mut fixture, newest, 0, Some(5.0));

        let (checked, main) = (fixture.checked, fixture.main_head);
        for (max, expected) in [
            (64, vec![5.0, 4.0, 2.5, 2.2, 2.1, 2.0, 1.0]),
            (3, vec![5.0, 4.0, 2.5]),
        ] {
            let read = history(&mut fixture, main, false, None, Some(max));
            assert_eq!(read, expected, "at most {max}");

            let mut histories = histories(&mut fixture.conn, checked, usize::MAX);
            let first = steps(&mut histories, &mut fixture, 1, max);
            let next = steps(&mut histories, &mut fixture, 2, max);
            let case = format!("{max}: {first:?} {next:?}");
            assert!(next.1 <= 128 * (7 + 32), "{case}");
            assert!(first.1 <= 512 * (7 + 32) + 24 * max, "{case}");
        }
    }

    /// The line has 6 results, on a branch with more reports than a read plans to walk. The limit of
    /// each read is another one: each check leaves fewer values to compare, or each threshold has
    /// another maximum.
    ///
    /// Kills: a branch that is counted again for each limit, and not once for each power of 2.
    #[test]
    fn reads_with_other_limits_share_what_they_learn_of_the_branch() {
        const READS: u32 = 64;
        let mut fixture = fixture();
        add_quiet_reports(&mut fixture, Quiet::Versions, 1 << 14);
        let checked = fixture.checked;
        // How many values are left, how much less the maximum of each threshold is than the one
        // before, and how many powers of 2 the limits of all reads round up to.
        for (left, less, powers) in [(8_191, 0, 1), (4_200, 0, 2), (usize::MAX, 1, 1)] {
            let mut histories = histories(&mut fixture.conn, checked, left);
            let mut all = 0;
            for (threshold, read) in (1..).zip(0..READS) {
                let max = 8_192 - less * read;
                let (compared, steps) = steps(&mut histories, &mut fixture, threshold, max);
                assert_eq!(compared, 6);
                all += steps;
            }
            let most = powers * 24 * 8_192 + READS * 128 * (6 + 32);
            assert!(all <= most, "{left} left, {less} less: {all}, not {most}");
        }
    }

    /// The line has results in most reports of a branch that is much longer than a read needs.
    ///
    /// Kills: a read that walks on once it has all that it wants, and one that plans to walk many
    /// more reports than that takes.
    #[test]
    fn a_read_ends_with_the_last_result_that_it_wants() {
        let mut fixture = fixture();
        let reports = 1 << 12;
        let spread = Spread {
            reports,
            per_version: 1,
            stride: 1,
            percent: 100,
        };
        spread_reports(&mut fixture, spread);
        let checked = fixture.checked;
        for max in [64, 256] {
            let mut histories = histories(&mut fixture.conn, checked, usize::MAX);
            let first = steps(&mut histories, &mut fixture, 1, max);
            let next = steps(&mut histories, &mut fixture, 2, max);
            for (compared, steps) in [first, next] {
                assert_eq!(u32::try_from(compared), Ok(max));
                let case = format!("{max} of {reports}: {first:?} {next:?}");
                assert!(steps <= 128 * (max + 32), "{case}");
            }
        }
    }

    /// How many results of main a threshold compares with, and how many steps SQLite makes to read
    /// them.
    fn steps(
        histories: &mut Histories,
        fixture: &mut Fixture,
        threshold: i32,
        max: u32,
    ) -> (usize, u32) {
        const EVERY: NonZeroU32 = NonZeroU32::new(8).expect("8 is not 0");
        let (main, threshold_id) = (
            fixture.main_head,
            threshold_id(&mut fixture.conn, threshold),
        );
        let steps = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&steps);
        fixture.conn.on_progress(EVERY, move || {
            counted.fetch_add(EVERY.get(), Ordering::Relaxed);
            ProgressDecision::Continue
        });
        let model = model(ModelTest::TTest, None, Some(max));
        let compared = check_by(threshold_id, histories, fixture, main, false, model)
            .expect("The report skipped the check")
            .results()
            .data
            .len();
        fixture.conn.remove_progress_handler();
        (compared, steps.load(Ordering::Relaxed))
    }

    fn threshold_id(conn: &mut SqliteConnection, id: i32) -> ThresholdId {
        diesel::select(id.into_sql::<Integer>())
            .get_result(conn)
            .expect("Failed to make a threshold ID")
    }

    // A job's report joins other reports' history once whole, since a job that fails clears what
    // it wrote. The report under check has its own earlier iterations either way, as its
    // boundaries clear with them, but never reads them.
    #[cfg(feature = "plus")]
    #[test]
    fn a_history_has_a_jobs_report_once_whole() {
        let mut fixture = fixture();
        let (main, feature) = (fixture.main_head, fixture.feature_head);
        // Main's version 1 report that starts now.
        let (newest, project_id): (ReportId, ProjectId) = schema::report::table
            .inner_join(schema::report_benchmark::table.inner_join(schema::metric::table))
            .filter(schema::metric::value.eq(2.5))
            .select((schema::report::id, schema::report::project_id))
            .first(&mut fixture.conn)
            .expect("Failed to get the report at 2.5");
        let organization_id = schema::project::table
            .filter(schema::project::id.eq(project_id))
            .select(schema::project::organization_id)
            .first(&mut fixture.conn)
            .expect("Failed to get the organization");
        crate::test_util::create_job(
            &mut fixture.conn,
            crate::test_util::JobFixture {
                project_id,
                organization_id,
                report_id: newest,
                spec_id: fixture.spec,
            },
            bencher_json::JobStatus::Completed,
        );

        assert_eq!(
            history(&mut fixture, feature, false, None, None),
            [3.0, 2.2, 2.1, 2.0, 1.0]
        );
        assert_eq!(
            history(&mut fixture, main, false, None, Some(2)),
            [4.0, 2.2]
        );
        let model = model(ModelTest::TTest, None, None);
        let mut own = histories(&mut fixture.conn, newest, usize::MAX);
        let checked = check(&mut own, &mut fixture, feature, false, model)
            .expect("The report skipped the check");
        assert_eq!(checked.results().data, [3.0, 2.2, 2.1, 2.0, 1.0]);
        checked.add(Iteration(0), 2.5);
        assert_eq!(checked.results().data, [3.0, 2.5, 2.2, 2.1, 2.0, 1.0]);

        diesel::insert_into(schema::job_duration_by_report::table)
            .values((
                schema::job_duration_by_report::report_id.eq(newest),
                schema::job_duration_by_report::job_duration.eq(60),
            ))
            .execute(&mut fixture.conn)
            .expect("Failed to make the job's report whole");
        assert_eq!(
            history(&mut fixture, feature, false, None, None),
            [3.0, 2.5, 2.2, 2.1, 2.0, 1.0]
        );
        assert_eq!(
            history_of(&mut fixture, newest, feature, false, None, None),
            [3.0, 2.2, 2.1, 2.0, 1.0]
        );
    }

    /// Store a result of the line, and return its value.
    fn add_result(
        fixture: &mut Fixture,
        report_id: ReportId,
        iteration: i32,
        value: Option<f64>,
    ) -> f64 {
        let Fixture {
            conn,
            benchmark,
            measure,
            ..
        } = fixture;
        let value = value.expect("the values have no end");
        let report_benchmark = create_report_benchmark(
            conn,
            &format!("result-{value}"),
            report_id,
            iteration,
            *benchmark,
        );
        create_metric(
            conn,
            &format!("metric-{value}"),
            report_benchmark,
            *measure,
            value,
        );
        value
    }

    #[derive(Debug, diesel::QueryableByName)]
    struct Value {
        #[diesel(sql_type = Double)]
        value: f64,
    }

    /// The newest results of the line that are stored, those of the report under check among them,
    /// in the order of SQLite alone when they tie on all 3 keys.
    fn stored_history(
        fixture: &mut Fixture,
        spec: bool,
        start_time: Option<i64>,
        limit: Option<u32>,
    ) -> Vec<f64> {
        let spec = spec.then_some(fixture.spec);
        diesel::sql_query(
            "SELECT metric.value FROM head_version \
             CROSS JOIN report ON report.version_id = head_version.version_id \
             CROSS JOIN report_benchmark INDEXED BY index_report_benchmark_variant_report \
                ON report_benchmark.report_id = report.id \
             CROSS JOIN metric ON metric.report_benchmark_id = report_benchmark.id \
             WHERE head_version.head_id = ? AND report.testbed_id = ? \
                AND report_benchmark.variant_id = ? AND metric.measure_id = ? \
                AND metric.name = 'value' \
                AND report.spec_id IS coalesce(?, report.spec_id) \
                AND report.start_time >= coalesce(?, report.start_time) \
             ORDER BY head_version.version_id DESC, report.start_time DESC, \
                report_benchmark.iteration DESC \
             LIMIT coalesce(?, -1)",
        )
        .bind::<Integer, _>(fixture.main_head)
        .bind::<Integer, _>(fixture.testbed)
        .bind::<Integer, _>(fixture.variant)
        .bind::<Integer, _>(fixture.measure)
        .bind::<Nullable<Integer>, _>(spec)
        .bind::<Nullable<BigInt>, _>(start_time)
        .bind::<Nullable<BigInt>, _>(limit.map(i64::from))
        .load::<Value>(&mut fixture.conn)
        .expect("Failed to read the stored history")
        .into_iter()
        .map(|Value { value }| value)
        .collect()
    }

    /// How the reports of a test are spread, by the number of each.
    #[derive(Debug, Clone, Copy)]
    struct Spread {
        reports: i32,
        /// How many reports in a row share a version.
        per_version: i32,
        /// How far the version of a row is from the one before, so that a new report can be of an old
        /// version.
        stride: i32,
        /// Of 100 reports, how many have results of the line.
        percent: i32,
    }

    /// What the UUID of each of these reports starts with, before its number.
    const SPREAD: &str = "00000000-0000-0000-0001-";

    /// Spread reports over versions of main and of a feature branch that starts at the middle one, over
    /// 2 testbeds, over jobs that are done, that are not, and none, and around the start of a window of
    /// a day. Each has up to 3 results of the line, with values of their own.
    fn spread_reports(fixture: &mut Fixture, spread: Spread) {
        let Spread {
            reports,
            per_version,
            stride,
            percent,
        } = spread;
        let Fixture {
            conn,
            project,
            main_head,
            feature_head,
            testbed,
            other_testbed,
            benchmark,
            variant,
            measure,
            spec,
            ..
        } = fixture;
        let (project, main, feature) = (
            i32::from(*project),
            i32::from(*main_head),
            i32::from(*feature_head),
        );
        let (testbed, other_testbed) = (i32::from(*testbed), i32::from(*other_testbed));
        let (benchmark, variant) = (i32::from(*benchmark), i32::from(*variant));
        let (measure, spec) = (i32::from(*measure), i32::from(*spec));
        let versions = (reports - 1).div_euclid(per_version) + 1;
        conn.batch_execute(&format!(
            "DELETE FROM report_benchmark;
            CREATE TEMP TABLE spread (n INTEGER PRIMARY KEY);
            INSERT INTO spread WITH RECURSIVE number (n) AS (
                SELECT 0 UNION ALL SELECT n + 1 FROM number WHERE n + 1 < {reports}
            ) SELECT n FROM number;
            INSERT INTO version (uuid, project_id, number)
            SELECT 'spread-' || n, {project}, 3 + n FROM spread WHERE n < {versions};
            INSERT INTO head_version (head_id, version_id)
            SELECT {main}, version.id FROM spread INNER JOIN version ON version.uuid = 'spread-' || n
            WHERE n % 4 <> 3 OR n < {versions} / 2;
            INSERT INTO head_version (head_id, version_id)
            SELECT {feature}, version.id FROM spread INNER JOIN version ON version.uuid = 'spread-' || n
            WHERE n % 4 = 3 OR n < {versions} / 2;
            INSERT INTO report (uuid, project_id, head_id, version_id, testbed_id, spec_id, adapter, start_time, end_time, created)
            SELECT printf('{SPREAD}%012d', n), {project}, {main}, version.id, iif(n % 9 = 8, {other_testbed}, {testbed}),
                iif(n % 5 < 3, {spec}, NULL), 0, {DAY_START} - 1 + n % 7 % 3, {NOW}, {NOW}
            FROM spread INNER JOIN version ON version.uuid = 'spread-' || (n / {per_version} * {stride} % {versions});
            INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
            SELECT 'spread-' || n || '-' || iteration.value, report.id, iteration.value, {benchmark}, {variant}
            FROM spread INNER JOIN report ON report.uuid = printf('{SPREAD}%012d', n)
            INNER JOIN json_each('[0, 1, 2]') AS iteration ON iteration.value <= n % 3
            WHERE n * 37 % 100 < {percent};
            INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
            SELECT 'spread-' || id, id, {measure}, iif(id % 11 = 10, 'p99', 'value'), id FROM report_benchmark;
            INSERT INTO job (uuid, report_id, project_id, organization_id, source_ip, spec_id, config, timeout, priority, status, created, modified)
            SELECT 'spread-' || n, report.id, {project}, project.organization_id, '127.0.0.1', {spec}, '{{}}', 1, 0, 0, {NOW}, {NOW}
            FROM spread INNER JOIN report ON report.uuid = printf('{SPREAD}%012d', n) INNER JOIN project ON project.id = {project}
            WHERE n % 13 < 4;
            INSERT INTO job_duration_by_report (report_id, job_duration)
            SELECT report.id, 1 FROM spread INNER JOIN report ON report.uuid = printf('{SPREAD}%012d', n) WHERE n % 13 < 2;"
        ))
        .expect("Failed to spread the reports");
    }

    /// A result of the line on a branch and testbed, in a whole report.
    #[derive(Debug, diesel::QueryableByName)]
    struct OfLine {
        #[diesel(sql_type = Double)]
        value: f64,
        #[diesel(sql_type = Integer)]
        version_id: i32,
        #[diesel(sql_type = BigInt)]
        start_time: i64,
        #[diesel(sql_type = Integer)]
        iteration: i32,
        #[diesel(sql_type = Integer)]
        report_id: i32,
        #[diesel(sql_type = Nullable<Integer>)]
        spec_id: Option<i32>,
    }

    /// The results of the line on a branch and testbed that others may read, in no order.
    fn results_of_line(fixture: &mut Fixture, head_id: HeadId) -> Vec<OfLine> {
        diesel::sql_query(
            "SELECT metric.value, report.version_id, report.start_time, report_benchmark.iteration, \
                report.id AS report_id, report.spec_id \
            FROM metric \
            INNER JOIN report_benchmark ON report_benchmark.id = metric.report_benchmark_id \
            INNER JOIN report ON report.id = report_benchmark.report_id \
            INNER JOIN head_version ON head_version.version_id = report.version_id \
            LEFT JOIN job ON job.report_id = report.id \
            LEFT JOIN job_duration_by_report AS duration ON duration.report_id = report.id \
            WHERE metric.name = 'value' AND report.testbed_id = ? AND head_version.head_id = ? \
                AND (job.id IS NULL OR duration.report_id IS NOT NULL)",
        )
        .bind::<Integer, _>(fixture.testbed)
        .bind::<Integer, _>(head_id)
        .load(&mut fixture.conn)
        .expect("Failed to load the results of the line")
    }

    /// A history has the same results in the same order wherever its read starts: at the branch, at
    /// the line, or first at one and then at the other.
    ///
    /// Kills: a result that comes in another order when 2 tie on the version, the start, and the
    /// iteration, a part of a walk that leaves out a version, that has one twice, or that ends within
    /// one, results of a line that are read though they are of another branch or testbed, of another
    /// spec, from before the window, or of a job's report that is not whole, and a read that stops at
    /// the few results of a line, or at the reports of a branch, before it has all that it wants.
    #[hegel::test]
    fn property_a_history_is_the_same_wherever_its_read_starts(tc: TestCase) {
        let spread = Spread {
            reports: tc.draw(gs::integers::<i32>().min_value(1).max_value(640)),
            per_version: tc.draw(gs::sampled_from(vec![1, 1, 2, 60, 640])),
            stride: tc.draw(gs::sampled_from(vec![1, 1, 7])),
            percent: tc.draw(gs::sampled_from(vec![1, 10, 30, 90, 100])),
        };
        let own = tc.draw(
            gs::integers::<i32>()
                .min_value(0)
                .max_value(spread.reports - 1),
        );
        let on_main = tc.draw(gs::booleans());
        let spec = tc.draw(gs::booleans());
        let window = tc.draw(gs::booleans()).then_some(DAY);
        let sizes = gs::optional(gs::sampled_from(vec![1, 2, 5, 64, 120, 130, 200]));
        let sizes = tc.draw(gs::vecs(sizes).min_size(1).max_size(3));

        let mut fixture = fixture();
        spread_reports(&mut fixture, spread);
        let own_id = schema::report::table
            .filter(schema::report::uuid.eq(format!("{SPREAD}{own:012}")))
            .select(schema::report::id)
            .first::<ReportId>(&mut fixture.conn)
            .expect("Failed to get the report under check");
        let head_id = if on_main {
            fixture.main_head
        } else {
            fixture.feature_head
        };

        let mut expected = results_of_line(&mut fixture, head_id);
        expected.retain(|result| {
            result.report_id != i32::from(own_id)
                && (!spec || result.spec_id == Some(i32::from(fixture.spec)))
                && window.is_none_or(|_day| result.start_time >= DAY_START)
        });
        expected.sort_by_key(|result| {
            let newest = (result.version_id, result.start_time, result.iteration);
            (Reverse(newest), result.report_id)
        });
        let expected: Vec<_> = expected.into_iter().map(|result| result.value).collect();

        // The thresholds share what the first of them learns of the branch.
        let mut histories = histories(&mut fixture.conn, own_id, usize::MAX);
        for (threshold, max) in (1..).zip(sizes) {
            let model = ThresholdModel {
                window: window.map(|window| Window::try_from(window).expect("window")),
                ..model(ModelTest::Percentage, None, max)
            };
            let threshold_id = threshold_id(&mut fixture.conn, threshold);
            let history = check_by(
                threshold_id,
                &mut histories,
                &mut fixture,
                head_id,
                spec,
                model,
            )
            .expect("The report skipped the check");
            let most = max.map_or(expected.len(), |max| usize::try_from(max).expect("a size"));
            let expected: Vec<_> = expected.iter().copied().take(most).collect();
            assert_eq!(history.results().data, expected, "at most {max:?}");
        }
    }

    /// Every iteration of a report is compared with what a query of all stored results gives once
    /// its earlier iterations are stored.
    ///
    /// Kills: a result of the report's own in another place than its version, its start, and its
    /// iteration give it, or than its report gives it when others tie on all 3, one that its window
    /// leaves out, a window without the second where it starts, or with the one before, and a maximum
    /// that counts only the results of other reports.
    #[hegel::test]
    fn property_a_history_is_what_a_query_after_each_iteration_reads(tc: TestCase) {
        let mut fixture = fixture();
        diesel::delete(schema::report_benchmark::table)
            .execute(&mut fixture.conn)
            .expect("Failed to empty the line");
        let main = fixture.main_head;
        let versions: Vec<_> = get_head_versions(&mut fixture.conn, main)
            .into_iter()
            .map(|(_, version_id)| version_id)
            .collect();
        let mut values = (1..).map(f64::from);

        let reports = tc.draw(gs::integers::<u32>().max_value(6));
        let own = tc.draw(gs::integers::<u32>().max_value(reports));
        let mut own_id = None;
        for index in 0..=reports {
            let version_id = tc.draw(gs::sampled_from(versions.clone()));
            let start_time = tc.draw(gs::sampled_from(vec![DAY_START - 1, DAY_START, NOW]));
            let report_id = Seed {
                conn: &mut fixture.conn,
                project_id: fixture.project,
                next: 1_000 + index,
            }
            .report(main, version_id, fixture.testbed, start_time);
            if index == own || tc.draw(gs::booleans()) {
                set_report_spec(&mut fixture.conn, report_id, fixture.spec);
            }
            if index == own {
                own_id = Some(report_id);
                continue;
            }
            for iteration in tc.draw(gs::subsequences(vec![0, 1, 2, 3])) {
                add_result(&mut fixture, report_id, iteration, values.next());
            }
        }
        let own_id = own_id.expect("the report under check is one of them");
        let spec = tc.draw(gs::booleans());
        let window = tc.draw(gs::booleans()).then_some(DAY);
        let limit = tc.draw(gs::optional(
            gs::integers::<u32>().min_value(1).max_value(8),
        ));
        let model = ThresholdModel {
            window: window.map(|window| Window::try_from(window).expect("window")),
            ..model(ModelTest::Percentage, None, limit)
        };

        let mut histories = histories(&mut fixture.conn, own_id, usize::MAX);
        for iteration in tc.draw(gs::subsequences(vec![0, 1, 2, 3, 4])) {
            let expected = stored_history(&mut fixture, spec, window.map(|_| DAY_START), limit);
            let history = check(&mut histories, &mut fixture, main, spec, model.clone())
                .expect("The report skipped the check");
            assert_eq!(history.results().data, expected, "iteration {iteration}");

            let value = add_result(&mut fixture, own_id, iteration, values.next());
            history.add(Iteration(iteration.unsigned_abs()), value);
        }
    }
}
