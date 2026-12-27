//! How a request finds what it reads in the reports of a window, within its budget.

use std::{cmp, collections::HashSet, hash::Hash, ops::Add};

use bencher_json::DateTime;
use bencher_schema::{
    context::DbConnection,
    model::{
        project::{
            benchmark::BenchmarkId, branch::head::HeadId, report::ReportId, testbed::TestbedId,
            variant::VariantId,
        },
        spec::SpecId,
    },
    schema,
};
use diesel::{
    BoolExpressionMethods as _, BoxableExpression, ExpressionMethods as _, IntoSql as _,
    JoinOnDsl as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, SelectableExpression,
    dsl::{AsExprOf, Eq},
    sql_types::Bool,
    sqlite::Sqlite,
};

use crate::budget::{Part, fairly, growing, within};

/// The reports on some testbeds that a read takes, by when they started and ended.
#[derive(Debug, Clone)]
pub(crate) struct ReportWindow {
    testbed_ids: Vec<TestbedId>,
    /// A report taken started, and so also ended, at this time or later.
    start_time: DateTime,
    /// A report taken ended by this time, if there is one.
    end_time: Option<DateTime>,
    /// The last report taken of those that ended at the end time, or every one.
    last: Option<ReportId>,
    /// The newest report that a limit leaves out, with when it ended, once one is.
    left_out: Option<(DateTime, ReportId)>,
}

impl ReportWindow {
    pub fn new(
        testbed_ids: Vec<TestbedId>,
        start_time: DateTime,
        end_time: Option<DateTime>,
        last: Option<ReportId>,
    ) -> Self {
        Self {
            testbed_ids,
            start_time,
            end_time,
            last,
            left_out: None,
        }
    }

    /// The window cut to its newest `walked` reports. A report is newer than another when it ended
    /// later.
    pub fn walked(self, conn: &mut DbConnection, walked: usize) -> diesel::QueryResult<Part<Self>> {
        Ok(if let Some(reports) = self.count(conn, walked)? {
            Part {
                read: self,
                spent: reports,
                cut: false,
            }
        } else {
            Part {
                read: match self.nth_newest(conn, walked)? {
                    Some((end_time, report_id)) => self.newer_than(end_time, report_id),
                    None => self,
                },
                spent: walked,
                cut: true,
            }
        })
    }

    /// The window cut to the reports newer than one, which ended at `end_time`.
    pub fn newer_than(self, end_time: DateTime, report_id: ReportId) -> Self {
        Self {
            left_out: Some((end_time, report_id)),
            ..self
        }
    }

    /// Whether a limit leaves out a report that the window holds.
    pub fn is_cut(&self) -> bool {
        self.left_out.is_some()
    }

    /// How many reports the window has, unless they are more than `limit`. Counted from an index
    /// alone, so by when the reports ended.
    fn count(&self, conn: &mut DbConnection, limit: usize) -> diesel::QueryResult<Option<usize>> {
        let more = schema::report::table
            .filter(self.ended(Way::Reports))
            .offset(to_i64(limit))
            .select(schema::report::id)
            .first::<ReportId>(conn)
            .optional()?;
        if more.is_some() {
            return Ok(None);
        }
        schema::report::table
            .filter(self.ended(Way::Reports))
            .count()
            .get_result(conn)
            .map(to_usize)
            .map(Some)
    }

    /// How many times a report of the window is on one of the heads.
    fn count_on(&self, conn: &mut DbConnection, head_ids: &[HeadId]) -> diesel::QueryResult<usize> {
        schema::report::table
            .inner_join(schema::head_version::table.on(heads_of_report()))
            .filter(self.holds(Way::Reports))
            .filter(schema::head_version::head_id.eq_any(head_ids))
            .count()
            .get_result(conn)
            .map(to_usize)
    }

    /// The reports that ended in the window, unless they are more than `limit`. Read from an index
    /// alone, whose entries it spends, so one that started before the window is among them.
    pub fn reports(
        &self,
        conn: &mut DbConnection,
        limit: usize,
    ) -> diesel::QueryResult<Part<HashSet<ReportId>>> {
        let reports = schema::report::table
            .filter(self.ended(Way::Newest))
            .limit(to_i64(limit).saturating_add(1))
            .select(schema::report::id)
            .load::<ReportId>(conn)?;
        Ok(Part {
            spent: reports.len(),
            cut: reports.len() > limit,
            read: reports.into_iter().collect(),
        })
    }

