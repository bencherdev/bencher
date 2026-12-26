//! The changepoint models that watch lines as they stand now, for a read to name.
//!
//! No row records that a changepoint model watched a report, since the detector reads each line
//! whole, so an older report of a line watched now is watched too.

use std::collections::{HashMap, HashSet};

use bencher_json::{
    MeasureUuid, MetricName, ParameterFilter, ParameterFilters, ParameterSet, ThresholdUuid,
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _, QueryDsl as _,
    QueryResult, RunQueryDsl as _, connection::DefaultLoadingMode,
};

use super::model::ModelId;
use crate::{
    context::DbConnection,
    model::project::{
        branch::{BranchId, head::HeadId},
        measure::MeasureId,
        report::QueryReport,
        testbed::TestbedId,
    },
    schema,
};

/// The most thresholds that are held at once, where each key that a threshold's filter names counts
/// as one more. The thresholds past them watch no line here.
const MAX_THRESHOLDS: usize = 1 << 17;

/// The changepoint models that watch lines of some heads and testbeds, each line's in the order
/// of their thresholds' UUIDs.
#[derive(Debug, Default)]
pub struct ChangepointWatchers {
    /// The branch of each head that is not replaced.
    branches: HashMap<HeadId, BranchId>,
    watchers: HashMap<(BranchId, TestbedId, MeasureUuid), MeasureWatchers>,
    /// How much of [`MAX_THRESHOLDS`] they take.
    thresholds: usize,
}

/// Those of one branch, testbed, and measure.
#[derive(Debug, Default)]
struct MeasureWatchers {
    watchers: Vec<ChangepointWatcher>,
    /// The filter of each of `watchers`.
    filters: ParameterFilters,
}

#[derive(Debug)]
pub struct ChangepointWatcher {
    pub threshold_uuid: ThresholdUuid,
    pub model_id: ModelId,
    pub metric: MetricName,
}

impl ChangepointWatchers {
    /// Every changepoint model on the heads' branches and the testbeds, for `measures` alone when
    /// given. A replaced head has none, since the detector scans no line of it.
    pub fn load(
        conn: &mut DbConnection,
        heads: &[HeadId],
        testbeds: &[TestbedId],
        measures: Option<&[MeasureId]>,
    ) -> QueryResult<Self> {
        let mut watchers = Self::default();
        watchers.read(conn, heads, testbeds, measures)?;
        Ok(watchers)
    }

    /// Every changepoint model on the branch and testbed of each report, where those that several
    /// reports share are read once.
    pub fn of_reports(conn: &mut DbConnection, reports: &[QueryReport]) -> QueryResult<Self> {
        let mut watchers = Self::default();
        let mut read = HashSet::new();
        for report in reports {
            if read.insert((report.head_id, report.testbed_id)) {
                watchers.read(conn, &[report.head_id], &[report.testbed_id], None)?;
            }
        }
        Ok(watchers)
    }

    fn read(
        &mut self,
        conn: &mut DbConnection,
        heads: &[HeadId],
        testbeds: &[TestbedId],
        measures: Option<&[MeasureId]>,
    ) -> QueryResult<()> {
        // Read apart from the thresholds: joined to several heads, SQLite reads every threshold on
        // the testbeds instead of seeking each branch's.
        let heads = schema::head::table
            .filter(schema::head::id.eq_any(heads))
            .filter(schema::head::replaced.is_null())
            .select((schema::head::branch_id, schema::head::id))
            .load::<(BranchId, HeadId)>(conn)?;
        let mut query = schema::threshold::table
            .inner_join(
                schema::measure::table.on(schema::measure::id.eq(schema::threshold::measure_id)),
            )
            .filter(
                schema::threshold::branch_id.eq_any(heads.iter().map(|(branch_id, _)| branch_id)),
            )
            .filter(schema::threshold::testbed_id.eq_any(testbeds))
            .filter(schema::threshold::changepoint_model_id.is_not_null())
            .select((
                schema::threshold::branch_id,
                schema::threshold::testbed_id,
                schema::measure::uuid,
                schema::threshold::uuid,
                schema::threshold::changepoint_model_id.assume_not_null(),
                schema::threshold::parameters,
                schema::threshold::metric,
            ))
            .into_boxed();
        if let Some(measures) = measures {
            // Computed, so SQLite seeks the branches and testbeds and never a measure's every
            // threshold.
            query = query.filter((schema::threshold::measure_id + 0).eq_any(measures));
        }
        // Read a row at a time and in no order, so the read ends with the limit.
        let mut thresholds = Vec::new();
        for threshold in query.load_iter::<(
            BranchId,
            TestbedId,
            MeasureUuid,
            ThresholdUuid,
            ModelId,
            Option<ParameterFilter>,
            Option<MetricName>,
        ), DefaultLoadingMode>(conn)?
        {
            let (branch_id, testbed_id, measure, threshold_uuid, model_id, parameters, metric) =
                threshold?;
            let filter = parameters.unwrap_or_default();
            let keys = filter.sets().iter().flat_map(ParameterSet::keys).count();
            self.thresholds += 1 + keys;
            if self.thresholds > MAX_THRESHOLDS {
                break;
            }
            let watcher = ChangepointWatcher {
                threshold_uuid,
                model_id,
                metric: metric.unwrap_or_else(MetricName::value),
            };
            thresholds.push(((branch_id, testbed_id, measure), watcher, filter));
        }
        thresholds.sort_unstable_by_key(|(_, watcher, _)| watcher.threshold_uuid);
        let mut read: HashMap<_, MeasureWatchers> = HashMap::new();
        for (line, watcher, filter) in thresholds {
            let MeasureWatchers { watchers, filters } = read.entry(line).or_default();
            watchers.push(watcher);
            filters.push(filter);
        }
        self.watchers.extend(read);
        self.branches.extend(
            heads
                .into_iter()
                .map(|(branch_id, head_id)| (head_id, branch_id)),
        );
        Ok(())
    }

