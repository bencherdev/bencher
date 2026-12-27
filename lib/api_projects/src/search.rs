//! The reports of a window, and how a history finds what it reads in them, within its budget.

use std::{cmp, collections::HashSet, hash::Hash, ops::Add};

use bencher_json::DateTime;
use bencher_schema::{
    context::DbConnection,
    model::{
        project::{branch::head::HeadId, report::ReportId, testbed::TestbedId, variant::VariantId},
        spec::SpecId,
    },
    schema,
};
use diesel::{
    BoolExpressionMethods as _, BoxableExpression, ExpressionMethods as _, IntoSql as _,
    OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, SelectableExpression,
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
            .filter(self.ended(Way::Newest))
            .offset(to_i64(limit))
            .select(schema::report::id)
            .first::<ReportId>(conn)
            .optional()?;
        if more.is_some() {
            return Ok(None);
        }
        schema::report::table
            .filter(self.ended(Way::Newest))
            .count()
            .get_result(conn)
            .map(to_usize)
            .map(Some)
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
            Way::Newest => Box::new(schema::report::testbed_id.eq_any(testbed_ids)),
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

/// How a read finds the results of a variant in the reports of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// Walk the reports of one testbed from the newest back, so that a limit leaves the newest, and
    /// look in each for the variant.
    Newest,
    /// Walk every result that the variant ever had, and look at the report of each.
    Results,
}

/// One read: what it looks for in the reports of a window on a head.
#[derive(Debug, Clone)]
pub(crate) struct Lookup {
    pub window: ReportWindow,
    pub head_id: HeadId,
    pub variant_id: VariantId,
}

impl Lookup {
    /// How many results the variant ever had, unless the window has fewer reports or both are more
    /// than `limit`.
    fn fewer_results(
        &self,
        conn: &mut DbConnection,
        limit: usize,
    ) -> diesel::QueryResult<Option<usize>> {
        for limit in growing(limit) {
            let reports = self.window.count(conn, limit)?;
            let results = self.count_results(conn, reports.unwrap_or(limit))?;
            if results.is_some() || reports.is_some() {
                return Ok(results);
            }
        }
        Ok(None)
    }

    /// How many results the variant ever had, unless they are more than `limit`. Counted from an
    /// index alone.
    fn count_results(
        &self,
        conn: &mut DbConnection,
        limit: usize,
    ) -> diesel::QueryResult<Option<usize>> {
        let of_variant = schema::report_benchmark::variant_id.eq(self.variant_id);
        let more = schema::report_benchmark::table
            .filter(of_variant)
            .offset(to_i64(limit))
            .select(schema::report_benchmark::report_id)
            .first::<ReportId>(conn)
            .optional()?;
        if more.is_some() {
            return Ok(None);
        }
        schema::report_benchmark::table
            .filter(of_variant)
            .count()
            .get_result(conn)
            .map(to_usize)
            .map(Some)
    }

    /// The newest `limit` reports of the window.
    fn newest_reports(
        &self,
        conn: &mut DbConnection,
        limit: usize,
    ) -> diesel::QueryResult<Part<Search>> {
        let Part { read, spent, cut } = self.window.clone().walked(conn, limit)?;
        Ok(Part {
            read: Search {
                window: read,
                way: Way::Newest,
            },
            spent,
            cut,
        })
    }
}

/// A window with the way to read it that looks at fewer reports: each report of the window, or else
/// the one of each result that the variant ever had.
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
            Way::Newest => Box::new(
                schema::report_benchmark::report_id
                    .eq(schema::report::id + schema::head_version::id * 0),
            ),
            Way::Results => {
                Box::new(schema::report::id.eq(schema::report_benchmark::report_id + 0))
            },
        };
        Box::new(window.holds(*way).and(results))
    }
}

/// How the newest results of a variant are read from the reports of one testbed.
enum NewestSearch {
    /// From every result, which are fewer than the reports of the window, or, when they are more
    /// than the read may spend, from as many of the newest reports.
    Results { whole: Search, reports: usize },
    /// From the newest reports.
    Reports(Search),
}

impl NewestSearch {
    /// The search that looks at no more than `limit` reports in the way that it reads first.
    fn new(
        conn: &mut DbConnection,
        lookup: &Lookup,
        limit: usize,
    ) -> diesel::QueryResult<Part<Self>> {
        if let Some(results) = lookup.fewer_results(conn, limit)? {
            return Ok(Part {
                read: Self::Results {
                    whole: Search {
                        window: lookup.window.clone(),
                        way: Way::Results,
                    },
                    reports: limit,
                },
                spent: results,
                cut: false,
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
    fn read<T, F>(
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
    fn is_cut(&self) -> bool {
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
            branch::head::HeadId, report::ReportId, testbed::TestbedId, variant::VariantId,
        },
        schema,
    };
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _,
    };

    use super::{Lookup, NewestSearch, ReportWindow, Way, read_by_id};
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
                        for way in [Way::Newest, Way::Results] {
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

    /// A size that ran in 2 of the 6 reports on the testbed on the first head, and this many times in
    /// each of the others, which are on another head.
    fn crowded(elsewhere: u32) -> (Plotted, Lookup) {
        let mut plotted = Plotted::new();
        plotted.branch();
        let other = On {
            branch: 2,
            ..On::FIRST
        };
        plotted.report(1, &[(1, 1)]);
        plotted.report(4, &[(1, 1)]);
        for seconds in [2, 3, 5, 6] {
            plotted.report_on(other, seconds, &[(1, elsewhere)]);
        }
        let lookup = Lookup {
            window: ReportWindow::new(vec![testbed(1)], time(0), None, None),
            head_id: head(1),
            variant_id: VariantId::try_from_raw(1).unwrap(),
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

    // Kills: a read that looks at more reports than it has to, that counts others than it looks at,
    // or that is cut although one way is within the limit, and a walk cut without a sign.
    #[test]
    fn a_search_looks_the_cheaper_way() {
        let search = |elsewhere: u32, limit: usize| {
            let (mut plotted, lookup) = crowded(elsewhere);
            let part = NewestSearch::new(&mut plotted.conn, &lookup, limit).unwrap();
            assert_eq!(part.cut, part.read.is_cut());
            let way = match part.read {
                NewestSearch::Results { whole, .. } => whole.way,
                NewestSearch::Reports(search) => search.way,
            };
            (way, part.spent, part.cut)
        };
        // Each of the 6 reports once, against the 2 results on the head and those elsewhere.
        assert_eq!(search(0, 10), (Way::Results, 2, false));
        assert_eq!(search(0, 2), (Way::Results, 2, false));
        assert_eq!(search(0, 1), (Way::Newest, 1, true));
        assert_eq!(search(1, 6), (Way::Results, 6, false));
        assert_eq!(search(2, 10), (Way::Newest, 6, false));
        assert_eq!(search(2, 6), (Way::Newest, 6, false));
        assert_eq!(search(2, 5), (Way::Newest, 5, true));
    }
}