    /// The newest `limit` of the reports on one of its testbeds, each with when it ended, of one spec
    /// if it is given. Read from indexes alone, as [`Self::reports`].
    pub fn newest(
        &self,
        conn: &mut DbConnection,
        testbed_id: TestbedId,
        spec_id: Option<SpecId>,
        limit: usize,
    ) -> diesel::QueryResult<Part<Vec<(i64, ReportId)>>> {
        let on_testbed = Self {
            testbed_ids: vec![testbed_id],
            ..self.clone()
        };
        let mut query = schema::report::table
            .filter(on_testbed.ended(Way::Newest))
            .order((schema::report::end_time.desc(), schema::report::id.desc()))
            .limit(to_i64(limit).saturating_add(1))
            .select((schema::report::end_time, schema::report::id))
            .into_boxed();
        if let Some(spec_id) = spec_id {
            let ran = diesel::alias!(schema::report as ran);
            query = query.filter(
                schema::report::id.eq_any(
                    ran.filter(ran.field(schema::report::spec_id).eq(spec_id))
                        .select(ran.field(schema::report::id)),
                ),
            );
        }
        let mut newest = query
            .load::<(DateTime, ReportId)>(conn)?
            .into_iter()
            .map(|(end_time, report_id)| (end_time.timestamp(), report_id))
            .collect::<Vec<_>>();
        let cut = newest.len() > limit;
        newest.truncate(limit);
        Ok(Part {
            spent: newest.len(),
            read: newest,
            cut,
        })
    }

    fn nth_newest(
        &self,
        conn: &mut DbConnection,
        position: usize,
    ) -> diesel::QueryResult<Option<(DateTime, ReportId)>> {
        schema::report::table
            .filter(self.ended(Way::Newest))
            .order((schema::report::end_time.desc(), schema::report::id.desc()))
            .offset(to_i64(position))
            .select((schema::report::end_time, schema::report::id))
            .first(conn)
            .optional()
    }

    fn nth_newest_on(
        &self,
        conn: &mut DbConnection,
        head_ids: &[HeadId],
        position: usize,
    ) -> diesel::QueryResult<Option<(DateTime, ReportId)>> {
        schema::report::table
            .inner_join(schema::head_version::table.on(heads_of_report()))
            .filter(self.holds(Way::Newest))
            .filter(schema::head_version::head_id.eq_any(head_ids))
            .order((schema::report::end_time.desc(), schema::report::id.desc()))
            .offset(to_i64(position))
            .select((schema::report::end_time, schema::report::id))
            .first(conn)
            .optional()
    }

    /// The reports that the window takes, for a read that finds them in this way.
    pub fn holds<QS: 'static>(&self, way: Way) -> Condition<QS>
    where
        schema::report::id: SelectableExpression<QS>,
        schema::report::testbed_id: SelectableExpression<QS>,
        schema::report::start_time: SelectableExpression<QS>,
        schema::report::end_time: SelectableExpression<QS>,
    {
        Box::new(
            schema::report::start_time
                .ge(self.start_time)
                .and(self.ended(way)),
        )
    }

    /// Whether the window takes a report already read, as [`Self::holds`] reads it.
    pub fn takes(
        &self,
        testbed: TestbedId,
        report: ReportId,
        (started, ended): (DateTime, DateTime),
    ) -> bool {
        let Self {
            testbed_ids,
            start_time,
            end_time,
            last,
            left_out,
        } = self;
        let started = started.timestamp();
        let ended = ended.timestamp();
        testbed_ids.contains(&testbed)
            && started >= start_time.timestamp()
            && ended >= start_time.timestamp()
            && end_time.is_none_or(|end_time| {
                ended < end_time.timestamp()
                    || ended == end_time.timestamp() && last.is_none_or(|last| report <= last)
            })
            && left_out.is_none_or(|(time, id)| (ended, report) > (time.timestamp(), id))
    }

