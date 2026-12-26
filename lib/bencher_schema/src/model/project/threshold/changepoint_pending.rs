//! The detector's queue: the reports whose lines it has still to scan.
//!
//! A report whose lines a changepoint model watches writes a row in its own transaction, and the
//! detector deletes it once every line of the report is scanned, so a restart at any step leaves
//! the report to be scanned at the next start.

use std::{cmp::Ordering, collections::HashMap};

use bencher_json::{DateTime, MetricName, ParameterSet};
use diesel::{
    BoolExpressionMethods as _, Connection as _, ExpressionMethods as _, OptionalExtension as _,
    QueryDsl as _, QueryResult, RunQueryDsl,
    connection::DefaultLoadingMode,
    dsl::sql,
    query_builder::{AstPass, Query, QueryFragment, QueryId},
    sql_types::{BigInt, Bool, Integer, Text},
    sqlite::Sqlite,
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
    pub scope: ReportScope,
}

/// What every line of a report shares. Lines sort by it first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, diesel::Queryable)]
pub struct ReportScope {
    pub project_id: ProjectId,
    pub head_id: HeadId,
    pub testbed_id: TestbedId,
    pub spec_id: Option<SpecId>,
}

/// A page of the lines of a report that a changepoint model watches now, each once, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinesPage {
    pub lines: Vec<WatchedLine>,
    /// The line the next page starts after, which a model may not watch, or none on the last page.
    pub next: Option<WatchedLine>,
}

/// The projects with reports left to scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingProjects {
    /// Each project with where its newest report stands, in the order of their oldest reports.
    pub projects: Vec<(ProjectId, QueuePosition)>,
    /// The number of reports of them all.
    pub reports: usize,
}

/// Where a row stands in the queue, which is oldest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, diesel::Queryable)]
pub struct QueuePosition {
    created: DateTime,
    report_id: ReportId,
}

impl QueuePosition {
    /// The position as a key that sorts in queue order.
    fn key(self) -> (i64, ReportId) {
        (self.created.timestamp(), self.report_id)
    }
}

impl PartialOrd for QueuePosition {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueuePosition {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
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

    /// The projects with reports left to scan.
    pub fn projects(conn: &mut DbConnection) -> QueryResult<PendingProjects> {
        let mut pending = PendingProjects::default();
        let mut indexes = HashMap::new();
        let rows = schema::changepoint_pending::table
            .inner_join(schema::report::table)
            .order((
                schema::changepoint_pending::created,
                schema::changepoint_pending::report_id,
            ))
            .select((
                schema::report::project_id,
                (
                    schema::changepoint_pending::created,
                    schema::changepoint_pending::report_id,
                ),
            ))
            .load_iter::<(ProjectId, QueuePosition), DefaultLoadingMode>(conn)?;
        for row in rows {
            let (project_id, position) = row?;
            pending.reports = pending.reports.saturating_add(1);
            let index = *indexes
                .entry(project_id)
                .or_insert_with(|| pending.projects.len());
            if let Some((_, newest)) = pending.projects.get_mut(index) {
                *newest = position;
            } else {
                pending.projects.push((project_id, position));
            }
        }
        Ok(pending)
    }

    /// Up to `limit` reports of the project left to scan, oldest first, from its first or after
    /// `after`, up to and with `newest`, and with at most `metrics` metrics in all, of any name, or
    /// 1 report.
    pub fn oldest(
        conn: &mut DbConnection,
        project_id: ProjectId,
        after: Option<QueuePosition>,
        newest: QueuePosition,
        limit: i64,
        metrics: i64,
    ) -> QueryResult<Vec<Self>> {
        let mut query = schema::changepoint_pending::table
            .inner_join(schema::report::table)
            // The unary `+` holds the read to the queue, not to every report of the project.
            .filter(sql::<Bool>("+report.project_id = ").bind::<Integer, _>(project_id))
            .filter(schema::changepoint_pending::created.le(newest.created))
            .order((
                schema::changepoint_pending::created,
                schema::changepoint_pending::report_id,
            ))
            .select((
                schema::changepoint_pending::id,
                schema::changepoint_pending::report_id,
                schema::changepoint_pending::stamp,
                schema::changepoint_pending::created,
                (
                    schema::report::project_id,
                    schema::report::head_id,
                    schema::report::testbed_id,
                    schema::report::spec_id,
                ),
            ))
            .limit(limit)
            .into_boxed();
        if let Some(QueuePosition { created, report_id }) = after {
            query = query
                .filter(schema::changepoint_pending::created.ge(created))
                .filter(
                    schema::changepoint_pending::created
                        .gt(created)
                        .or(schema::changepoint_pending::report_id.gt(report_id)),
                );
        }
        let mut reports = Vec::new();
        let mut read: i64 = 0;
        for report in query.load::<Self>(conn)? {
            if report.position() > newest {
                break;
            }
            read = read.saturating_add(report.metrics(conn)?);
            if !reports.is_empty() && read > metrics {
                break;
            }
            reports.push(report);
        }
        Ok(reports)
    }

