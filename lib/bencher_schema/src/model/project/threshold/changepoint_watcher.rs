//! The changepoint models that watch lines as they stand now, for a read to name.
//!
//! No row records that a changepoint model watched a report, since the detector reads each line
//! whole, so an older report of a line watched now is watched too.

use std::collections::{BTreeSet, HashMap, HashSet};

use bencher_json::{
    MeasureUuid, MetricName, ParameterFilter, ParameterFilters, ParameterSet, ThresholdUuid,
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _, QueryDsl as _,
    QueryResult, RunQueryDsl as _, connection::DefaultLoadingMode,
};

use super::{ThresholdId, model::ModelId};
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

/// The most thresholds with a changepoint model that the reads for one answer hold, where each key
/// that a threshold's filter names counts as one more.
pub const MAX_THRESHOLDS: usize = 1 << 17;

/// The changepoint models that watch lines of some heads and testbeds, each line's in the order
/// of their thresholds' UUIDs.
#[derive(Debug, Default)]
pub struct ChangepointWatchers {
    /// The branch of each head that is not replaced.
    branches: HashMap<HeadId, BranchId>,
    watchers: HashMap<(BranchId, TestbedId, MeasureUuid), MeasureWatchers>,
    /// How much of their limit they take.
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
    /// Every changepoint model on the branch and testbed of each report, where those that several
    /// reports share are read once. The thresholds past [`MAX_THRESHOLDS`] watch no line here.
    pub fn of_reports(conn: &mut DbConnection, reports: &[QueryReport]) -> QueryResult<Self> {
        Self::of_reports_within(conn, reports, MAX_THRESHOLDS)
    }

    fn of_reports_within(
        conn: &mut DbConnection,
        reports: &[QueryReport],
        limit: usize,
    ) -> QueryResult<Self> {
        let mut watchers = Self::default();
        let mut read = HashSet::new();
        for report in reports {
            if read.insert((report.head_id, report.testbed_id)) {
                let (heads, testbeds) = ([report.head_id].into(), [report.testbed_id].into());
                let scope = WatchScope::new(conn, &heads, testbeds, None)?;
                watchers.read(conn, &scope, limit)?;
            }
        }
        Ok(watchers)
    }

    /// Every changepoint model in the scope, or `None` when they are more thresholds than `limit`,
    /// as [`MAX_THRESHOLDS`] counts them.
    pub fn in_scope(
        conn: &mut DbConnection,
        scope: &WatchScope,
        limit: usize,
    ) -> QueryResult<Option<Self>> {
        let mut watchers = Self::default();
        let whole = watchers.read(conn, scope, limit)?;
        Ok(whole.then_some(watchers))
    }

    /// Read those in the scope until all that are held are more than `limit`, and say whether that
    /// left none out.
    fn read(
        &mut self,
        conn: &mut DbConnection,
        scope: &WatchScope,
        limit: usize,
    ) -> QueryResult<bool> {
        let WatchScope {
            branches,
            testbeds,
            measures,
        } = scope;
        if branches.is_empty() {
            return Ok(true);
        }
        let mut query = schema::threshold::table
            .inner_join(
                schema::measure::table.on(schema::measure::id.eq(schema::threshold::measure_id)),
            )
            .filter(schema::threshold::branch_id.eq_any(branches.values()))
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
        let mut whole = true;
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
            if self.thresholds > limit {
                whole = false;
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
            filters.push(&filter);
        }
        self.watchers.extend(read);
        self.branches.extend(branches);
        Ok(whole)
    }

    /// How many thresholds they are, as [`MAX_THRESHOLDS`] counts them.
    pub fn thresholds(&self) -> usize {
        self.thresholds
    }