    /// The window by when its reports ended, which the `(testbed_id, end_time)` index walks.
    fn ended<QS: 'static>(&self, way: Way) -> Condition<QS>
    where
        schema::report::id: SelectableExpression<QS>,
        schema::report::testbed_id: SelectableExpression<QS>,
        schema::report::end_time: SelectableExpression<QS>,
    {
        let Self {
            testbed_ids,
            start_time,
            end_time,
            last,
            left_out,
        } = self.clone();
        let mut ended: Condition<QS> = match way {
            Way::Reports | Way::Newest => Box::new(schema::report::testbed_id.eq_any(testbed_ids)),
            Way::Results => Box::new((schema::report::testbed_id + 0).eq_any(testbed_ids)),
        };
        let (oldest, left_out) = left_out.unzip();
        ended = Box::new(ended.and(schema::report::end_time.ge(oldest.unwrap_or(start_time))));
        if let Some(end_time) = end_time {
            ended = Box::new(ended.and(schema::report::end_time.le(end_time)));
            if let Some(last) = last {
                ended = Box::new(
                    ended.and(
                        schema::report::end_time
                            .lt(end_time)
                            .or(schema::report::id.le(last)),
                    ),
                );
            }
        }
        if let (Some(oldest), Some(left_out)) = (oldest, left_out) {
            ended = Box::new(
                ended.and(
                    schema::report::end_time
                        .gt(oldest)
                        .or(schema::report::id.gt(left_out)),
                ),
            );
        }
        ended
    }
}

pub(crate) type Condition<QS> = Box<dyn BoxableExpression<QS, Sqlite, SqlType = Bool>>;

/// What a read looks for in the reports of a window.
#[derive(Debug, Clone)]
pub(crate) enum Sought {
    Variants(Vec<VariantId>),
    Benchmarks(Vec<BenchmarkId>),
}

impl Sought {
    fn len(&self) -> usize {
        match self {
            Self::Variants(ids) => ids.len(),
            Self::Benchmarks(ids) => ids.len(),
        }
    }

    /// The results of what is sought.
    pub fn results<QS: 'static>(&self) -> Condition<QS>
    where
        schema::report_benchmark::variant_id: SelectableExpression<QS>,
        schema::report_benchmark::benchmark_id: SelectableExpression<QS>,
    {
        match self {
            Self::Variants(ids) => {
                Box::new(schema::report_benchmark::variant_id.eq_any(ids.clone()))
            },
            Self::Benchmarks(ids) => {
                Box::new(schema::report_benchmark::benchmark_id.eq_any(ids.clone()))
            },
        }
    }

    /// How many results it ever had, unless they are more than `limit`. Counted from an index
    /// alone.
    fn count(&self, conn: &mut DbConnection, limit: usize) -> diesel::QueryResult<Option<usize>> {
        let more = schema::report_benchmark::table
            .filter(self.results())
            .offset(to_i64(limit))
            .select(schema::report_benchmark::report_id)
            .first::<ReportId>(conn)
            .optional()?;
        if more.is_some() {
            return Ok(None);
        }
        schema::report_benchmark::table
            .filter(self.results())
            .count()
            .get_result(conn)
            .map(to_usize)
            .map(Some)
    }
}

/// How a read finds what it looks for in the reports of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// Walk the reports, and look in each for everything sought.
    Reports,
    /// Walk the reports of one testbed from the newest back, so that a limit leaves the newest.
    Newest,
    /// Walk every result that what is sought ever had, and look at the report of each.
    Results,
}

/// One read: what it looks for in the reports of a window on some heads.
#[derive(Debug, Clone)]
pub(crate) struct Lookup {
    pub window: ReportWindow,
    pub head_ids: Vec<HeadId>,
    pub sought: Sought,
}

impl Lookup {
    fn fewer(&self, conn: &mut DbConnection, limit: usize) -> diesel::QueryResult<Fewer> {
        for limit in growing(limit) {
            let reports = self.window.count(conn, limit)?;
            let results = self.sought.count(conn, reports.unwrap_or(limit))?;
            match (reports, results) {
                (_, Some(results)) => return Ok(Fewer::Results(results)),
                (Some(reports), None) => return Ok(Fewer::Reports(reports)),
                (None, None) => {},
            }
        }
        Ok(Fewer::Neither)
    }

