use std::{
    cmp::Reverse,
    collections::{HashMap, hash_map::Entry},
};

use bencher_boundary::MetricsData;
use bencher_json::{DateTime, MetricName, Window, project::report::Iteration};
use diesel::{
    QueryResult, RunQueryDsl,
    query_builder::{AstPass, Query, QueryFragment, QueryId},
    sql_types::{BigInt, Double, Integer, Text},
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
            benchmark::BenchmarkId,
            branch::{head::HeadId, version::VersionId},
            measure::MeasureId,
            report::{QueryReport, ReportId, whole_report},
            testbed::TestbedId,
            threshold::ThresholdId,
            variant::VariantId,
        },
        spec::SpecId,
    },
};

/// The history of each line that a report checks, which it reads once for each threshold.
///
/// The results of other reports count as they are at that read, so all iterations of the report are
/// compared with 1 state of them. Its own results join them here, once each is checked.
#[derive(Debug)]
pub struct Histories {
    report: OwnReport,
    /// How many more values the checks may compare, or `None` once one did not fit.
    left: Option<usize>,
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
        benchmark_id: BenchmarkId,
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
                left,
                detector,
                benchmark_id,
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
}

impl History {
    fn read(
        log: &Logger,
        conn: &mut DbConnection,
        report: OwnReport,
        left: usize,
        detector: &Detector,
        benchmark_id: BenchmarkId,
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
            benchmark_id,
            variant_id,
            measure_id: detector.measure_id,
            metric_name: detector.threshold.metric.clone(),
            spec_id: detector.spec_id,
            start_time,
            // 1 more than may still be compared, which tells a history that does not fit.
            limit: i64::try_from(limit.min(left.saturating_add(1))).unwrap_or(i64::MAX),
        }
        .load::<HistoryRow>(conn)
        .map_err(|e| api_error(ErrorCode::HistoryUnavailable, e))?;

        Ok(Self {
            results: MetricsData {
                data: rows.iter().map(|row| row.value).collect(),
            },
            limit,
            place: start_time
                .is_none_or(|start_time| report.start_time >= start_time)
                .then(|| Place::new(report, &rows)),
        })
    }

    pub fn results(&self) -> &MetricsData {
        &self.results
    }

    /// Add the report's own result of an iteration, which is later than each that it added before.
    pub fn add(&mut self, iteration: Iteration, value: f64) {
        let Self {
            results: MetricsData { data },
            limit,
            place,
        } = self;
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
    benchmark_id: BenchmarkId,
    variant_id: VariantId,
    measure_id: MeasureId,
    metric_name: MetricName,
    spec_id: Option<SpecId>,
    start_time: Option<i64>,
    limit: i64,
}

impl Query for HistoryQuery {
    type SqlType = (Double, Integer, BigInt, Integer, Integer);
}

impl QueryId for HistoryQuery {
    type QueryId = ();
    // The optional filters change the SQL, so the prepared statement cache has to key
    // on the text it builds rather than on this type.
    const HAS_STATIC_QUERY_ID: bool = false;
}

impl<Conn> RunQueryDsl<Conn> for HistoryQuery {}

impl QueryFragment<Sqlite> for HistoryQuery {
    fn walk_ast<'b>(&'b self, mut pass: AstPass<'_, 'b, Sqlite>) -> QueryResult<()> {
        let Self {
            report_id,
            head_id,
            testbed_id,
            benchmark_id,
            variant_id,
            measure_id,
            metric_name,
            spec_id,
            start_time,
            limit,
        } = self;
        pass.push_sql(
            "SELECT metric.value, head_version.version_id, report.start_time, report_benchmark.iteration, report.id \
             FROM head_version \
             CROSS JOIN report \
             CROSS JOIN report_benchmark INDEXED BY index_report_benchmark_variant_report \
             CROSS JOIN metric \
             WHERE head_version.head_id = ",
        );
        pass.push_bind_param::<Integer, _>(head_id)?;
        pass.push_sql(" AND report.testbed_id = ");
        pass.push_bind_param::<Integer, _>(testbed_id)?;
        pass.push_sql(" AND report_benchmark.benchmark_id = ");
        pass.push_bind_param::<Integer, _>(benchmark_id)?;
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
        pass.push_sql(" AND report.id <> ");
        pass.push_bind_param::<Integer, _>(report_id)?;
        pass.push_sql(" AND ");
        pass.push_sql(&whole_report("report.id"));
        // Results that tie on all 3 come in the order of their reports, as SQLite walks them. With a
        // 4th term for that, it would sort the whole history, and not stop at the limit.
        pass.push_sql(
            " ORDER BY head_version.version_id DESC, report.start_time DESC, report_benchmark.iteration DESC \
             LIMIT ",
        );
        pass.push_bind_param::<BigInt, _>(limit)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use bencher_json::{
        DateTime, MetricName, ModelTest, ParameterSet, SampleSize, ThresholdUuid, Window,
        project::report::Iteration,
    };
    use diesel::{
        Connection as _, ExpressionMethods as _, IntoSql as _, QueryDsl as _, RunQueryDsl as _,
        SqliteConnection,
        connection::InstrumentationEvent,
        sql_types::{BigInt, Double, Integer, Nullable},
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
            .next_check(
                &log,
                &mut fixture.conn,
                &detector,
                fixture.benchmark,
                fixture.variant,
            )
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

    /// Another report, newer than every one of main, with `count` results on the line, each with its
    /// iteration as its value.
    fn add_results(fixture: &mut Fixture, count: i32) {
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
            SELECT 'many', project_id, head_id, version_id, testbed_id, adapter, ?, end_time, created \
            FROM report WHERE id = ?",
        )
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
        add_results(&mut fixture, 8_200);
        let (checked, main) = (fixture.checked, fixture.main_head);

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
    /// checks, one that is made after the first that does not fit, and a read of far more than may
    /// still be compared.
    #[test]
    fn the_checks_end_with_the_first_that_does_not_fit() {
        let mut fixture = fixture();
        let (checked, main) = (fixture.checked, fixture.main_head);
        let limits = Arc::new(Mutex::new(Vec::new()));
        let read = Arc::clone(&limits);
        fixture
            .conn
            .set_instrumentation(move |event: InstrumentationEvent<'_>| {
                if let InstrumentationEvent::StartQuery { query, .. } = event
                    && let query = query.to_string()
                    && query.contains("FROM head_version")
                    && let Some((_, limit)) = query.trim_end_matches(']').rsplit_once(", ")
                {
                    read.lock().unwrap().push(limit.to_owned());
                }
            });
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
        assert_eq!(
            *limits.lock().unwrap(),
            ["10", "2", "1", "0", "9", "6"],
            "how many results each read takes at most"
        );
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