    /// The first changepoint model that watches a line.
    pub fn first(&self, line: &UncheckedLine<'_>) -> Option<ModelId> {
        let UncheckedLine {
            head_id,
            testbed_id,
            measure: (_, measure),
            variant,
            metric,
        } = *line;
        self.of_line(head_id, testbed_id, measure, variant, metric)
            .next()
            .map(|watcher| watcher.model_id)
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

/// A line that no threshold checked.
#[derive(Debug, Clone, Copy)]
pub struct UncheckedLine<'l> {
    pub head_id: HeadId,
    pub testbed_id: TestbedId,
    pub measure: (MeasureId, MeasureUuid),
    pub variant: &'l ParameterSet,
    pub metric: &'l MetricName,
}

/// Where the thresholds are whose changepoint models can watch some lines.
#[derive(Debug, Default)]
pub struct WatchScope {
    /// The branch of each head that is not replaced, since the detector scans no line of one that is.
    branches: HashMap<HeadId, BranchId>,
    testbeds: BTreeSet<TestbedId>,
    /// These alone, or every one.
    measures: Option<BTreeSet<MeasureId>>,
}

impl WatchScope {
    /// The scope of some lines, where a line that a threshold checked is `None`.
    pub fn of_lines(
        conn: &mut DbConnection,
        lines: &[Option<UncheckedLine<'_>>],
    ) -> QueryResult<Self> {
        let unchecked = || lines.iter().flatten();
        let heads = unchecked()
            .map(|line| line.head_id)
            .collect::<BTreeSet<_>>();
        if heads.is_empty() {
            return Ok(Self::default());
        }
        let testbeds = unchecked().map(|line| line.testbed_id).collect();
        let measures = unchecked().map(|line| line.measure.0).collect();
        Self::new(conn, &heads, testbeds, Some(measures))
    }

    fn new(
        conn: &mut DbConnection,
        heads: &BTreeSet<HeadId>,
        testbeds: BTreeSet<TestbedId>,
        measures: Option<BTreeSet<MeasureId>>,
    ) -> QueryResult<Self> {
        // Read apart from the thresholds: joined to several heads, SQLite reads every threshold on
        // the testbeds instead of seeking each branch's.
        let branches = schema::head::table
            .filter(schema::head::id.eq_any(heads))
            .filter(schema::head::replaced.is_null())
            .select((schema::head::id, schema::head::branch_id))
            .load::<(HeadId, BranchId)>(conn)?
            .into_iter()
            .collect();
        Ok(Self {
            branches,
            testbeds,
            measures,
        })
    }

    /// How many thresholds the branches have on the testbeds, of any measure and with a model or
    /// without, unless they are more than `limit`. Counted from an index alone.
    pub fn thresholds(&self, conn: &mut DbConnection, limit: usize) -> QueryResult<Option<usize>> {
        let Self {
            branches, testbeds, ..
        } = self;
        if branches.is_empty() {
            return Ok(Some(0));
        }
        let thresholds = schema::threshold::table
            .filter(schema::threshold::branch_id.eq_any(branches.values()))
            .filter(schema::threshold::testbed_id.eq_any(testbeds))
            .limit(i64::try_from(limit).unwrap_or(i64::MAX).saturating_add(1))
            .select(schema::threshold::id)
            .load::<ThresholdId>(conn)?
            .len();
        Ok((thresholds <= limit).then_some(thresholds))
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        DateTime, MeasureUuid, MetricName, ModelTest, ParameterFilter, ParameterSet, ThresholdUuid,
    };
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _};
    use pretty_assertions::assert_eq;

