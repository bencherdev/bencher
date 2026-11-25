//! The detector's queue: the reports whose lines it has still to scan.
//!
//! A report whose lines a changepoint model watches writes a row in its own transaction, and the
//! detector deletes it once every line of the report is scanned, so a restart at any step leaves
//! the report to be scanned at the next start.

use std::collections::HashSet;

use bencher_json::{DateTime, MetricName, ParameterSet};
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, OptionalExtension as _, QueryDsl as _,
    QueryResult, RunQueryDsl as _,
};

use super::{
    changepoint::ChangepointLine,
    changepoint_scan::{ChangepointWatch, WatchedLine},
};
use crate::{
    context::DbConnection,
    model::project::{
        ProjectId,
        benchmark::BenchmarkId,
        branch::{BranchId, head::HeadId},
        measure::MeasureId,
        report::ReportId,
        testbed::TestbedId,
        variant::VariantId,
    },
    model::spec::SpecId,
    schema,
};

crate::macros::typed_id::typed_id!(PendingReportId);

/// A report whose lines the detector has still to scan, as the detector read its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, diesel::Queryable)]
pub struct PendingReport {
    pub id: PendingReportId,
    pub report_id: ReportId,
    /// The number of writes of the row after its first, as the detector read it.
    pub stamp: i64,
    /// When the report first handed its lines over.
    pub created: DateTime,
}

/// Where a row stands in the queue, which is oldest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuePosition {
    created: DateTime,
    report_id: ReportId,
}

#[cfg(test)]
impl QueuePosition {
    /// The position as a key that sorts in queue order.
    pub(crate) fn key(self) -> (i64, i32) {
        (self.created.timestamp(), self.report_id.into())
    }
}

impl PendingReport {
    /// Record that the report has lines to scan, inside the report's own write transaction. A later
    /// iteration of the same report keeps the row's time and adds 1 to its stamp.
    pub fn insert(
        conn: &mut DbConnection,
        report_id: ReportId,
        created: DateTime,
    ) -> QueryResult<usize> {
        diesel::insert_into(schema::changepoint_pending::table)
            .values((
                schema::changepoint_pending::report_id.eq(report_id),
                schema::changepoint_pending::stamp.eq(0),
                schema::changepoint_pending::created.eq(created),
            ))
            .on_conflict(schema::changepoint_pending::report_id)
            .do_update()
            .set(schema::changepoint_pending::stamp.eq(schema::changepoint_pending::stamp + 1))
            .execute(conn)
    }

    /// Up to `limit` reports left to scan, oldest first, from the start of the queue or after
    /// `after`.
    pub fn oldest(
        conn: &mut DbConnection,
        after: Option<QueuePosition>,
        limit: i64,
    ) -> QueryResult<Vec<Self>> {
        let mut query = schema::changepoint_pending::table
            .order((
                schema::changepoint_pending::created,
                schema::changepoint_pending::report_id,
            ))
            .select((
                schema::changepoint_pending::id,
                schema::changepoint_pending::report_id,
                schema::changepoint_pending::stamp,
                schema::changepoint_pending::created,
            ))
            .limit(limit)
            .into_boxed();
        if let Some(QueuePosition { created, report_id }) = after {
            query = query.filter(
                schema::changepoint_pending::created.gt(created).or(
                    schema::changepoint_pending::created
                        .eq(created)
                        .and(schema::changepoint_pending::report_id.gt(report_id)),
                ),
            );
        }
        query.load(conn)
    }

    /// The number of reports left to scan.
    pub fn count(conn: &mut DbConnection) -> QueryResult<i64> {
        schema::changepoint_pending::table.count().get_result(conn)
    }

    /// Where the row stands in the queue.
    pub fn position(&self) -> QueuePosition {
        QueuePosition {
            created: self.created,
            report_id: self.report_id,
        }
    }

    /// Delete the row once every line of the report is scanned, unless the report wrote it again
    /// since it was read.
    /// Returns the number of rows deleted, which is 0 for a report written again, or with none.
    pub fn delete(&self, conn: &mut DbConnection) -> QueryResult<usize> {
        diesel::delete(
            schema::changepoint_pending::table
                .filter(schema::changepoint_pending::id.eq(self.id))
                .filter(schema::changepoint_pending::stamp.eq(self.stamp)),
        )
        .execute(conn)
    }