    /// The newest reports of the window, of which it looks at `limit`, and at those on the heads
    /// for no more than `limit` of the things sought.
    fn newest_reports(
        &self,
        conn: &mut DbConnection,
        limit: usize,
    ) -> diesel::QueryResult<Part<Search>> {
        let Self {
            window,
            head_ids,
            sought,
        } = self;
        let Part {
            read: mut window,
            spent,
            mut cut,
        } = window.clone().walked(conn, limit)?;
        let on_heads = limit.div_euclid(sought.len().max(1)).max(1);
        if on_heads < spent
            && let Some((end_time, report_id)) = window.nth_newest_on(conn, head_ids, on_heads)?
        {
            window = window.newer_than(end_time, report_id);
            cut = true;
        }
        Ok(Part {
            read: Search {
                window,
                way: Way::Newest,
            },
            spent,
            cut,
        })
    }
}

/// Of the reports of a window and the results that what is sought in it ever had, those that are
/// fewer, or neither when both are more than a limit.
enum Fewer {
    Reports(usize),
    Results(usize),
    Neither,
}

/// A window with the way to read it that looks at fewer reports. It looks at each report of the
/// window once, and once more for each thing sought in it, or else once for each result that what
/// is sought ever had.
#[derive(Debug, Clone)]
pub(crate) struct Search {
    pub window: ReportWindow,
    pub way: Way,
}

impl Search {
    /// The results in the reports that the window takes, each looked for in the report of one of
    /// its heads or the other way around.
    pub fn holds<QS: 'static>(&self) -> Condition<QS>
    where
        schema::report::id: SelectableExpression<QS>,
        schema::report::testbed_id: SelectableExpression<QS>,
        schema::report::start_time: SelectableExpression<QS>,
        schema::report::end_time: SelectableExpression<QS>,
        schema::head_version::id: SelectableExpression<QS>,
        schema::report_benchmark::report_id: SelectableExpression<QS>,
    {
        let Self { window, way } = self;
        let results: Condition<QS> = match way {
            Way::Reports | Way::Newest => Box::new(
                schema::report_benchmark::report_id
                    .eq(schema::report::id + schema::head_version::id * 0),
            ),
            Way::Results => {
                Box::new(schema::report::id.eq(schema::report_benchmark::report_id + 0))
            },
        };
        Box::new(window.holds(*way).and(results))
    }

    /// The whole window, or `None` when each way looks at more than `limit` reports.
    pub fn whole(
        conn: &mut DbConnection,
        lookup: &Lookup,
        limit: usize,
    ) -> diesel::QueryResult<Option<Part<Self>>> {
        let Lookup {
            window,
            head_ids,
            sought,
        } = lookup;
        let results = match lookup.fewer(conn, limit)? {
            Fewer::Reports(reports) => {
                let on_heads = window.count_on(conn, head_ids)?;
                let looked = reports.saturating_add(on_heads.saturating_mul(sought.len()));
                match sought.count(conn, looked.min(limit))? {
                    Some(results) => results,
                    None if looked <= limit => {
                        return Ok(Some(Self::part(window, Way::Reports, looked)));
                    },
                    None => return Ok(None),
                }
            },
            Fewer::Results(results) => results,
            Fewer::Neither => return Ok(None),
        };
        Ok(Some(Self::part(window, Way::Results, results)))
    }

    fn part(window: &ReportWindow, way: Way, spent: usize) -> Part<Self> {
        Part {
            read: Self {
                window: window.clone(),
                way,
            },
            spent,
            cut: false,
        }
    }
}

/// How the newest of what is sought is read from the reports of one testbed.
pub(crate) enum NewestSearch {
    /// From every result, which are fewer than the reports of the window, or, when they are more
    /// than the read may spend, from as many of the newest reports.
    Results { whole: Search, reports: usize },
    /// From the newest reports.
    Reports(Search),
}

impl NewestSearch {
    /// The search that looks at no more than `limit` reports in the way that it reads first.
    pub fn new(
        conn: &mut DbConnection,
        lookup: &Lookup,
        limit: usize,
    ) -> diesel::QueryResult<Part<Self>> {
        if let Fewer::Results(results) = lookup.fewer(conn, limit)? {
            let Part { read, spent, cut } = Search::part(&lookup.window, Way::Results, results);
            return Ok(Part {
                read: Self::Results {
                    whole: read,
                    reports: limit,
                },
                spent,
                cut,
            });
        }
        let Part { read, spent, cut } = lookup.newest_reports(conn, limit)?;
        Ok(Part {
            read: Self::Reports(read),
            spent,
            cut,
        })
    }