    use super::{ChangepointWatchers, MAX_THRESHOLDS, UncheckedLine, WatchScope};
    use crate::{
        context::DbConnection,
        macros::sql::last_insert_rowid,
        model::project::{
            branch::head::HeadId,
            measure::MeasureId,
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

    /// 2 branches and 2 testbeds, with 6 thresholds on the first branch and testbed, by UUID.
    struct Watched {
        conn: DbConnection,
        heads: [HeadId; 2],
        testbeds: [TestbedId; 2],
        measure: (MeasureId, MeasureUuid),
        /// Watches `value` on every variant.
        every: ThresholdUuid,
        /// Watch `value` and `p99` on the variant of size 1.
        sized: [ThresholdUuid; 2],
        /// Watch `value` and `p99` on the variants of size 1 and 3.
        either: [ThresholdUuid; 2],
    }

    fn watched() -> Watched {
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
        let p99 = Some(p99());
        let small = ParameterFilter::new(vec![set(r#"{"size": 1}"#)]);
        let small_or_huge =
            ParameterFilter::new(vec![set(r#"{"size": 1}"#), set(r#"{"size": 3}"#)]);
        let mut watch = |filter: Option<&ParameterFilter>, metric: Option<&MetricName>, tail| {
            watch(
                &mut conn,
                main,
                &fixture,
                filter.cloned(),
                metric.cloned(),
                tail,
            )
        };
        // Each 2 on one metric are written last UUID first, so their UUID order is not their row order.
        let sized = watch(Some(&small), None, 3);
        let either = watch(Some(&small_or_huge), None, 1);
        let sized_p99 = watch(Some(&small), p99.as_ref(), 2);
        let either_p99 = watch(Some(&small_or_huge), p99.as_ref(), 0);
        let metric_only = watch(None, p99.as_ref(), 4);
        diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(metric_only)))
            .set((
                schema::threshold::changepoint_model_id.eq(None::<ModelId>),
                schema::threshold::model_id.eq(fixture.model_id),
            ))
            .execute(&mut conn)
            .expect("Failed to empty the changepoint slot");
        Watched {
            heads: [main.head_id, other.head_id],
            testbeds: [fixture.line.testbed_id, elsewhere.line.testbed_id],
            measure: (fixture.line.measure_id, measure),
            every: threshold_uuid(&mut conn, fixture.threshold_id),
            sized: [sized, sized_p99].map(|id| threshold_uuid(&mut conn, id)),
            either: [either, either_p99].map(|id| threshold_uuid(&mut conn, id)),
            conn,
        }
    }

    /// A limit in place of [`MAX_THRESHOLDS`], so that a test fills it fast. At 32, 2 filters that are
    /// each just over a quarter of it would leave a second read no room for the larger one.
    const SMALL: usize = 64;

    fn p99() -> MetricName {
        "p99".parse().expect("a metric name")
    }

    /// Every changepoint model on the heads' branches and the testbeds.
    fn load(
        conn: &mut DbConnection,
        heads: &[HeadId],
        testbeds: &[TestbedId],
    ) -> ChangepointWatchers {
        let (heads, testbeds) = (
            heads.iter().copied().collect(),
            testbeds.iter().copied().collect(),
        );
        let scope =
            WatchScope::new(conn, &heads, testbeds, None).expect("Failed to read the scope");
        ChangepointWatchers::in_scope(conn, &scope, MAX_THRESHOLDS)
            .expect("Failed to load")
            .expect("within the limit")
    }

    // Kills a watcher that ignores its threshold's variant filter or metric name, its branch, or its
    // testbed, that is read from the metric slot, or that comes out of UUID order.
    #[test]
    fn a_line_is_watched_by_the_changepoint_models_that_scan_it() {
        let Watched {
            mut conn,
            heads,
            testbeds,
            measure: (_, measure),
            every,
            sized: [sized, sized_p99],
            either: [either, either_p99],
        } = watched();
        let watchers = load(&mut conn, &heads, &testbeds);
        let of_line = |head_id: HeadId, testbed_id: TestbedId, variant: &str, metric| {
            watchers
                .of_line(head_id, testbed_id, measure, &set(variant), metric)
                .map(|watcher| watcher.threshold_uuid)
                .collect::<Vec<_>>()
        };
        let (value, p99) = (MetricName::value(), p99());
        let ([main, other], [on_main, on_other]) = (heads, testbeds);
        assert_eq!(
            of_line(main, on_main, r#"{"size": 1}"#, &value),
            [every, either, sized]
        );
        assert_eq!(of_line(main, on_main, r#"{"size": 2}"#, &value), [every]);
        assert_eq!(
            of_line(main, on_main, r#"{"size": 1}"#, &p99),
            [either_p99, sized_p99]
        );
        assert_eq!(of_line(main, on_main, r#"{"size": 2}"#, &p99), []);
        assert_eq!(of_line(other, on_main, "{}", &value), []);
        assert_eq!(of_line(main, on_other, "{}", &value), []);
    }

    // Kills a first watcher that is another than the first by UUID, that is another line's, or that
    // is named for a line that a threshold checked, and a read past either of its limits.
    #[test]
    fn the_first_watcher_of_each_line_is_read_within_a_limit() {
        let Watched {
            mut conn,
            heads,
            testbeds,
            measure,
            every,
            either: [_, either_p99],
            ..
        } = watched();
        let variants = [r#"{"size": 1}"#, r#"{"size": 2}"#, r#"{"size": 3}"#].map(set);
        let metrics = [MetricName::value(), p99()];
        let mut lines = vec![None];
        for head_id in heads {
            for testbed_id in testbeds {
                for variant in &variants {
                    for metric in &metrics {
                        lines.push(Some(UncheckedLine {
                            head_id,
                            testbed_id,
                            measure,
                            variant,
                            metric,
                        }));
                    }
                }
            }
        }
        let [every, either_p99] = [every, either_p99].map(|uuid| {
            schema::threshold::table
                .filter(schema::threshold::uuid.eq(uuid))
                .select(schema::threshold::changepoint_model_id)
                .first::<Option<ModelId>>(&mut conn)
                .expect("Failed to read the threshold")
        });
        assert!(every.is_some() && either_p99.is_some());
        let mut expected = vec![None, every, either_p99, every, None, every, either_p99];
        expected.resize(lines.len(), None);

        let scope = WatchScope::of_lines(&mut conn, &lines).expect("Failed to read the scope");
        // 6 on the first branch and testbed, and 1 on the others.
        let mut thresholds = |limit| {
            scope
                .thresholds(&mut conn, limit)
                .expect("Failed to count the thresholds")
        };
        assert_eq!((thresholds(7), thresholds(6)), (Some(7), None));
        // 5 changepoint models on the measure, whose filters name 6 keys.
        let mut read = |limit| {
            ChangepointWatchers::in_scope(&mut conn, &scope, limit).expect("Failed to read")
        };
        let watchers = read(11).expect("within the limit");
        assert_eq!(watchers.thresholds, 11);
        let first = lines
            .iter()
            .map(|line| watchers.first(line.as_ref()?))
            .collect::<Vec<_>>();
        assert_eq!(first, expected);
        assert!(read(10).is_none());
    }

    // Kills a count or a read of the thresholds that the branch has on another testbed, which would
    // spend the limits of lines that they cannot watch.
    #[test]
    fn a_threshold_on_another_testbed_spends_no_limit() {
        let Watched {
            mut conn,
            heads: [main, _],
            testbeds: [_, elsewhere],
            measure,
            ..
        } = watched();
        let line = UncheckedLine {
            head_id: main,
            testbed_id: elsewhere,
            measure,
            variant: &set("{}"),
            metric: &MetricName::value(),
        };
        let scope =
            WatchScope::of_lines(&mut conn, &[Some(line)]).expect("Failed to read the scope");
        let thresholds = scope
            .thresholds(&mut conn, 0)
            .expect("Failed to count the thresholds");
        assert_eq!(thresholds, Some(0));
        let watchers = ChangepointWatchers::in_scope(&mut conn, &scope, 0).expect("Failed to read");
        assert!(watchers.is_some());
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
        assert_eq!(held(&mut conn, &[report_id], None), 1);
        // With the threshold above, the limit.
        for tail in [1, 2] {
            let filter = keyed((MAX_THRESHOLDS >> 1) - usize::from(tail));
            watch(&mut conn, branch, &fixture, Some(filter), None, tail);
        }
        assert_eq!(held(&mut conn, &[report_id], None), 3);
        // One past the limit, so whichever is read last is left out.
        let p99 = "p99".parse().expect("a metric name");
        watch(&mut conn, branch, &fixture, None, Some(p99), 3);
        assert_eq!(held(&mut conn, &[report_id], None), 3);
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
            let filter = keyed((SMALL >> 2) + usize::from(tail));
            watch(&mut conn, branch, &fixture, Some(filter), None, tail);
        }
        assert_eq!(held(&mut conn, &report_ids, Some(SMALL)), 3);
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
        let filter = keyed(SMALL >> 1);
        let report_ids = [(main, 1), (feature, 2), (other, 3)].map(|(branch, tail)| {
            watch(
                &mut conn,
                branch,
                &fixture,
                Some(filter.clone()),
                None,
                tail,
            );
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
            report_ids.map(|report_id| held(&mut conn, &[report_id], Some(SMALL))),
            [2, 1, 1]
        );
        assert_eq!(held(&mut conn, &report_ids, Some(SMALL)), 2);
    }

    /// A filter whose sets have so many keys together. A debug build takes long to sort the keys of
    /// a set, so each set has few of them, of 1 character each.
    fn keyed(keys: usize) -> ParameterFilter {
        let keys = (0..keys).collect::<Vec<_>>();
        let sets = keys
            .chunks(1 << 10)
            .enumerate()
            .map(|(value, keys)| {
                let set = ('\u{4e00}'..)
                    .zip(keys)
                    .map(|(key, _)| (key.to_string(), value.into()))
                    .collect::<serde_json::Map<_, _>>();
                serde_json::from_value(set.into()).expect("a set")
            })
            .collect();
        ParameterFilter::new(sets)
    }

    /// How many changepoint models the reports have together, within `limit` or the limit of every
    /// answer.
    fn held(conn: &mut DbConnection, report_ids: &[ReportId], limit: Option<usize>) -> usize {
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
        let watchers = match limit {
            Some(limit) => ChangepointWatchers::of_reports_within(conn, &reports, limit),
            None => ChangepointWatchers::of_reports(conn, &reports),
        };
        watchers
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
            load(conn, &[branch.head_id], &[fixture.line.testbed_id])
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