    /// The number of metrics that a read of the report's lines goes through: every one of them,
    /// whatever its measure and name, and 1 for a benchmark with none.
    fn metrics(&self, conn: &mut DbConnection) -> QueryResult<i64> {
        schema::report_benchmark::table
            .left_join(schema::metric::table)
            .filter(schema::report_benchmark::report_id.eq(self.report_id))
            .count()
            .get_result(conn)
    }

    /// Every report left to scan, by project and oldest first within one.
    #[cfg(test)]
    pub(crate) fn queued(conn: &mut DbConnection) -> Vec<Self> {
        let PendingProjects { projects, .. } =
            Self::projects(conn).expect("Failed to read the projects");
        projects
            .into_iter()
            .flat_map(|(project_id, newest)| {
                Self::oldest(conn, project_id, None, newest, i64::MAX, i64::MAX)
                    .expect("Failed to read the reports of a project")
            })
            .collect()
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

    /// Up to `limit` lines of the report, from its first or after `after`, which may be a line of an
    /// earlier scope, or none for a report that is gone, whose row goes with it.
    pub fn lines(
        &self,
        conn: &mut DbConnection,
        after: Option<&WatchedLine>,
        limit: usize,
    ) -> QueryResult<Option<LinesPage>> {
        let Self {
            id,
            report_id,
            stamp: _,
            created: _,
            scope:
                ReportScope {
                    project_id,
                    head_id,
                    testbed_id,
                    spec_id,
                },
        } = *self;
        // Every line of the report is after a line of an earlier scope.
        let after = after.filter(|after| after.scope() == self.scope);
        // 1 snapshot, so every metric read has a threshold that watches it.
        conn.transaction(|conn| {
            let Some(branch_id) = schema::changepoint_pending::table
                .inner_join(schema::report::table.inner_join(schema::head::table))
                .filter(schema::changepoint_pending::id.eq(id))
                .select(schema::head::branch_id)
                .first::<BranchId>(conn)
                .optional()?
            else {
                return Ok(None);
            };
            // The metric that `after` is on is read again for the rest of its thresholds, so a page
            // takes 1 more, and always gets past it.
            let metrics_limit = limit.saturating_add(1);
            let metrics = WatchedMetrics {
                report_id,
                branch_id,
                testbed_id,
                after,
                limit: i64::try_from(metrics_limit).unwrap_or(i64::MAX),
            }
            .load::<(BenchmarkId, VariantId, MeasureId, MetricName)>(conn)?;

            let mut page = LinesPage {
                next: None,
                lines: Vec::new(),
            };
            let is_last = metrics.len() < metrics_limit;
            let mut last = None;
            let mut variant: Option<(VariantId, ParameterSet)> = None;
            for (benchmark_id, variant_id, measure_id, metric) in metrics {
                let parameters = match variant.take() {
                    Some((read_id, parameters)) if read_id == variant_id => parameters,
                    _ => schema::variant::table
                        .filter(schema::variant::id.eq(variant_id))
                        .select(schema::variant::parameters)
                        .first(conn)?,
                };
                let line = ChangepointLine {
                    project_id,
                    head_id,
                    testbed_id,
                    spec_id,
                    benchmark_id,
                    variant_id,
                    measure_id,
                    metric,
                };
                for watch in ChangepointWatch::of_line(conn, branch_id, &line)? {
                    let watched = WatchedLine {
                        line: line.clone(),
                        threshold_id: watch.threshold_id,
                    };
                    if after.is_some_and(|after| watched <= *after) {
                        continue;
                    }
                    if page.lines.len() >= limit {
                        page.next = last;
                        return Ok(Some(page));
                    }
                    if watch.watches(&parameters) {
                        page.lines.push(watched.clone());
                    }
                    last = Some(watched);
                }
                variant = Some((variant_id, parameters));
            }
            if !is_last {
                page.next = last;
            }
            Ok(Some(page))
        })
    }
}

/// The metrics of a report that a changepoint model may watch by their measure and name, each once
/// however many iterations hold it, in the order of their lines, from the one that `after` is on.
struct WatchedMetrics<'a> {
    report_id: ReportId,
    branch_id: BranchId,
    testbed_id: TestbedId,
    after: Option<&'a WatchedLine>,
    limit: i64,
}

impl Query for WatchedMetrics<'_> {
    type SqlType = (Integer, Integer, Integer, Text);
}