    /// The changepoint models that watch one line, by the same rule as the detector.
    pub fn of_line<'a>(
        &'a self,
        head_id: HeadId,
        testbed_id: TestbedId,
        measure: MeasureUuid,
        variant: &ParameterSet,
        metric: &'a MetricName,
    ) -> impl Iterator<Item = &'a ChangepointWatcher> + use<'a> {
        self.branches
            .get(&head_id)
            .and_then(|branch_id| self.watchers.get(&(*branch_id, testbed_id, measure)))
            .map(|MeasureWatchers { watchers, filters }| {
                watchers.iter().zip(filters.matches(variant))
            })
            .into_iter()
            .flatten()
            .filter(|(watcher, matches)| *matches && watcher.metric == *metric)
            .map(|(watcher, _)| watcher)
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        DateTime, MeasureUuid, MetricName, ModelTest, ParameterFilter, ParameterSet, ThresholdUuid,
    };
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _};
    use pretty_assertions::assert_eq;

    use super::{ChangepointWatchers, MAX_THRESHOLDS};
    use crate::{
        context::DbConnection,
        macros::sql::last_insert_rowid,
        model::project::{
            branch::head::HeadId,
            report::{QueryReport, ReportId},
            testbed::TestbedId,
            threshold::{ThresholdId, model::ModelId},
        },
        schema,
        test_util::{
            BranchIds, ChangepointFixture, create_base_entities, create_branch_with_head,
            create_changepoint_fixture, create_report, create_threshold_with_dimensions,
            setup_test_db,
        },
    };

    fn set(json: &str) -> ParameterSet {
        json.parse().expect("a set")
    }

    fn uuid(tail: u8) -> String {
        format!("00000000-0000-0000-0e00-{tail:012}")
    }

    /// Another threshold on the fixture's branch, testbed, and measure, with a changepoint model.
    fn watch(
        conn: &mut DbConnection,
        branch: BranchIds,
        fixture: &ChangepointFixture,
        parameters: Option<ParameterFilter>,
        metric: Option<MetricName>,
        tail: u8,
    ) -> ThresholdId {
        let threshold_id = create_threshold_with_dimensions(
            conn,
            fixture.line.project_id,
            branch.branch_id,
            fixture.line.testbed_id,
            parameters,
            fixture.line.measure_id,
            metric,
            &uuid(tail),
        );
        diesel::insert_into(schema::model::table)
            .values((
                schema::model::uuid.eq(uuid(100 + tail)),
                schema::model::threshold_id.eq(threshold_id),
                schema::model::test.eq(ModelTest::Changepoint),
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
        threshold_id
    }

    fn threshold_uuid(conn: &mut DbConnection, threshold_id: ThresholdId) -> ThresholdUuid {
        schema::threshold::table
            .filter(schema::threshold::id.eq(threshold_id))
            .select(schema::threshold::uuid)
            .first(conn)
            .expect("Failed to read the threshold")
    }

    fn measure_uuid(conn: &mut DbConnection, fixture: &ChangepointFixture) -> MeasureUuid {
        schema::measure::table
            .filter(schema::measure::id.eq(fixture.line.measure_id))
            .select(schema::measure::uuid)
            .first(conn)
            .expect("Failed to read the measure")
    }

    // Kills a watcher that ignores its threshold's variant filter or metric name, its branch, or its
    // testbed, that is read from the metric slot, or that comes out of UUID order.
    #[test]
    fn a_line_is_watched_by_the_changepoint_models_that_scan_it() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let [main, other] = [("main", 1), ("other", 2)].map(|(name, tail)| {
            create_branch_with_head(
                &mut conn,
                base.project_id,
                &uuid(10 * tail),
                name,
                name,
                &uuid(10 * tail + 1),
            )
        });
        let fixture = create_changepoint_fixture(&mut conn, base.project_id, main, 0);
        let elsewhere = create_changepoint_fixture(&mut conn, base.project_id, other, 1);
        let measure = measure_uuid(&mut conn, &fixture);
        let p99: MetricName = "p99".parse().expect("a metric name");
        let small = ParameterFilter::new(vec![set(r#"{"size": 1}"#)]);
        let small_or_huge =
            ParameterFilter::new(vec![set(r#"{"size": 1}"#), set(r#"{"size": 3}"#)]);
        // The 2 on `value` are written last UUID first, so their UUID order is not their row order.
        let sized = watch(&mut conn, main, &fixture, Some(small.clone()), None, 3);
        let either = watch(&mut conn, main, &fixture, Some(small_or_huge), None, 1);
        let sized_p99 = watch(&mut conn, main, &fixture, Some(small), Some(p99.clone()), 2);
        let metric_only = watch(&mut conn, main, &fixture, None, Some(p99.clone()), 4);
        diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(metric_only)))
            .set((
                schema::threshold::changepoint_model_id.eq(None::<ModelId>),
                schema::threshold::model_id.eq(fixture.model_id),
            ))
            .execute(&mut conn)
            .expect("Failed to empty the changepoint slot");

        let heads = [main.head_id, other.head_id];
        let testbeds = [fixture.line.testbed_id, elsewhere.line.testbed_id];
        let watchers =
            ChangepointWatchers::load(&mut conn, &heads, &testbeds, None).expect("Failed to load");
        let of_line = |head_id: HeadId, testbed_id: TestbedId, variant: &str, metric| {
            watchers
                .of_line(head_id, testbed_id, measure, &set(variant), metric)
                .map(|watcher| watcher.threshold_uuid)
                .collect::<Vec<_>>()
        };
        let every = threshold_uuid(&mut conn, fixture.threshold_id);
        let sized = threshold_uuid(&mut conn, sized);
        let either = threshold_uuid(&mut conn, either);
        let sized_p99 = threshold_uuid(&mut conn, sized_p99);
        let value = MetricName::value();
        let [on_main, on_other] = testbeds;
        assert_eq!(
            of_line(main.head_id, on_main, r#"{"size": 1}"#, &value),
            [every, either, sized]
        );
        assert_eq!(
            of_line(main.head_id, on_main, r#"{"size": 2}"#, &value),
            [every]
        );
        assert_eq!(
            of_line(main.head_id, on_main, r#"{"size": 1}"#, &p99),
            [sized_p99]
        );
        assert_eq!(of_line(main.head_id, on_main, r#"{"size": 2}"#, &p99), []);
        assert_eq!(of_line(other.head_id, on_main, "{}", &value), []);
        assert_eq!(of_line(main.head_id, on_other, "{}", &value), []);
    }

    // Kills a read of every threshold however many keys their filters name, and a limit that is off
    // by one.
    #[test]
    fn a_read_ends_with_the_limit() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            &uuid(10),
            "main",
            "main",
            &uuid(11),
        );
        let fixture = create_changepoint_fixture(&mut conn, base.project_id, branch, 0);
        let report_id = create_report(
            &mut conn,
            &uuid(12),
            base.project_id,
            branch.head_id,
            fixture.version_id,
            fixture.line.testbed_id,
        );
        assert_eq!(held(&mut conn, &[report_id]), 1);
        // With the threshold above, the limit.
        for tail in [1, 2] {
            let filter = keyed((MAX_THRESHOLDS >> 1) - usize::from(tail));
            watch(&mut conn, branch, &fixture, Some(filter), None, tail);
        }
        assert_eq!(held(&mut conn, &[report_id]), 3);
        // One past the limit, so whichever is read last is left out.
        let p99 = "p99".parse().expect("a metric name");
        watch(&mut conn, branch, &fixture, None, Some(p99), 3);
        assert_eq!(held(&mut conn, &[report_id]), 3);
    }

    // Kills a second read of the thresholds that 2 reports share, which counts them twice.
    #[test]
    fn the_reports_of_one_branch_share_one_read() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            &uuid(10),
            "main",
            "main",
            &uuid(11),
        );
        let fixture = create_changepoint_fixture(&mut conn, base.project_id, branch, 0);
        let report_ids = [12, 13].map(|tail| {
            create_report(
                &mut conn,
                &uuid(tail),
                base.project_id,
                branch.head_id,
                fixture.version_id,
                fixture.line.testbed_id,
            )
        });
        // Together over half of the limit, so a second read has room for some of them and never for
        // all, in whatever order it reads them.
        for tail in [1, 2] {
            let filter = keyed((MAX_THRESHOLDS >> 2) + usize::from(tail));
            watch(&mut conn, branch, &fixture, Some(filter), None, tail);
        }
        assert_eq!(held(&mut conn, &report_ids), 3);
    }

    // Kills a limit that each branch of the reports has to itself.
    #[test]
    fn the_reports_of_every_branch_share_one_limit() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let [main, feature, other] =
            [("main", 1), ("feature", 2), ("other", 3)].map(|(name, tail)| {
                create_branch_with_head(
                    &mut conn,
                    base.project_id,
                    &uuid(10 * tail),
                    name,
                    name,
                    &uuid(10 * tail + 1),
                )
            });
        let fixture = create_changepoint_fixture(&mut conn, base.project_id, main, 0);
        let report_ids = [(main, 1), (feature, 2), (other, 3)].map(|(branch, tail)| {
            let filter = keyed(MAX_THRESHOLDS >> 1);
            watch(&mut conn, branch, &fixture, Some(filter), None, tail);
            create_report(
                &mut conn,
                &uuid(40 + tail),
                base.project_id,
                branch.head_id,
                fixture.version_id,
                fixture.line.testbed_id,
            )
        });
        // `main` also has the fixture's own.
        assert_eq!(
            report_ids.map(|report_id| held(&mut conn, &[report_id])),
            [2, 1, 1]
        );
        assert_eq!(held(&mut conn, &report_ids), 2);
    }

    /// A filter of 1 set that has so many keys.
    fn keyed(keys: usize) -> ParameterFilter {
        let set = (0..keys)
            .map(|key| (key.to_string(), 0.into()))
            .collect::<serde_json::Map<_, _>>();
        ParameterFilter::new(vec![serde_json::from_value(set.into()).expect("a set")])
    }

    /// How many changepoint models the reports have together.
    fn held(conn: &mut DbConnection, report_ids: &[ReportId]) -> usize {
        let reports = report_ids
            .iter()
            .map(|report_id| {
                schema::report::table
                    .filter(schema::report::id.eq(report_id))
                    .select(QueryReport::as_select())
                    .first(conn)
                    .expect("Failed to read the report")
            })
            .collect::<Vec<QueryReport>>();
        ChangepointWatchers::of_reports(conn, &reports)
            .expect("Failed to read the changepoint models")
            .watchers
            .values()
            .map(|measure| measure.watchers.len())
            .sum()
    }

    // Kills a line of a replaced head read as watched, since the detector scans none.
    #[test]
    fn a_replaced_head_has_no_watcher() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            &uuid(10),
            "main",
            "main",
            &uuid(11),
        );
        let fixture = create_changepoint_fixture(&mut conn, base.project_id, branch, 0);
        let measure = measure_uuid(&mut conn, &fixture);
        let watched = |conn: &mut DbConnection| {
            let watchers = ChangepointWatchers::load(
                conn,
                &[branch.head_id],
                &[fixture.line.testbed_id],
                None,
            )
            .expect("Failed to load");
            watchers
                .of_line(
                    branch.head_id,
                    fixture.line.testbed_id,
                    measure,
                    &set("{}"),
                    &MetricName::value(),
                )
                .count()
        };
        assert_eq!(watched(&mut conn), 1);
        diesel::update(schema::head::table.filter(schema::head::id.eq(branch.head_id)))
            .set(schema::head::replaced.eq(DateTime::TEST))
            .execute(&mut conn)
            .expect("Failed to replace the head");
        assert_eq!(watched(&mut conn), 0);
    }
}