    /// Read what fits in `limit`: everything, or the newest.
    pub fn read<T, F>(
        &self,
        conn: &mut DbConnection,
        lookup: &Lookup,
        limit: usize,
        mut read: F,
    ) -> diesel::QueryResult<Part<T>>
    where
        F: FnMut(&mut DbConnection, &Search, usize) -> diesel::QueryResult<Part<T>>,
    {
        match self {
            // The results come in no order, so they are of use only when all of them fit.
            Self::Results { whole, reports } => {
                let part = read(conn, whole, limit)?;
                if !part.cut {
                    return Ok(part);
                }
                let newest = lookup.newest_reports(conn, *reports)?.read;
                read(conn, &newest, limit).map(|part| Part { cut: true, ..part })
            },
            Self::Reports(newest) => read(conn, newest, limit),
        }
    }

    /// Whether it leaves out reports of the window however much it may read.
    pub fn is_cut(&self) -> bool {
        match self {
            Self::Results { .. } => false,
            Self::Reports(Search { window, .. }) => window.is_cut(),
        }
    }
}

/// Do reads that are too much together, each on one testbed and from its newest report back, and
/// say of each whether it leaves anything out. They share the reports and the limit fairly.
pub(crate) fn read_newest<L, T, F>(
    conn: &mut DbConnection,
    reads: &[(Lookup, L)],
    reports: usize,
    limit: usize,
    mut read: F,
) -> diesel::QueryResult<Vec<(T, bool)>>
where
    F: FnMut(&mut DbConnection, &(Lookup, L), &Search, usize) -> diesel::QueryResult<Part<T>>,
{
    let searches = within(reports, reads, |(lookup, _), reports| {
        NewestSearch::new(conn, lookup, reports)
    })?;
    let searches = reads
        .iter()
        .zip(searches)
        .map(|(asked, search)| (asked, search.read))
        .collect::<Vec<_>>();
    let parts = fairly(limit, &searches, |(asked, search), limit| {
        search.read(conn, &asked.0, limit, |conn, search, limit| {
            read(conn, asked, search, limit)
        })
    })?;
    Ok(searches
        .iter()
        .zip(parts)
        .map(|((_, search), part)| (part.read, part.cut || search.is_cut()))
        .collect())
}

// A read joins its tables by these and by `Search::holds`. The arithmetic changes no value: it
// leaves SQLite no way to look a row up by one that is to be joined after it, so that a read never
// starts from every row that a head, a variant, or a measure ever had.

/// The heads that hold a report's version.
pub(crate) fn heads_of_report()
-> Eq<schema::head_version::version_id, <schema::report::version_id as Add<i32>>::Output> {
    schema::head_version::version_id.eq(schema::report::version_id + 0)
}

/// The results, which [`Search::holds`] joins to their reports, since how depends on the way.
pub(crate) fn results_of_search() -> AsExprOf<bool, Bool> {
    true.into_sql::<Bool>()
}

/// The metrics of a result.
pub(crate) fn metrics_of_result()
-> Eq<schema::metric::report_benchmark_id, <schema::report_benchmark::id as Add<i32>>::Output> {
    schema::metric::report_benchmark_id.eq(schema::report_benchmark::id + 0)
}

/// The most row identifiers bound to one statement, below what SQLite takes.
pub(crate) const MAX_IDS: usize = 1 << 13;

/// What `read` finds for these row identifiers, however many there are. It is given as many of them
/// at a time as one statement binds, in their order, so that no page of a table is read again for
/// the next ones.
pub(crate) fn read_by_id<Id, R, T, F>(ids: HashSet<Id>, mut read: F) -> diesel::QueryResult<T>
where
    Id: Ord,
    R: IntoIterator,
    T: Default + Extend<R::Item>,
    F: FnMut(&[Id]) -> diesel::QueryResult<R>,
{
    let mut ids = Vec::from_iter(ids);
    ids.sort_unstable();
    let mut found = T::default();
    for ids in ids.chunks(MAX_IDS) {
        found.extend(read(ids)?);
    }
    Ok(found)
}

/// Each item once, in the order in which they come first.
pub(crate) fn unique<T: Copy + cmp::Eq + Hash, I: Iterator<Item = T>>(items: I) -> Vec<T> {
    let mut seen = HashSet::new();
    items.filter(|item| seen.insert(*item)).collect()
}