impl QueryId for WatchedMetrics<'_> {
    type QueryId = ();
    // The start changes the SQL, so the prepared statement cache has to key on the text it builds
    // rather than on this type.
    const HAS_STATIC_QUERY_ID: bool = false;
}

impl<Conn> RunQueryDsl<Conn> for WatchedMetrics<'_> {}

impl QueryFragment<Sqlite> for WatchedMetrics<'_> {
    // The cross join holds the read to the report's own rows, and the unary `+` holds the read of
    // each to 1 seek, however many thresholds the branch has.
    fn walk_ast<'b>(&'b self, mut pass: AstPass<'_, 'b, Sqlite>) -> QueryResult<()> {
        let Self {
            report_id,
            branch_id,
            testbed_id,
            after,
            limit,
        } = self;
        pass.push_sql(
            "SELECT DISTINCT report_benchmark.benchmark_id, report_benchmark.variant_id, \
             metric.measure_id, metric.name \
             FROM report_benchmark CROSS JOIN metric \
             WHERE report_benchmark.report_id = ",
        );
        pass.push_bind_param::<Integer, _>(report_id)?;
        pass.push_sql(
            " AND metric.report_benchmark_id = report_benchmark.id \
             AND (+metric.measure_id, +metric.name) IN (\
             SELECT threshold.measure_id, COALESCE(threshold.metric, 'value') FROM threshold \
             WHERE threshold.changepoint_model_id IS NOT NULL AND threshold.branch_id = ",
        );
        pass.push_bind_param::<Integer, _>(branch_id)?;
        pass.push_sql(" AND threshold.testbed_id = ");
        pass.push_bind_param::<Integer, _>(testbed_id)?;
        pass.push_sql(")");
        if let Some(WatchedLine {
            line:
                ChangepointLine {
                    benchmark_id,
                    variant_id,
                    measure_id,
                    metric,
                    ..
                },
            threshold_id: _,
        }) = after
        {
            // The first term leaves out a row before the read of its metrics.
            pass.push_sql(" AND report_benchmark.benchmark_id >= ");
            pass.push_bind_param::<Integer, _>(benchmark_id)?;
            pass.push_sql(
                " AND (report_benchmark.benchmark_id, report_benchmark.variant_id, \
                 metric.measure_id, metric.name) >= (",
            );
            pass.push_bind_param::<Integer, _>(benchmark_id)?;
            pass.push_sql(", ");
            pass.push_bind_param::<Integer, _>(variant_id)?;
            pass.push_sql(", ");
            pass.push_bind_param::<Integer, _>(measure_id)?;
            pass.push_sql(", ");
            pass.push_bind_param::<Text, _>(metric)?;
            pass.push_sql(")");
        }
        pass.push_sql(" ORDER BY 1, 2, 3, 4 LIMIT ");
        pass.push_bind_param::<BigInt, _>(limit)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{DateTime, MetricName, ModelTest, ParameterFilter, ParameterSet};
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use pretty_assertions::assert_eq;

    use super::{LinesPage, PendingProjects, PendingReport};
    use crate::{
        context::DbConnection,
        macros::sql::last_insert_rowid,
        model::{
            organization::OrganizationId,
            project::{
                ProjectId,
                benchmark::BenchmarkId,
                branch::{head::HeadId, version::VersionId},
                measure::MeasureId,
                report::ReportId,
                testbed::TestbedId,
                threshold::{ThresholdId, changepoint_scan::WatchedLine, model::ModelId},
                variant::VariantId,
            },
        },
        schema,
        test_util::{
            CreateSpecArgs, create_base_entities, create_branch_with_head,
            create_changepoint_fixture, create_measure, create_named_metric, create_report,
            create_report_benchmark_for_variant, create_spec, create_testbed,
            create_threshold_with_dimensions, create_variant, set_report_spec, setup_test_db,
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

    /// Move the reports to a second project.
    fn move_to_another_project(conn: &mut DbConnection, reports: &[ReportId]) -> ProjectId {
        let organization_id: OrganizationId = schema::project::table
            .select(schema::project::organization_id)
            .first(conn)
            .expect("Failed to read the organization");
        diesel::insert_into(schema::project::table)
            .values((
                schema::project::uuid.eq("00000000-0000-0000-0e00-000000000100"),
                schema::project::organization_id.eq(organization_id),
                schema::project::name.eq("Another"),
                schema::project::slug.eq("another"),
                schema::project::visibility.eq(0),
                schema::project::created.eq(DateTime::TEST),
                schema::project::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .expect("Failed to insert a project");
        let project_id: ProjectId = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("Failed to get the project id");
        diesel::update(schema::report::table.filter(schema::report::id.eq_any(reports)))
            .set(schema::report::project_id.eq(project_id))
            .execute(conn)
            .expect("Failed to move the reports");
        project_id
    }

    // Kills the reports of a project read newest first, in the order the rows were written rather
    // than by their time, with ties out of report order, past the limit, past the newest, that are
    // read again after their position, or that hold a report of another project.
    #[test]
    fn a_projects_reports_are_read_oldest_first_a_batch_at_a_time() {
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
        let [(project_id, newest)] = PendingReport::projects(&mut conn)
            .expect("Failed to read the projects")
            .projects
            .try_into()
            .expect("1 project");
        let read = |conn: &mut DbConnection, after: Option<&PendingReport>, newest, limit| {
            let after = after.map(PendingReport::position);
            PendingReport::oldest(conn, project_id, after, newest, limit, i64::MAX)
                .expect("Failed to read the queue")
        };
        let ids = |reports: &[PendingReport]| {
            reports
                .iter()
                .map(|report| report.report_id)
                .collect::<Vec<_>>()
        };

        let batch = read(&mut conn, None, newest, 3);
        assert_eq!(ids(&batch), [third, second, fourth]);
        let rest = read(&mut conn, batch.last(), newest, 3);
        assert_eq!(
            rest.iter()
                .map(|row| (row.report_id, row.stamp, row.created))
                .collect::<Vec<_>>(),
            [(first, 0, at(2))]
        );
        assert_eq!(read(&mut conn, rest.last(), newest, 3), []);
        // The rest of a time that 2 reports share, and the reports up to the first of them.
        assert_eq!(
            ids(&read(&mut conn, batch.get(1), newest, 3)),
            [fourth, first]
        );
        assert_eq!(
            ids(&read(&mut conn, None, batch[1].position(), 3)),
            [third, second]
        );

        move_to_another_project(&mut conn, &[third, fourth]);
        assert_eq!(ids(&read(&mut conn, None, newest, 3)), [second, first]);
    }

    // Kills a batch with more metrics than its limit, one that counts only the metrics named `value`
    // or no benchmark with no metric, one that skips a report to take a later one, and one with no
    // report when the first alone is past the limit.
    #[test]
    fn a_batch_ends_before_the_report_that_takes_it_past_its_metrics() {
        let mut conn = setup_test_db();
        let ids = reports(&mut conn);
        let (benchmark_id, variant_id) = schema::variant::table
            .select((schema::variant::benchmark_id, schema::variant::id))
            .first::<(BenchmarkId, VariantId)>(&mut conn)
            .expect("Failed to read the variant");
        let measure_id = schema::measure::table
            .select(schema::measure::id)
            .first::<MeasureId>(&mut conn)
            .expect("Failed to read the measure");
        let mut uuids = 100;
        let mut uuid = || {
            uuids += 1;
            format!("00000000-0000-0000-0e00-{uuids:012}")
        };
        // The names of the metrics in each iteration of a report: 5, 4, 3, and 1 to read.
        let names: [&[&[&str]]; 4] = [
            &[&["p50", "p90", "p95", "p99", "value"]],
            &[&["p50", "p99"], &["p50", "p99"]],
            &[&[], &["p99"], &[]],
            &[&["value"]],
        ];
        for (created, (report_id, iterations)) in (0..).zip(ids.into_iter().zip(names)) {
            PendingReport::insert(&mut conn, report_id, at(created))
                .expect("Failed to queue a report");
            for (iteration, names) in (0..).zip(iterations) {
                let report_benchmark_id = create_report_benchmark_for_variant(
                    &mut conn,
                    &uuid(),
                    report_id,
                    iteration,
                    benchmark_id,
                    variant_id,
                );
                for name in *names {
                    create_named_metric(
                        &mut conn,
                        &uuid(),
                        report_benchmark_id,
                        measure_id,
                        &name.parse().expect("a metric name"),
                        1.0,
                    );
                }
            }
        }
        let rows = PendingReport::queued(&mut conn);
        let newest = rows[3].position();
        for (after, metrics, batch) in [
            (None, 13, &rows[..]),
            (None, 12, &rows[..3]),
            (None, 11, &rows[..2]),
            (None, 9, &rows[..2]),
            (None, 8, &rows[..1]),
            (None, 1, &rows[..1]),
            (Some(rows[0].position()), 4, &rows[1..2]),
        ] {
            let project_id = rows[0].scope.project_id;
            assert_eq!(
                PendingReport::oldest(&mut conn, project_id, after, newest, 64, metrics)
                    .expect("Failed to read the queue"),
                batch,
                "after {after:?} with {metrics}"
            );
        }
    }

    // Kills a row that a later write of the same report does not stamp, that it moves in the
    // queue, and a delete that takes a row the report wrote again after the detector read it, or
    // that leaves a row written no more.
    #[test]
    fn a_row_written_again_after_its_read_stays_until_a_read_of_its_new_stamp() {
        let mut conn = setup_test_db();
        let [report_id, ..] = reports(&mut conn);
        PendingReport::insert(&mut conn, report_id, at(0)).expect("Failed to queue a report");
        let [read] = PendingReport::queued(&mut conn).try_into().expect("1 row");

        PendingReport::insert(&mut conn, report_id, at(5)).expect("Failed to queue a report");
        assert_eq!(read.delete(&mut conn), Ok(0));
        let [again] = PendingReport::queued(&mut conn).try_into().expect("1 row");
        assert_eq!(
            (again.id, again.report_id, again.stamp, again.created),
            (read.id, report_id, 1, at(0))
        );
        assert_eq!(again.delete(&mut conn), Ok(1));
        assert_eq!(PendingReport::queued(&mut conn), []);
    }

    /// Fill the changepoint slot of a threshold.
    fn watch_changepoints(conn: &mut DbConnection, threshold_id: ThresholdId, label: u8) {
        diesel::insert_into(schema::model::table)
            .values((
                schema::model::uuid.eq(format!("00000000-0000-0000-0e0{label}-000000000002")),
                schema::model::threshold_id.eq(threshold_id),
                schema::model::test.eq(ModelTest::Changepoint),
                schema::model::max_sample_size.eq(50),
                schema::model::upper_boundary.eq(0.05),
                schema::model::significance.eq(0.001),
                schema::model::confirmations.eq(5),
                schema::model::created.eq(DateTime::TEST),
            ))
            .execute(conn)
            .expect("Failed to insert a changepoint model");
        let model_id: ModelId = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("Failed to get the model id");
        diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(threshold_id)))
            .set(schema::threshold::changepoint_model_id.eq(model_id))
            .execute(conn)
            .expect("Failed to fill the changepoint slot");
    }

    /// The row of a report, queued if it is not yet.
    fn row(conn: &mut DbConnection, report_id: ReportId) -> PendingReport {
        PendingReport::insert(conn, report_id, at(0)).expect("Failed to queue a report");
        PendingReport::queued(conn)
            .into_iter()
            .find(|row| row.report_id == report_id)
            .expect("a row")
    }

    /// The lines of a report, read in at most `max_pages` pages of up to `limit`.
    fn lines_in_pages(
        conn: &mut DbConnection,
        row: &PendingReport,
        limit: usize,
        max_pages: usize,
    ) -> Vec<WatchedLine> {
        let mut read = Vec::new();
        let mut after = None;
        for _ in 0..max_pages {
            let LinesPage { lines, next } = row
                .lines(conn, after.as_ref(), limit)
                .expect("Failed to read the lines")
                .expect("a report");
            assert!(lines.len() <= limit, "{} lines at {limit}", lines.len());
            read.extend(lines);
            after = next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(after, None, "limit {limit}");
        read
    }

    // Kills a report's lines that leave out a threshold's variant filter, its metric name, the
    // report's spec, or a later iteration, that hold a line twice or out of order, or that name a
    // line of a measure no threshold watches, a page that is cut within the thresholds of a metric
    // and loses the rest of them, that starts again at its first line, that ends at a metric whose
    // thresholds all leave its variant out, that is past its limit, or that starts after the
    // benchmark of a line of an earlier scope, and a report that is gone read as one with no line.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "a report with 5 thresholds, 2 variants, a spec, and 2 iterations"
    )]
    fn the_pages_of_a_report_hold_each_line_a_model_watches_once_in_order() {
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
        // Thresholds that watch the `p99` of size 1, the `value` of size 2, the `z99` of size 3,
        // which no variant has, and the `value` of every variant again. An index holds the last
        // before the one of size 2, which is older.
        let [p99, z99] =
            ["p99", "z99"].map(|name| name.parse::<MetricName>().expect("a metric name"));
        let [small_p99, large_value, _, every_value] = [
            (1, r#"{"size": 1}"#, &p99),
            (2, r#"{"size": 2}"#, &MetricName::value()),
            (3, r#"{"size": 3}"#, &z99),
            (4, "{}", &MetricName::value()),
        ]
        .map(|(label, size, metric)| {
            let threshold_id = create_threshold_with_dimensions(
                &mut conn,
                base.project_id,
                branch.branch_id,
                fixture.line.testbed_id,
                Some(ParameterFilter::new(vec![set(size)])),
                fixture.line.measure_id,
                Some(metric.clone()),
                &format!("00000000-0000-0000-0e0{label}-000000000001"),
            );
            watch_changepoints(&mut conn, threshold_id, label);
            threshold_id
        });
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
                    (fixture.line.measure_id, z99.clone()),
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
        let lines = [
            line(small, &p99, small_p99),
            line(small, &MetricName::value(), fixture.threshold_id),
            line(small, &MetricName::value(), every_value),
            line(large, &MetricName::value(), fixture.threshold_id),
            line(large, &MetricName::value(), large_value),
            line(large, &MetricName::value(), every_value),
        ];
        let row = row(&mut conn, report_id);
        for limit in 1..=lines.len() + 1 {
            // A page can hold no line, so the pages are at most the metrics that a model may watch
            // and 1 more for each line.
            let read = lines_in_pages(&mut conn, &row, limit, 6 + lines.len());
            assert_eq!(read, lines, "limit {limit}");
        }
        let mut earlier = lines[3].clone();
        earlier.line.spec_id = None;
        assert_eq!(
            row.lines(&mut conn, Some(&earlier), lines.len() + 1)
                .expect("Failed to read the lines")
                .expect("a report")
                .lines,
            lines
        );

        diesel::delete(schema::report::table.filter(schema::report::id.eq(report_id)))
            .execute(&mut conn)
            .expect("Failed to delete the report");
        assert_eq!(
            row.lines(&mut conn, None, lines.len())
                .expect("Failed to read the lines"),
            None
        );
    }

    // Kills a line of another report's metric, or under a threshold of another report's branch, of
    // another branch, testbed, or measure, or with no changepoint model, and a page filled by the
    // metrics that only such thresholds or none watch, which ends the report before its line.
    #[test]
    fn a_report_has_only_the_lines_that_its_own_changepoint_models_watch() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let [branch, other_branch] = [("main", 1), ("other", 2)].map(|(name, label)| {
            create_branch_with_head(
                &mut conn,
                base.project_id,
                &format!("00000000-0000-0000-0000-0000000000{label}0"),
                name,
                name,
                &format!("00000000-0000-0000-0000-0000000000{label}1"),
            )
        });
        let mut uuids = 0;
        let mut uuid = || {
            uuids += 1;
            format!("00000000-0000-0000-0e00-{uuids:012}")
        };
        // Older than the watched measure, so their metrics are read before its metric.
        let old = ["a", "b", "c", "d", "e", "f"]
            .map(|name| create_measure(&mut conn, base.project_id, &uuid(), name, name));
        let fixture = create_changepoint_fixture(&mut conn, base.project_id, branch, 0);
        let testbed = fixture.line.testbed_id;
        let watched = fixture.line.measure_id;
        let other_testbed = create_testbed(&mut conn, base.project_id, &uuid(), "other", "other");
        let elsewhere = create_measure(&mut conn, base.project_id, &uuid(), "g", "g");

        // A page of 1 line reads 2 metrics, so the 2 old measures of a row can fill one, and so can
        // the 2 names of the watched measure that no threshold watches.
        let (main, other) = (branch.branch_id, other_branch.branch_id);
        let mut labels = 0;
        for (branch_id, testbed_id, has_changepoint_model, measures) in [
            (main, testbed, false, vec![old[0], old[1], watched]),
            (other, testbed, true, vec![old[2], old[3], watched]),
            (main, other_testbed, true, vec![old[4], old[5], watched]),
            (main, testbed, true, vec![elsewhere]),
        ] {
            for measure_id in measures {
                let threshold_id = create_threshold_with_dimensions(
                    &mut conn,
                    base.project_id,
                    branch_id,
                    testbed_id,
                    Some(ParameterFilter::new(vec![set("{}")])),
                    measure_id,
                    None,
                    &uuid(),
                );
                if has_changepoint_model {
                    labels += 1;
                    watch_changepoints(&mut conn, threshold_id, labels);
                }
            }
        }

        let metrics = old
            .into_iter()
            .map(|measure_id| (measure_id, "value"))
            .chain(["max", "p50", "value"].map(|name| (watched, name)))
            .collect();
        let rows = [
            (other_branch.head_id, vec![(elsewhere, "value")]),
            (branch.head_id, metrics),
        ]
        .map(|(head_id, metrics)| {
            let report_id = create_report(
                &mut conn,
                &uuid(),
                base.project_id,
                head_id,
                fixture.version_id,
                testbed,
            );
            let report_benchmark_id = create_report_benchmark_for_variant(
                &mut conn,
                &uuid(),
                report_id,
                0,
                fixture.line.benchmark_id,
                fixture.line.variant_id,
            );
            for (measure_id, name) in metrics {
                let name = name.parse().expect("a metric name");
                create_named_metric(
                    &mut conn,
                    &uuid(),
                    report_benchmark_id,
                    measure_id,
                    &name,
                    1.0,
                );
            }
            row(&mut conn, report_id)
        });

        let watched_line = WatchedLine {
            line: fixture.line,
            threshold_id: fixture.threshold_id,
        };
        assert_eq!(
            rows.map(|row| lines_in_pages(&mut conn, &row, 1, 1)),
            [vec![], vec![watched_line]]
        );
    }

    // Kills a delete that names a row by its report, which takes the row of a later report that
    // SQLite gives the id of a report deleted while the task held its row.
    #[test]
    fn a_row_of_a_report_that_takes_a_deleted_reports_id_stays() {
        let mut conn = setup_test_db();
        let [.., newest] = reports(&mut conn);
        PendingReport::insert(&mut conn, newest, at(0)).expect("Failed to queue a report");
        let [read] = PendingReport::queued(&mut conn).try_into().expect("1 row");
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
            PendingReport::queued(&mut conn)
                .iter()
                .map(|row| (row.report_id, row.stamp, row.created))
                .collect::<Vec<_>>(),
            [(next, 0, at(30))]
        );
    }

    // Kills projects out of the order of their oldest reports, a project named once for each report,
    // a newest report that is the last one written or an older one, and a count that is not the
    // number of reports, as one of the projects or of the distinct stamps.
    #[test]
    fn the_projects_are_in_the_order_of_their_oldest_reports() {
        let mut conn = setup_test_db();
        let [first, second, third, fourth] = reports(&mut conn);
        assert_eq!(
            PendingReport::projects(&mut conn).expect("Failed to read the projects"),
            PendingProjects::default()
        );
        let another = move_to_another_project(&mut conn, &[second, fourth]);
        for (report_id, created) in [
            (third, at(3)),
            (first, at(1)),
            (fourth, at(2)),
            (second, at(0)),
            (first, at(4)),
        ] {
            PendingReport::insert(&mut conn, report_id, created).expect("Failed to queue a report");
        }

        let PendingProjects { projects, reports } =
            PendingReport::projects(&mut conn).expect("Failed to read the projects");
        let rows = PendingReport::queued(&mut conn);
        let position = |report_id| {
            rows.iter()
                .find(|row| row.report_id == report_id)
                .map(|row| (row.scope.project_id, row.position()))
                .expect("a row")
        };
        assert_eq!(projects, [position(fourth), position(third)]);
        assert_eq!(projects[0].0, another);
        assert_eq!(reports, 4);
    }
}