    /// The lines of the report that a changepoint model watches now, each once, in the order the
    /// report wrote them, or none for a report that is gone.
    pub fn lines(
        conn: &mut DbConnection,
        report_id: ReportId,
    ) -> QueryResult<Option<Vec<WatchedLine>>> {
        let report = schema::report::table
            .inner_join(schema::head::table)
            .filter(schema::report::id.eq(report_id))
            .select((
                schema::report::project_id,
                schema::report::head_id,
                schema::head::branch_id,
                schema::report::testbed_id,
                schema::report::spec_id,
            ))
            .first::<(ProjectId, HeadId, BranchId, TestbedId, Option<SpecId>)>(conn)
            .optional()?;
        let Some((project_id, head_id, branch_id, testbed_id, spec_id)) = report else {
            return Ok(None);
        };
        let watches = ChangepointWatch::load(conn, branch_id, testbed_id)?;
        if watches.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let metrics = schema::metric::table
            .inner_join(schema::report_benchmark::table.inner_join(schema::variant::table))
            .filter(schema::report_benchmark::report_id.eq(report_id))
            .order((
                schema::report_benchmark::iteration,
                schema::report_benchmark::id,
                schema::metric::id,
            ))
            .select((
                schema::report_benchmark::benchmark_id,
                schema::report_benchmark::variant_id,
                schema::variant::parameters,
                schema::metric::measure_id,
                schema::metric::name,
            ))
            .load::<(BenchmarkId, VariantId, ParameterSet, MeasureId, MetricName)>(conn)?;

        let mut seen = HashSet::new();
        let mut lines = Vec::new();
        for (benchmark_id, variant_id, parameters, measure_id, metric) in metrics {
            let Some(watches) = watches.get(&measure_id) else {
                continue;
            };
            for watch in watches {
                if !watch.watches_line(&parameters, &metric) {
                    continue;
                }
                let found = WatchedLine {
                    line: ChangepointLine {
                        project_id,
                        head_id,
                        testbed_id,
                        spec_id,
                        benchmark_id,
                        variant_id,
                        measure_id,
                        metric: metric.clone(),
                    },
                    threshold_id: watch.threshold_id,
                };
                if seen.insert(found.clone()) {
                    lines.push(found);
                }
            }
        }
        Ok(Some(lines))
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{DateTime, MetricName, ModelTest, ParameterFilter, ParameterSet};
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use pretty_assertions::assert_eq;

    use super::PendingReport;
    use crate::{
        context::DbConnection,
        macros::sql::last_insert_rowid,
        model::project::{
            ProjectId,
            branch::{head::HeadId, version::VersionId},
            report::ReportId,
            testbed::TestbedId,
            threshold::{ThresholdId, changepoint_scan::WatchedLine, model::ModelId},
        },
        schema,
        test_util::{
            CreateSpecArgs, create_base_entities, create_branch_with_head,
            create_changepoint_fixture, create_measure, create_named_metric, create_report,
            create_report_benchmark_for_variant, create_spec, create_threshold_with_dimensions,
            create_variant, set_report_spec, setup_test_db,
        },
    };

    fn set(json: &str) -> ParameterSet {
        json.parse().expect("a set")
    }

    /// 4 reports on one line, none of them queued.
    fn reports(conn: &mut DbConnection) -> [ReportId; 4] {
        let base = create_base_entities(conn);
        let branch = create_branch_with_head(
            conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000011",
        );
        let fixture = create_changepoint_fixture(conn, base.project_id, branch, 0);
        [1, 2, 3, 4].map(|number| {
            create_report(
                conn,
                &format!("00000000-0000-0000-0e00-{number:012}"),
                fixture.line.project_id,
                fixture.line.head_id,
                fixture.version_id,
                fixture.line.testbed_id,
            )
        })
    }

    fn at(seconds: i64) -> DateTime {
        DateTime::try_from(DateTime::TEST.timestamp() + seconds).expect("a time")
    }

    // Kills a queue read newest first, in the order the rows were written rather than by their
    // time, with ties out of report order, past its limit, or that reads a row again after its
    // position.
    #[test]
    fn the_queue_is_read_oldest_first_a_page_at_a_time() {
        let mut conn = setup_test_db();
        let [first, second, third, fourth] = reports(&mut conn);
        for (report_id, created) in [
            (fourth, at(1)),
            (third, at(0)),
            (second, at(1)),
            (first, at(2)),
        ] {
            PendingReport::insert(&mut conn, report_id, created).expect("Failed to queue a report");
        }

        let page = PendingReport::oldest(&mut conn, None, 3).expect("Failed to read the queue");
        assert_eq!(
            page.iter().map(|row| row.report_id).collect::<Vec<_>>(),
            [third, second, fourth]
        );
        let after = page.last().map(PendingReport::position);
        let rest = PendingReport::oldest(&mut conn, after, 3).expect("Failed to read the queue");
        assert_eq!(
            rest.iter()
                .map(|row| (row.report_id, row.stamp, row.created))
                .collect::<Vec<_>>(),
            [(first, 0, at(2))]
        );
        let after = rest.last().map(PendingReport::position);
        assert_eq!(
            PendingReport::oldest(&mut conn, after, 3).expect("Failed to read the queue"),
            []
        );
    }

    // Kills a row that a later write of the same report does not stamp, that it moves in the
    // queue, and a delete that takes a row the report wrote again after the detector read it, or
    // that leaves a row written no more.
    #[test]
    fn a_row_written_again_after_its_read_stays_until_a_read_of_its_new_stamp() {
        let mut conn = setup_test_db();
        let [report_id, ..] = reports(&mut conn);
        PendingReport::insert(&mut conn, report_id, at(0)).expect("Failed to queue a report");
        let [read] = PendingReport::oldest(&mut conn, None, 1)
            .expect("Failed to read the queue")
            .try_into()
            .expect("1 row");

        PendingReport::insert(&mut conn, report_id, at(5)).expect("Failed to queue a report");
        assert_eq!(read.delete(&mut conn), Ok(0));
        let [again] = PendingReport::oldest(&mut conn, None, 1)
            .expect("Failed to read the queue")
            .try_into()
            .expect("1 row");
        assert_eq!(
            (again.id, again.report_id, again.stamp, again.created),
            (read.id, report_id, 1, at(0))
        );
        assert_eq!(again.delete(&mut conn), Ok(1));
        assert_eq!(
            PendingReport::oldest(&mut conn, None, 1).expect("Failed to read the queue"),
            []
        );
    }

    // Kills a report's lines that leave out a threshold's variant filter, its metric name, the
    // report's spec, or a later iteration, that hold a line twice or out of the report's order, or
    // that name a line of a measure no threshold watches, and a report that is gone read as one
    // with no line.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "a report with 2 thresholds, 2 variants, a spec, and 2 iterations"
    )]
    fn a_reports_lines_are_those_a_model_watches_each_once_in_the_reports_order() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000011",
        );
        // A threshold that watches the `value` of every variant of the measure.
        let fixture = create_changepoint_fixture(&mut conn, base.project_id, branch, 0);
        // A threshold that watches the `p99` of the variants of size 1 only.
        let p99: MetricName = "p99".parse().expect("a metric name");
        let sized = create_threshold_with_dimensions(
            &mut conn,
            base.project_id,
            branch.branch_id,
            fixture.line.testbed_id,
            Some(ParameterFilter::new(vec![set(r#"{"size": 1}"#)])),
            fixture.line.measure_id,
            Some(p99.clone()),
            "00000000-0000-0000-0e00-000000000001",
        );
        diesel::insert_into(schema::model::table)
            .values((
                schema::model::uuid.eq("00000000-0000-0000-0e00-000000000002"),
                schema::model::threshold_id.eq(sized),
                schema::model::test.eq(ModelTest::Changepoint),
                schema::model::max_sample_size.eq(50),
                schema::model::upper_boundary.eq(0.05),
                schema::model::significance.eq(0.001),
                schema::model::confirmations.eq(5),
                schema::model::created.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert a changepoint model");
        let model_id: ModelId = diesel::select(last_insert_rowid())
            .get_result(&mut conn)
            .expect("Failed to get the model id");
        diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(sized)))
            .set(schema::threshold::changepoint_model_id.eq(model_id))
            .execute(&mut conn)
            .expect("Failed to fill the changepoint slot");
        let unwatched = create_measure(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0e00-000000000003",
            "unwatched",
            "unwatched",
        );
        let benchmark_id = fixture.line.benchmark_id;
        let small = create_variant(&mut conn, benchmark_id, &set(r#"{"size": 1}"#));
        let large = create_variant(&mut conn, benchmark_id, &set(r#"{"size": 2}"#));
        let spec_id = create_spec(
            &mut conn,
            CreateSpecArgs {
                uuid: "00000000-0000-0000-0e00-000000000004",
                name: "spec",
                slug: "spec",
                os: "linux",
                architecture: "x86_64",
                cpu: 4,
                memory: 8,
                disk: 64,
                network: false,
            },
        );
        let report_id = create_report(
            &mut conn,
            "00000000-0000-0000-0e00-000000000005",
            fixture.line.project_id,
            fixture.line.head_id,
            fixture.version_id,
            fixture.line.testbed_id,
        );
        set_report_spec(&mut conn, report_id, spec_id);
        let mut uuids = 5;
        let mut uuid = || {
            uuids += 1;
            format!("00000000-0000-0000-0e00-{uuids:012}")
        };
        for iteration in 0..2 {
            for variant_id in [small, large] {
                let report_benchmark_id = create_report_benchmark_for_variant(
                    &mut conn,
                    &uuid(),
                    report_id,
                    iteration,
                    benchmark_id,
                    variant_id,
                );
                for (measure_id, metric) in [
                    (fixture.line.measure_id, MetricName::value()),
                    (fixture.line.measure_id, p99.clone()),
                    (unwatched, MetricName::value()),
                ] {
                    create_named_metric(
                        &mut conn,
                        &uuid(),
                        report_benchmark_id,
                        measure_id,
                        &metric,
                        1.0,
                    );
                }
            }
        }

        let line = |variant_id, metric: &MetricName, threshold_id: ThresholdId| {
            let mut line = fixture.line.clone();
            line.spec_id = Some(spec_id);
            line.variant_id = variant_id;
            line.metric = metric.clone();
            WatchedLine { line, threshold_id }
        };
        assert_eq!(
            PendingReport::lines(&mut conn, report_id).expect("Failed to read the lines"),
            Some(vec![
                line(small, &MetricName::value(), fixture.threshold_id),
                line(small, &p99, sized),
                line(large, &MetricName::value(), fixture.threshold_id),
            ])
        );
        assert_eq!(
            PendingReport::lines(&mut conn, ReportId::from_raw(i32::MAX))
                .expect("Failed to read the lines"),
            None
        );
    }

    // Kills a delete that names a row by its report, which takes the row of a later report that
    // SQLite gives the id of a report deleted while the task held its row.
    #[test]
    fn a_row_of_a_report_that_takes_a_deleted_reports_id_stays() {
        let mut conn = setup_test_db();
        let [.., newest] = reports(&mut conn);
        PendingReport::insert(&mut conn, newest, at(0)).expect("Failed to queue a report");
        let [read] = PendingReport::oldest(&mut conn, None, 1)
            .expect("Failed to read the queue")
            .try_into()
            .expect("1 row");
        let (project_id, head_id, version_id, testbed_id) = schema::report::table
            .filter(schema::report::id.eq(newest))
            .select((
                schema::report::project_id,
                schema::report::head_id,
                schema::report::version_id,
                schema::report::testbed_id,
            ))
            .first::<(ProjectId, HeadId, VersionId, TestbedId)>(&mut conn)
            .expect("Failed to read the report");
        diesel::delete(schema::changepoint_pending::table)
            .execute(&mut conn)
            .expect("Failed to delete the row with its report");
        diesel::delete(schema::report::table.filter(schema::report::id.eq(newest)))
            .execute(&mut conn)
            .expect("Failed to delete the report");
        let next = create_report(
            &mut conn,
            "00000000-0000-0000-0e00-000000000999",
            project_id,
            head_id,
            version_id,
            testbed_id,
        );
        assert_eq!(
            next, newest,
            "SQLite gives the deleted id to the next report"
        );
        PendingReport::insert(&mut conn, next, at(30)).expect("Failed to queue a report");

        assert_eq!(read.delete(&mut conn), Ok(0));
        assert_eq!(
            PendingReport::oldest(&mut conn, None, 1)
                .expect("Failed to read the queue")
                .iter()
                .map(|row| (row.report_id, row.stamp, row.created))
                .collect::<Vec<_>>(),
            [(next, 0, at(30))]
        );
    }

    // Kills a count that is not the number of rows in the queue, as one of its distinct stamps, of
    // which 2 rows here share one.
    #[test]
    fn the_count_is_the_number_of_reports_in_the_queue() {
        let mut conn = setup_test_db();
        let [first, second, third, _] = reports(&mut conn);
        assert_eq!(PendingReport::count(&mut conn), Ok(0));
        for report_id in [first, second, third, first] {
            PendingReport::insert(&mut conn, report_id, at(0)).expect("Failed to queue a report");
        }
        assert_eq!(PendingReport::count(&mut conn), Ok(3));
    }
}