pub(crate) fn to_i64(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

fn to_usize(count: i64) -> usize {
    usize::try_from(count).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use bencher_json::DateTime;
    use bencher_schema::{
        model::project::{
            benchmark::BenchmarkId, branch::head::HeadId, report::ReportId, testbed::TestbedId,
            variant::VariantId,
        },
        schema,
    };
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _,
    };

    use super::{Lookup, ReportWindow, Search, Sought, Way, read_by_id};
    use crate::test_db::{On, Plotted};

    fn time(seconds: i64) -> DateTime {
        DateTime::try_from(seconds).unwrap()
    }

    fn report(id: i32) -> ReportId {
        ReportId::try_from_raw(id).unwrap()
    }

    fn testbed(id: i32) -> TestbedId {
        TestbedId::try_from_raw(id).unwrap()
    }

    fn head(id: i32) -> HeadId {
        HeadId::try_from_raw(id).unwrap()
    }

    // Kills: a window read by other bounds than those that a report already read is held to, or by
    // other bounds in one way than in another. Two reports that ended in one second are told apart
    // by the later stored, at both ends of a window, and one report ended before it started.
    #[test]
    fn a_window_takes_the_same_reports_however_it_is_read() {
        let mut plotted = Plotted::new();
        plotted.testbed();
        let mut ran = Vec::new();
        for testbed in 1..=2 {
            for (started, ended) in [
                (1, 1),
                (1, 2),
                (2, 2),
                (2, 3),
                (3, 3),
                (3, 4),
                (2, 2),
                (3, 3),
                (3, 1),
            ] {
                plotted.report_on(
                    On {
                        testbed,
                        ..On::FIRST
                    },
                    started,
                    &[],
                );
                let id = plotted.reports;
                plotted
                    .conn
                    .batch_execute(&format!(
                        "UPDATE report SET end_time = {ended} WHERE id = {id}"
                    ))
                    .unwrap();
                ran.push((testbed, id, started, ended));
            }
        }

        let ids = [None, Some(3), Some(7)];
        for testbeds in [vec![1], vec![1, 2]] {
            for (start, end) in [(1, None), (2, Some(3)), (2, Some(2)), (3, Some(4))] {
                for last in ids {
                    for left_out in ids {
                        let window = ReportWindow::new(
                            testbeds.iter().copied().map(testbed).collect(),
                            time(start),
                            end.map(time),
                            last.map(report),
                        );
                        let window = match left_out {
                            Some(id) => window.newer_than(time(2), report(id)),
                            None => window,
                        };
                        let taken = ran
                            .iter()
                            .filter(|(on, id, started, ended)| {
                                window.takes(
                                    testbed(*on),
                                    report(*id),
                                    (time(*started), time(*ended)),
                                )
                            })
                            .map(|(_, id, ..)| report(*id))
                            .collect::<Vec<_>>();
                        for way in [Way::Reports, Way::Newest, Way::Results] {
                            let held = schema::report::table
                                .filter(window.holds(way))
                                .order(schema::report::id)
                                .select(schema::report::id)
                                .load::<ReportId>(&mut plotted.conn)
                                .unwrap();
                            assert_eq!(held, taken, "{way:?} {window:?}");
                        }
                    }
                }
            }
        }
    }

    /// The sizes 1 and 2 on the first head, in 2 of the 6 reports on the testbed. The others are
    /// on another head, and each ran the size 1 this many times.
    fn crowded(elsewhere: u32) -> (Plotted, Lookup) {
        let mut plotted = Plotted::new();
        plotted.branch();
        let other = On {
            branch: 2,
            ..On::FIRST
        };
        plotted.report(1, &[(1, 1), (2, 1)]);
        plotted.report(4, &[(1, 1), (2, 1)]);
        for seconds in [2, 3, 5, 6] {
            plotted.report_on(other, seconds, &[(1, elsewhere)]);
        }
        let variant_ids = schema::variant::table
            .select(schema::variant::id)
            .load::<VariantId>(&mut plotted.conn)
            .unwrap();
        let lookup = Lookup {
            window: ReportWindow::new(vec![testbed(1)], time(0), None, None),
            head_ids: vec![head(1)],
            sought: Sought::Variants(variant_ids),
        };
        (plotted, lookup)
    }

    // Kills: more row identifiers bound to one statement than the 32,766 that SQLite takes, and a
    // part of them that is left out or read again.
    #[test]
    fn very_many_identifiers_are_read_in_parts() {
        let mut plotted = Plotted::new();
        plotted
            .conn
            .batch_execute(
                "WITH RECURSIVE ids(id) AS (
                    SELECT 1 UNION ALL SELECT id + 1 FROM ids WHERE id < 33000
                )
                INSERT INTO variant (id, uuid, benchmark_id, parameters, created, modified)
                SELECT id, printf('%08x-0000-4000-8000-%012x', 0, id), 1,
                    jsonb_object('size', id), 0, 0
                FROM ids;",
            )
            .unwrap();
        let ids = (1..=33_000).map(|id| VariantId::try_from_raw(id).unwrap());
        let ids = ids.collect::<Vec<_>>();
        let mut found = read_by_id::<_, _, Vec<_>, _>(ids.iter().copied().collect(), |ids| {
            schema::variant::table
                .filter(schema::variant::id.eq_any(ids))
                .select(schema::variant::id)
                .load::<VariantId>(&mut plotted.conn)
        })
        .unwrap();
        found.sort_unstable();
        assert_eq!(found, ids);
    }

    // Kills: a read that looks at more reports than it has to, that counts others than it looks
    // at, or that is refused although one way is within the limit.
    #[test]
    fn a_search_looks_the_cheaper_way() {
        let whole = |elsewhere: u32, sought: Option<Sought>, limit: usize| {
            let (mut plotted, mut lookup) = crowded(elsewhere);
            lookup.sought = sought.unwrap_or(lookup.sought);
            Search::whole(&mut plotted.conn, &lookup, limit)
                .unwrap()
                .map(|part| (part.read.way, part.spent))
        };
        // Each of the 6 reports once, and the 2 on the head once more for both variants, against
        // the 4 results on the head and those elsewhere.
        assert_eq!(whole(0, None, 10), Some((Way::Results, 4)));
        assert_eq!(whole(1, None, 10), Some((Way::Results, 8)));
        assert_eq!(whole(2, None, 100), Some((Way::Reports, 10)));
        assert_eq!(whole(2, None, 10), Some((Way::Reports, 10)));
        assert_eq!(whole(2, None, 9), None);
        assert_eq!(whole(1, None, 9), Some((Way::Results, 8)));
        assert_eq!(whole(1, None, 8), Some((Way::Results, 8)));
        assert_eq!(whole(1, None, 7), None);
        assert_eq!(whole(0, None, 3), None);
        // One look at each of the 2 reports on the head for a benchmark, whatever it ran.
        let benchmark = Sought::Benchmarks(vec![BenchmarkId::try_from_raw(1).unwrap()]);
        assert_eq!(whole(2, Some(benchmark), 100), Some((Way::Reports, 8)));
    }

    // Kills: a walk with no limit on the reports of the testbed, one with none on those that are
    // searched for each thing sought, and one cut without a sign.
    #[test]
    fn the_newest_reports_are_limited_on_the_testbed_and_on_the_heads() {
        let (mut plotted, lookup) = crowded(1);
        let newest = |plotted: &mut Plotted, limit: usize| {
            let part = lookup.newest_reports(&mut plotted.conn, limit).unwrap();
            assert_eq!(part.cut, part.read.window.is_cut());
            let mut held = schema::report::table
                .filter(part.read.window.holds(part.read.way))
                .select(schema::report::end_time)
                .load::<DateTime>(&mut plotted.conn)
                .unwrap()
                .iter()
                .map(DateTime::timestamp)
                .collect::<Vec<_>>();
            held.sort_unstable();
            (held, part.spent, part.cut)
        };
        let all = (1..=6).collect::<Vec<_>>();
        assert_eq!(newest(&mut plotted, 12), (all.clone(), 6, false));
        // Two reports on the head for each of two variants are 4 looks.
        assert_eq!(newest(&mut plotted, 6), (all, 6, false));
        assert_eq!(newest(&mut plotted, 5), (vec![2, 3, 4, 5, 6], 5, true));
        assert_eq!(newest(&mut plotted, 2), (vec![5, 6], 2, true));

        // With three more, 4 of the 5 on the head may be searched for both variants.
        for seconds in 7..=9 {
            plotted.report(seconds, &[(1, 1)]);
        }
        assert_eq!(newest(&mut plotted, 9), ((2..=9).collect(), 9, true));
    }
}
