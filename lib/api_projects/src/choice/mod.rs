//! Which reports a plot reads. They are chosen first, from indexes and their own rows, within a
//! limit of what they cost to read. Everything else that a plot reads is read by the row identifiers
//! of their results, so it goes through each report once, and not once for each line.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use bencher_json::{DateTime, MetricName, project::report::Iteration};
use bencher_schema::{
    context::DbConnection,
    model::{
        project::{
            benchmark::BenchmarkId,
            branch::head::HeadId,
            measure::MeasureId,
            metric::MetricId,
            report::{ReportId, report_benchmark::ReportBenchmarkId},
            testbed::TestbedId,
            variant::VariantId,
        },
        spec::SpecId,
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, QueryDsl as _, RunQueryDsl as _,
    connection::DefaultLoadingMode, query_dsl::LoadQuery,
};

use crate::{
    budget::{Budget, Part, Run, by_worth, fairly, newest_that_fit, read_first, within},
    search::{MAX_IDS, ReportWindow, heads_of_report, metrics_of_result, read_by_id, to_i64},
};

mod lines;
mod look;

pub(crate) use lines::{LineRead, LineReads, LineRow};
pub(crate) use look::{MAX_SOUGHT_VARIANTS, Sought};

use look::Look;

/// What it costs to read a report: its row, and to find its heads and its results.
pub(crate) const REPORT_COST: usize = 6;

/// What it costs to read a result: its row, and to find its metrics.
pub(crate) const RESULT_COST: usize = 2;

/// What the lines of a plot are read from.
#[derive(Debug)]
pub(crate) struct Wanted {
    pub window: ReportWindow,
    pub head_ids: Vec<HeadId>,
    /// Each testbed with the spec that its reports ran on, or any.
    pub testbeds: Vec<(TestbedId, Option<SpecId>)>,
    pub sought: Sought,
}

/// The lines that are read from the same results: those on one head and one testbed, of one of the
/// variants or benchmarks sought. Each is told by where it stands in what is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Group {
    pub head: usize,
    pub testbed: usize,
    pub subject: usize,
}

impl Wanted {
    fn groups(&self) -> impl Iterator<Item = Group> {
        (0..self.head_ids.len()).flat_map(move |head| {
            (0..self.testbeds.len()).flat_map(move |testbed| {
                (0..self.sought.len()).map(move |subject| Group {
                    head,
                    testbed,
                    subject,
                })
            })
        })
    }

    /// Where a group stands among [`Self::groups`].
    fn position(&self, group: Group) -> usize {
        let Group {
            head,
            testbed,
            subject,
        } = group;
        (head * self.testbeds.len() + testbed) * self.sought.len() + subject
    }
}

/// Choose what each plot reads, within a budget that the plots share.
pub(crate) fn choose(
    conn: &mut DbConnection,
    wanted: Vec<Wanted>,
    budget: Budget,
) -> diesel::QueryResult<Vec<Chosen>> {
    let looks = within(budget.candidates, &wanted, |wanted, limit| {
        Look::new(conn, wanted, limit)
    })?;
    let candidates = wanted
        .into_iter()
        .zip(looks)
        .map(|(wanted, look)| Candidates::new(conn, wanted, look.read))
        .collect::<diesel::QueryResult<Vec<_>>>()?;
    let found = within(budget.results, &candidates, |candidates, limit| {
        candidates.results(conn, limit)
    })?;
    let candidates = candidates
        .into_iter()
        .zip(found)
        .map(|(candidates, found)| (candidates, found.read))
        .collect::<Vec<_>>();
    let runs = within(budget.work, &candidates, |(candidates, found), limit| {
        Ok::<_, diesel::result::Error>(candidates.fit(found, limit))
    })?;
    Ok(candidates
        .into_iter()
        .zip(runs)
        .map(|((candidates, found), runs)| Chosen::new(candidates, found, runs.read))
        .collect())
}

/// The reports looked at that can have a point of a line.
struct Candidates {
    wanted: Wanted,
    look: Look,
    /// The newest first.
    reports: Vec<Report>,
}

struct Report {
    id: ReportId,
    end_time: DateTime,
    /// Each head and testbed that it is on, by where they stand in what is wanted.
    places: Vec<(usize, usize)>,
}

/// A report by age, the newest last: a report is newer than another when it ended later.
type ReportAge = (i64, ReportId);

impl Report {
    fn age(&self) -> ReportAge {
        (self.end_time.timestamp(), self.id)
    }
}

type ReportRow = (
    (ReportId, TestbedId, Option<SpecId>),
    (DateTime, DateTime),
    HeadId,
);

/// The results of what is sought in the newest reports looked at.
struct Found {
    /// The newest first, and in a report the last stored first.
    results: Vec<ResultOf>,
    /// How many of the reports were searched for them.
    searched: usize,
    /// Where the variants or benchmarks stand of which the newest report has more results.
    more_of: HashSet<usize>,
}

struct ResultOf {
    /// Where its report stands among those looked at.
    report: usize,
    id: ReportBenchmarkId,
    /// Where its variant or benchmark stands among those sought.
    subject: usize,
}

impl Found {
    fn new(mut results: Vec<ResultOf>, searched: usize) -> Self {
        results.sort_unstable_by_key(|result| (result.report, Reverse(result.id)));
        Self {
            results,
            searched,
            more_of: HashSet::new(),
        }
    }
}

impl Candidates {
    fn new(
        conn: &mut DbConnection,
        wanted: Wanted,
        (look, report_ids): (Look, HashSet<ReportId>),
    ) -> diesel::QueryResult<Self> {
        let rows: Vec<ReportRow> = read_by_id(report_ids, |ids| {
            schema::report::table
                // The head that a report names is only the one that it was made on. A head that
                // started from there has the version of the report too.
                .inner_join(schema::head_version::table.on(heads_of_report()))
                .filter(schema::report::id.eq_any(ids))
                .filter(schema::head_version::head_id.eq_any(&wanted.head_ids))
                .select((
                    (
                        schema::report::id,
                        schema::report::testbed_id,
                        schema::report::spec_id,
                    ),
                    (schema::report::start_time, schema::report::end_time),
                    schema::head_version::head_id,
                ))
                .load::<ReportRow>(conn)
        })?;
        let mut reports = HashMap::new();
        for ((id, testbed_id, spec_id), times, head_id) in rows {
            let Some(head) = wanted.head_ids.iter().position(|head| *head == head_id) else {
                continue;
            };
            if !wanted.window.takes(testbed_id, id, times) {
                continue;
            }
            let testbeds = wanted.testbeds.iter().enumerate();
            let mut places = testbeds
                .filter(|(_, (on, spec))| {
                    *on == testbed_id && spec.is_none_or(|spec| spec_id == Some(spec))
                })
                .map(|(testbed, _)| (head, testbed))
                .peekable();
            // One on a spec that no line of its testbed names costs nothing more.
            if places.peek().is_some() {
                let (_, end_time) = times;
                let report = reports.entry(id).or_insert_with(|| Report {
                    id,
                    end_time,
                    places: Vec::new(),
                });
                report.places.extend(places);
            }
        }
        let mut reports = reports.into_values().collect::<Vec<_>>();
        reports.sort_unstable_by_key(|report| Reverse(report.age()));
        Ok(Self {
            wanted,
            look,
            reports,
        })
    }

    /// The results of as many of the newest reports as `limit` has room for, or, when it has none
    /// for the very newest, the last ones of that.
    fn results(&self, conn: &mut DbConnection, limit: usize) -> diesel::QueryResult<Part<Found>> {
        let ids = self.reports.iter().map(|report| report.id).enumerate();
        let ids = ids.collect::<Vec<_>>();
        let Part { read, spent, cut } = read_first(limit, &ids, |some, limit| {
            self.results_of(conn, some, limit)
        })?;
        let (results, searched) = read;
        if searched == 0
            && let Some((_, newest)) = ids.first()
        {
            return self.last_results(conn, *newest, limit);
        }
        Ok(Part {
            read: Found::new(results.into_iter().flatten().collect(), searched),
            spent,
            cut,
        })
    }

    /// The last results of the newest report, of which each variant or benchmark has an equal part of
    /// `limit`.
    fn last_results(
        &self,
        conn: &mut DbConnection,
        newest: ReportId,
        limit: usize,
    ) -> diesel::QueryResult<Part<Found>> {
        let parts = fairly(limit, &self.wanted.sought.each(), |sought, limit| {
            sought.last_results(conn, newest, limit)
        })?;
        let mut results = Vec::new();
        let mut more_of = HashSet::new();
        for (subject, Part { read, cut, .. }) in parts.into_iter().enumerate() {
            results.extend(read.into_iter().map(|id| ResultOf {
                report: 0,
                id,
                subject,
            }));
            if cut {
                more_of.insert(subject);
            }
        }
        Ok(Part {
            spent: results.len(),
            read: Found {
                more_of,
                ..Found::new(results, 1)
            },
            cut: true,
        })
    }

    fn results_of(
        &self,
        conn: &mut DbConnection,
        reports: &[(usize, ReportId)],
        limit: usize,
    ) -> diesel::QueryResult<Part<Vec<ResultOf>>> {
        let positions = reports
            .iter()
            .map(|(report, id)| (*id, *report))
            .collect::<HashMap<_, _>>();
        let ids = reports.iter().map(|(_, id)| *id).collect::<Vec<_>>();
        let mut results = Vec::new();
        for ids in ids.chunks(MAX_IDS) {
            let one_more = (limit - results.len()).saturating_add(1);
            let read = self.wanted.sought.results(conn, ids, one_more)?;
            results.extend(read.into_iter().filter_map(|(report_id, id, subject)| {
                Some(ResultOf {
                    report: *positions.get(&report_id)?,
                    id,
                    subject,
                })
            }));
            if results.len() > limit {
                return Ok(Part {
                    read: Vec::new(),
                    spent: limit,
                    cut: true,
                });
            }
        }
        Ok(Part {
            spent: results.len(),
            read: results,
            cut: false,
        })
    }

    /// The reports that each group keeps when what they cost has to fit in `limit`.
    fn fit(&self, found: &Found, limit: usize) -> Part<Vec<Run>> {
        let Self {
            wanted,
            look,
            reports,
        } = self;
        let mut costs = vec![0; reports.len()];
        let mut reports_with = vec![Vec::new(); wanted.sought.len()];
        for ResultOf {
            report, subject, ..
        } in &found.results
        {
            if let Some(cost) = costs.get_mut(*report) {
                if *cost == 0 {
                    *cost = REPORT_COST;
                }
                *cost += RESULT_COST;
            }
            if let Some(reports) = reports_with.get_mut(*subject)
                && reports.last() != Some(report)
            {
                reports.push(*report);
            }
        }

        let unsearched = reports.iter().skip(found.searched);
        let unsearched = unsearched
            .flat_map(|report| report.places.iter().copied())
            .collect::<HashSet<_>>();
        let newest = reports.first().into_iter();
        let newest = newest.flat_map(|report| &report.places).collect::<Vec<_>>();
        // How many of the newest reports have every one of a group that is as new, and whether the
        // group may have more than its results in these.
        let seen = wanted
            .groups()
            .map(|group| {
                if let Some(since) = look.since(group) {
                    let seen = reports.partition_point(|report| report.age() >= since);
                    return (seen, true);
                }
                let place = (group.head, group.testbed);
                let is_cut = unsearched.contains(&place)
                    || found.more_of.contains(&group.subject) && newest.contains(&&place);
                (found.searched, is_cut)
            })
            .collect::<Vec<_>>();
        let of_groups = wanted.groups().zip(&seen).map(|(group, (seen, _))| {
            let Group {
                head,
                testbed,
                subject,
            } = group;
            let reports_with = reports_with.get(subject).into_iter().flatten().copied();
            reports_with.filter(move |report| {
                report < seen
                    && reports
                        .get(*report)
                        .is_some_and(|report| report.places.contains(&(head, testbed)))
            })
        });
        let room = limit.div_euclid(REPORT_COST + RESULT_COST);
        let Part { read, spent, cut } = newest_that_fit(limit, room, of_groups.collect(), &costs);
        Part {
            read: read
                .into_iter()
                .zip(&seen)
                .map(|(run, (_, is_cut))| Run {
                    cut: run.cut || *is_cut,
                    ..run
                })
                .collect(),
            spent,
            cut,
        }
    }
}

/// The results that a plot reads, and which of its lines read each.
pub(crate) struct Chosen {
    wanted: Wanted,
    reports: Vec<Report>,
    /// The newest first, and in a report the last stored first.
    results: Vec<ResultOf>,
    /// Where the results of each variant or benchmark stand among them.
    results_with: Vec<Vec<usize>>,
    /// The reports that each group keeps.
    runs: Vec<Run>,
}

/// Which metrics of the results a plot asks for.
#[derive(Clone, Copy)]
pub(crate) struct AskedMetrics<'a> {
    pub measure_ids: &'a [MeasureId],
    /// Those of these variants, or of every one.
    pub variant_ids: Option<&'a [VariantId]>,
    /// Those with these names, or with any.
    pub names: Option<&'a [MetricName]>,
}

/// A metric of a result that a plot reads.
#[derive(Clone, Copy)]
pub(crate) struct MetricOf {
    /// Where its result stands among those that the plot reads, the newest first.
    pub result: usize,
    pub iteration: Iteration,
    pub benchmark_id: BenchmarkId,
    pub variant_id: VariantId,
    pub measure_id: MeasureId,
    /// Its name, by the number that [`Names`] gives it.
    pub name: u32,
    pub id: MetricId,
}

type MetricRow = (
    (ReportBenchmarkId, Iteration, BenchmarkId, VariantId),
    (MetricId, MeasureId, MetricName),
);

/// What was added up of the metrics of a plot, for each of the reads that they came in, and the
/// metrics themselves while they are held.
type EveryMetric<T> = (Vec<T>, Option<Vec<MetricOf>>);

/// The metric names that a request met, each with its number.
#[derive(Default)]
pub(crate) struct Names(HashMap<MetricName, u32>);

impl Names {
    pub fn number(&mut self, name: MetricName) -> u32 {
        let next = u32::try_from(self.0.len()).unwrap_or(u32::MAX);
        *self.0.entry(name).or_insert(next)
    }

    /// Each name with its number, in name order.
    pub fn in_order(&self) -> Vec<(&MetricName, u32)> {
        let names = self.0.iter().map(|(name, number)| (name, *number));
        let mut names = names.collect::<Vec<_>>();
        names.sort_unstable();
        names
    }
}

impl Chosen {
    fn new(candidates: Candidates, found: Found, runs: Vec<Run>) -> Self {
        let Candidates {
            wanted, reports, ..
        } = candidates;
        let mut chosen = Self {
            results_with: vec![Vec::new(); wanted.sought.len()],
            wanted,
            reports,
            results: Vec::new(),
            runs,
        };
        for result in found.results {
            if chosen.groups_of(&result).next().is_some() {
                if let Some(results_with) = chosen.results_with.get_mut(result.subject) {
                    results_with.push(chosen.results.len());
                }
                chosen.results.push(result);
            }
        }
        chosen
    }

    pub fn groups(&self) -> Vec<Group> {
        self.wanted.groups().collect()
    }

    /// The group of a line.
    pub fn group(
        &self,
        head_id: HeadId,
        testbed: (TestbedId, Option<SpecId>),
        (variant_id, benchmark_id): (VariantId, BenchmarkId),
    ) -> Option<Group> {
        let Wanted {
            window: _,
            head_ids,
            testbeds,
            sought,
        } = &self.wanted;
        Some(Group {
            head: head_ids.iter().position(|id| *id == head_id)?,
            testbed: testbeds.iter().position(|on| *on == testbed)?,
            subject: sought.subject(variant_id, benchmark_id)?,
        })
    }

    /// Whether a group may have older reports than those that it reads.
    pub fn is_cut(&self, group: Group) -> bool {
        self.run(group).cut
    }

    fn run(&self, group: Group) -> Run {
        let run = self.runs.get(self.wanted.position(group));
        run.copied().unwrap_or_default()
    }

    fn groups_of(&self, result: &ResultOf) -> impl Iterator<Item = Group> {
        let ResultOf {
            report, subject, ..
        } = *result;
        let places = self.reports.get(report).map(|report| &report.places);
        places
            .into_iter()
            .flatten()
            .map(move |(head, testbed)| Group {
                head: *head,
                testbed: *testbed,
                subject,
            })
            .filter(move |group| self.run(*group).keeps(report))
    }

    /// The groups that read a result.
    pub fn reading(&self, result: usize) -> impl Iterator<Item = Group> {
        let result = self.results.get(result);
        result.into_iter().flat_map(|result| self.groups_of(result))
    }

    /// The report of a result, and when it ended.
    pub fn report_of(&self, result: usize) -> Option<(ReportId, DateTime)> {
        let report = self.reports.get(self.results.get(result)?.report)?;
        Some((report.id, report.end_time))
    }

    /// The results that a group reads, the newest first.
    fn read_by(&self, group: Group) -> impl Iterator<Item = usize> + Clone {
        let results_with = self.results_with.get(group.subject);
        let results_with = results_with.into_iter().flatten().copied();
        results_with.filter(move |result| self.reading(*result).any(|of| of == group))
    }

    /// The results that some groups read, in the order in which a limit with room for `room` keeps
    /// them.
    fn in_order(&self, groups: &[Group], room: usize) -> Vec<usize> {
        let lines = groups.iter().map(|group| self.read_by(*group)).collect();
        let groups = groups.iter().copied().collect::<HashSet<_>>();
        by_worth(lines, room, self.results.len())
            .map(|(result, _)| result)
            .filter(|result| self.reading(*result).any(|group| groups.contains(&group)))
            .collect()
    }

    /// What a group keeps of its results when only some of them could be read.
    fn kept(&self, group: Group, read: &HashSet<usize>) -> Run {
        Run::of(self.read_by(group), |result| read.contains(&result))
    }

    /// Add up the metrics that a plot asks for of all that some groups read, or, when they are more
    /// than `limit`, of the newest results of each group. The metrics themselves are held, by their
    /// results, unless they are more than `held` or some are left out.
    pub fn every_metric<T, F>(
        &self,
        conn: &mut DbConnection,
        groups: &[Group],
        asked: AskedMetrics<'_>,
        (limit, held): (usize, usize),
        names: &mut Names,
        mut add: F,
    ) -> diesel::QueryResult<Part<EveryMetric<T>>>
    where
        T: Default,
        F: FnMut(&mut T, MetricOf),
    {
        let results = self.in_order(groups, limit);
        let mut every = Vec::new();
        let Part { read, spent, cut } = read_first(limit, &results, |results, limit| {
            let mut sum = T::default();
            let read = self.metrics(conn, results, asked, limit, names, |metric| {
                if every.len() < held {
                    every.push(metric);
                }
                add(&mut sum, metric);
            })?;
            Ok::<_, diesel::result::Error>(Part {
                read: sum,
                spent: read.unwrap_or(limit),
                cut: read.is_none(),
            })
        })?;
        let (sums, _) = read;
        every.sort_unstable_by_key(|metric| metric.result);
        Ok(Part {
            read: (sums, (!cut && spent <= held).then_some(every)),
            spent,
            cut,
        })
    }

    /// Go through the metrics of some results that a plot asks for, and say how many they are, or
    /// `None` once they are more than `limit`.
    fn metrics<F: FnMut(MetricOf)>(
        &self,
        conn: &mut DbConnection,
        results: &[usize],
        asked: AskedMetrics<'_>,
        limit: usize,
        names: &mut Names,
        mut each: F,
    ) -> diesel::QueryResult<Option<usize>> {
        let mut ids = results
            .iter()
            .filter_map(|result| Some((self.results.get(*result)?.id, *result)))
            .collect::<Vec<_>>();
        ids.sort_unstable();
        let mut read = 0;
        for some in ids.chunks(MAX_IDS) {
            let ids = some.iter().map(|(id, _)| *id).collect::<Vec<_>>();
            let one_more = (limit - read).saturating_add(1);
            let rows = metric_rows(&ids, asked, one_more)
                .load_iter::<MetricRow, DefaultLoadingMode>(conn)?;
            for row in rows {
                read += 1;
                if read > limit {
                    return Ok(None);
                }
                let ((result_id, iteration, benchmark_id, variant_id), metric) = row?;
                let (id, measure_id, name) = metric;
                let result = some.binary_search_by_key(&result_id, |(id, _)| *id);
                if let Some((_, result)) = result.ok().and_then(|position| some.get(position)) {
                    each(MetricOf {
                        result: *result,
                        iteration,
                        benchmark_id,
                        variant_id,
                        measure_id,
                        name: names.number(name),
                        id,
                    });
                }
            }
        }
        Ok(Some(read))
    }
}

/// The metrics of these results that a plot asks for.
fn metric_rows<'q>(
    result_ids: &'q [ReportBenchmarkId],
    asked: AskedMetrics<'q>,
    limit: usize,
) -> impl LoadQuery<'q, DbConnection, MetricRow> + use<'q> {
    let AskedMetrics {
        measure_ids,
        variant_ids,
        names,
    } = asked;
    // The arithmetic changes no value: it leaves SQLite no way to start from all that a measure or a
    // variant ever had.
    let mut query = schema::report_benchmark::table
        .inner_join(schema::metric::table.on(metrics_of_result()))
        .filter(schema::report_benchmark::id.eq_any(result_ids))
        .filter((schema::metric::measure_id + 0).eq_any(measure_ids))
        .limit(to_i64(limit))
        .select((
            (
                schema::report_benchmark::id,
                schema::report_benchmark::iteration,
                schema::report_benchmark::benchmark_id,
                schema::report_benchmark::variant_id,
            ),
            (
                schema::metric::id,
                schema::metric::measure_id,
                schema::metric::name,
            ),
        ))
        .into_boxed();
    if let Some(variant_ids) = variant_ids {
        query = query.filter((schema::report_benchmark::variant_id + 0).eq_any(variant_ids));
    }
    if let Some(names) = names {
        query = query.filter(schema::metric::name.eq_any(names));
    }
    query
}

#[cfg(test)]
mod tests {
    use bencher_json::DateTime;
    use bencher_schema::model::{
        project::{
            benchmark::BenchmarkId, branch::head::HeadId, report::ReportId, testbed::TestbedId,
            variant::VariantId,
        },
        spec::SpecId,
    };
    use diesel::{QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _};

    use super::{Chosen, Look, Sought, Wanted, choose, schema};
    use crate::{
        budget::Budget,
        search::ReportWindow,
        test_db::{On, Plotted},
    };

    const ELSEWHERE: On = On {
        branch: 2,
        testbed: 2,
        benchmark: 2,
    };

    fn testbed(id: i32) -> TestbedId {
        TestbedId::try_from_raw(id).unwrap()
    }

    /// The first variant of the first benchmark, on the first head and testbed, up to this many
    /// seconds in.
    fn wanted(seconds: i64) -> Wanted {
        let time = |seconds| DateTime::try_from(seconds).unwrap();
        Wanted {
            window: ReportWindow::new(vec![testbed(1)], time(0), Some(time(seconds)), None),
            head_ids: vec![HeadId::try_from_raw(1).unwrap()],
            testbeds: vec![(testbed(1), None)],
            sought: Sought::Variants(vec![VariantId::try_from_raw(1).unwrap()]),
        }
    }

    /// Every variant, in the order in which they first ran.
    fn every_variant(plotted: &mut Plotted) -> Sought {
        let variant_ids = schema::variant::table
            .order(schema::variant::id)
            .select(schema::variant::id)
            .load(&mut plotted.conn)
            .unwrap();
        Sought::Variants(variant_ids)
    }

    /// The reports that each group reads, the newest first, and whether it may have older ones.
    fn read(plotted: &mut Plotted, wanted: Wanted, budget: Budget) -> Vec<(Vec<i32>, bool)> {
        let chosen = choose(&mut plotted.conn, vec![wanted], budget).unwrap();
        groups_read(chosen.first().unwrap())
    }

    fn groups_read(chosen: &Chosen) -> Vec<(Vec<i32>, bool)> {
        let groups = chosen.groups().into_iter();
        groups
            .map(|group| {
                let results = chosen.read_by(group);
                let reports = results.map(|result| chosen.report_of(result).unwrap().0);
                let mut reports = reports.map(i32::from).collect::<Vec<_>>();
                reports.dedup();
                (reports, chosen.is_cut(group))
            })
            .collect()
    }

    /// Another branch, testbed, and benchmark, and `reports` that ran `on` them. They come before
    /// and after the ones that ran on the first of each.
    fn crowded(on: On, reports: i64) -> Plotted {
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.testbed();
        plotted.benchmark();
        plotted.report(5, &[(1, 1)]);
        for seconds in 1..=reports {
            plotted.report_on(on, seconds, &[(1, 1)]);
        }
        plotted.report(6, &[(1, 2)]);
        plotted.report(6, &[(1, 1)]);
        plotted.report(9, &[(1, 1)]);
        plotted
    }

    // Kills: a way to find the reports that finds others than another does, one that is given up
    // although it finds few enough, and one that is not given up when it finds too many.
    #[test]
    fn the_same_reports_are_read_whichever_way_finds_them() {
        let on = |branch, testbed, benchmark| On {
            branch,
            testbed,
            benchmark,
        };
        // Of the 3 ways, only the versions of the head, what has the variant, or the testbed finds
        // no more than 4 reports.
        for (elsewhere, way) in [
            (on(2, 1, 1), "versions"),
            (on(1, 1, 2), "results"),
            (on(1, 2, 1), "testbed"),
            (ELSEWHERE, "every way"),
        ] {
            let mut plotted = crowded(elsewhere, 12);
            let budget = |candidates| Budget {
                candidates,
                ..Budget::REQUEST
            };
            // The last two of the reports that ran on the first of each ended in one second.
            assert_eq!(
                read(&mut plotted, wanted(8), budget(4)),
                [(vec![15, 14, 1], false)],
                "{way}"
            );
            assert_eq!(
                read(&mut plotted, wanted(8), Budget::REQUEST),
                [(vec![15, 14, 1], false)],
                "{way}"
            );
            let mut last = wanted(6);
            last.window = ReportWindow::new(
                vec![testbed(1)],
                DateTime::try_from(0).unwrap(),
                Some(DateTime::try_from(6).unwrap()),
                Some(ReportId::try_from_raw(14).unwrap()),
            );
            assert_eq!(
                read(&mut plotted, last, budget(4)),
                [(vec![14, 1], false)],
                "{way}"
            );
        }
    }

    // Kills: reports looked for by all that the others of a testbed have, once each way finds too
    // many, so that a head or a variant with few of them loses them all, and a cut that is not said
    // of the groups that it may have left something out of, or said of those that it did not.
    #[test]
    fn a_quiet_head_and_a_quiet_variant_are_whole_beside_busy_ones() {
        let mut plotted = Plotted::new();
        plotted.branch();
        for seconds in 1..=2 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let busy = On {
            branch: 2,
            ..On::FIRST
        };
        plotted.report_on(busy, 3, &[(2, 1)]);
        for seconds in 4..=60 {
            plotted.report_on(busy, seconds, &[(1, 1)]);
        }
        let both = Wanted {
            head_ids: [1, 2].map(|id| HeadId::try_from_raw(id).unwrap()).to_vec(),
            sought: every_variant(&mut plotted),
            ..wanted(100)
        };

        // A quarter of the 32 for the 4 of them is enough for the 2 of the first head, and for the
        // 1 of the second variant.
        let budget = Budget {
            candidates: 32,
            ..Budget::REQUEST
        };
        let newest = (32..=60).rev().collect::<Vec<_>>();
        assert_eq!(
            read(&mut plotted, both, budget),
            [
                (vec![2, 1], false),
                (vec![], false),
                (newest, true),
                (vec![3], false),
            ]
        );
    }

    // Kills: a line that has a gap, or that is cut without a sign, because an old report is looked at
    // for another line, and the reports of another testbed are looked at from as far back as that.
    #[test]
    fn each_testbed_is_looked_at_as_far_back_as_its_own_reports() {
        // The second testbed has few reports, just as many as its part, or more, all of them older
        // than the newest of the first.
        for (order, reports, first, second) in [
            ([1, 2], 10, 40..=60, 1..=10),
            ([2, 1], 10, 40..=60, 1..=10),
            ([1, 2], 16, 46..=60, 1..=16),
            ([1, 2], 40, 46..=60, 25..=40),
        ] {
            let mut plotted = Plotted::new();
            plotted.testbed();
            for seconds in 1..=60 {
                let ran: &[_] = if seconds == 30 {
                    &[(1, 1), (2, 1)]
                } else {
                    &[(1, 1)]
                };
                plotted.report(seconds, ran);
            }
            let on = On {
                testbed: 2,
                ..On::FIRST
            };
            for seconds in 1..=reports {
                plotted.report_on(on, seconds, &[(1, 1)]);
            }
            let testbeds = order.map(testbed).to_vec();
            let time = |seconds| DateTime::try_from(seconds).unwrap();
            let both = Wanted {
                window: ReportWindow::new(testbeds.clone(), time(0), Some(time(100)), None),
                testbeds: testbeds.into_iter().map(|id| (id, None)).collect(),
                sought: every_variant(&mut plotted),
                ..wanted(100)
            };

            // The 1 report of the second variant, and the newest 31, of which each testbed has half
            // or what the other leaves.
            let budget = Budget {
                candidates: 32,
                ..Budget::REQUEST
            };
            let first = [(first.rev().collect(), true), (vec![30], false)];
            let second = second.rev().map(|seconds| 60 + seconds).collect();
            let second = [(second, reports > 16), (vec![], false)];
            let groups = if order == [1, 2] {
                [first, second]
            } else {
                [second, first]
            };
            assert_eq!(
                read(&mut plotted, both, budget),
                groups.concat(),
                "{order:?} {reports}"
            );
        }
    }

    /// This many more reports like one that has 1 result, each of a version of its own.
    fn copy(plotted: &mut Plotted, report: i32, copies: i32) {
        let first = plotted.reports + 1;
        plotted.reports += copies;
        plotted
            .conn
            .batch_execute(&format!(
                "WITH RECURSIVE ids(id) AS (
                    SELECT {first} UNION ALL SELECT id + 1 FROM ids WHERE id < {last}
                )
                INSERT INTO version (id, uuid, project_id, number)
                SELECT id, printf('%08x-0000-4000-8000-%012x', 0, id), {project_id}, id FROM ids;
                INSERT INTO report (id, uuid, project_id, head_id, version_id, testbed_id, adapter,
                    start_time, end_time, created)
                SELECT version.id, version.uuid, report.project_id, head_id, version.id, testbed_id,
                    adapter, start_time, end_time, created
                FROM version JOIN report ON report.id = {report} WHERE version.id >= {first};
                INSERT INTO head_version (head_id, version_id)
                SELECT head_id, version_id FROM report WHERE id >= {first};
                INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
                SELECT version.uuid, version.id, iteration, benchmark_id, variant_id
                FROM version JOIN report_benchmark ON report_id = {report}
                WHERE version.id >= {first};",
                last = plotted.reports,
                project_id = plotted.project.id,
            ))
            .unwrap();
    }

    // Kills: a way to find the reports that finds more than another, or that is walked to its end
    // although another one finds only a few, whichever that is, and one that is given up before the
    // limit when none does.
    #[test]
    fn the_way_that_finds_the_fewest_sets_the_price() {
        for copies in [10, 2_500] {
            for quiet in ["versions", "results", "testbed", "window", ""] {
                let on = On {
                    branch: if quiet == "versions" { 2 } else { 1 },
                    testbed: if quiet == "testbed" { 2 } else { 1 },
                    benchmark: if quiet == "results" { 2 } else { 1 },
                };
                let mut plotted = crowded(on, 1);
                copy(&mut plotted, 2, copies);

                let time = |seconds| DateTime::try_from(seconds).unwrap();
                // The copies ended in the first second.
                let start = if quiet == "window" { 2 } else { 0 };
                let wanted = Wanted {
                    window: ReportWindow::new(vec![testbed(1)], time(start), None, None),
                    ..wanted(100)
                };
                let looked = Look::new(&mut plotted.conn, &wanted, 1 << 15).unwrap();
                let (_, report_ids) = looked.read;
                let reports = if quiet.is_empty() { 5 + copies } else { 4 };
                assert!(!looked.cut, "{quiet} {copies}");
                assert_eq!(
                    i32::try_from(report_ids.len()),
                    Ok(reports),
                    "{quiet} {copies}"
                );
                // A few cost no more than the first 1,024 entries of each way, 32 for each of 96.
                let price = report_ids.len().max(96);
                let spent = looked.spent;
                assert!(spent <= price, "{quiet} {copies}: {spent}");
            }
        }
    }

    // Kills: a way that walks very many entries for the few reports that it finds, and a plot that
    // leaves the others of its page as much as if it had walked no more than these.
    #[test]
    fn what_is_walked_to_find_the_reports_is_limited() {
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.testbed();
        plotted.benchmark();
        plotted.report(1, &[(1, 100)]);
        for seconds in 2..=9 {
            plotted.report(seconds, &[(2, 1)]);
        }
        for seconds in 1..=4 {
            plotted.report_on(ELSEWHERE, seconds, &[(1, 1)]);
        }
        let budget = |candidates| Budget {
            candidates,
            ..Budget::REQUEST
        };
        // The first variant has 1 report, with 100 results. The entries of these are what 4 reports
        // are worth, and the head and the testbed have 9.
        assert_eq!(
            read(&mut plotted, wanted(10), budget(4)),
            [(vec![1], false)]
        );
        assert_eq!(read(&mut plotted, wanted(10), budget(3)), [(vec![], true)]);

        // The other plot has 4 reports, on a head and a testbed of their own.
        for (candidates, first) in [(8, (vec![1], false)), (7, (vec![], true))] {
            let other = Wanted {
                window: ReportWindow::new(
                    vec![testbed(2)],
                    DateTime::try_from(0).unwrap(),
                    None,
                    None,
                ),
                head_ids: vec![HeadId::try_from_raw(2).unwrap()],
                testbeds: vec![(testbed(2), None)],
                sought: Sought::Benchmarks(vec![BenchmarkId::try_from_raw(2).unwrap()]),
            };
            let page = vec![wanted(10), other];
            let page = choose(&mut plotted.conn, page, budget(candidates)).unwrap();
            assert_eq!(
                page.iter().flat_map(groups_read).collect::<Vec<_>>(),
                [first, (vec![13, 12, 11, 10], false)],
                "{candidates}"
            );
        }
    }

    // Kills: the reports of the head that a branch had before left out, those of a version that
    // two heads share given to only one of them, and one of them charged twice.
    #[test]
    fn heads_share_the_reports_of_their_versions() {
        let mut plotted = Plotted::new();
        for seconds in 1..=4 {
            plotted.report(seconds, &[(1, 1)]);
        }
        // The branch starts over from its second version, and runs twice more.
        plotted
            .conn
            .batch_execute(
                "INSERT INTO head (id, uuid, branch_id, created)
                VALUES (2, '00000000-0000-4000-8000-000000000002', 1, 0);
                UPDATE branch SET head_id = 2 WHERE id = 1;
                INSERT INTO head_version (head_id, version_id) VALUES (2, 1), (2, 2);",
            )
            .unwrap();
        for seconds in 5..=6 {
            let on = On {
                branch: 2,
                ..On::FIRST
            };
            plotted.report_on(on, seconds, &[(1, 1)]);
        }
        let heads = |ids: &[i32]| Wanted {
            head_ids: ids
                .iter()
                .map(|id| HeadId::try_from_raw(*id).unwrap())
                .collect(),
            ..wanted(10)
        };
        let (old, new) = (vec![4, 3, 2, 1], vec![6, 5, 2, 1]);
        // All 6 reports, each with its result.
        let budget = |work| Budget {
            work,
            ..Budget::REQUEST
        };
        assert_eq!(
            read(&mut plotted, heads(&[1]), budget(4 * 8)),
            [(old.clone(), false)]
        );
        assert_eq!(
            read(&mut plotted, heads(&[2]), budget(4 * 8)),
            [(new.clone(), false)]
        );
        assert_eq!(
            read(&mut plotted, heads(&[1, 2]), budget(6 * 8)),
            [(old, false), (new, false)]
        );
        assert_eq!(
            read(&mut plotted, heads(&[1, 2]), budget(6 * 8 - 1)),
            [(vec![4, 3, 2], true), (vec![6, 5, 2], true)]
        );
    }

    // Kills: a report whose results cost nothing, one charged for a spec that no line names, and a
    // limit that is not reached although one more report would fit.
    #[test]
    fn a_report_costs_more_with_each_of_its_results() {
        let mut plotted = Plotted::new();
        for seconds in 1..=4 {
            plotted.report(seconds, &[(1, 3)]);
        }
        plotted.spec(100, 1..=2);
        let budget = |work| Budget {
            work,
            ..Budget::REQUEST
        };
        // Each costs 6, and 2 for each of its 3 iterations.
        for (work, reports) in [
            (48, vec![4, 3, 2, 1]),
            (47, vec![4, 3, 2]),
            (24, vec![4, 3]),
            (23, vec![4]),
            // The newest is read whatever it costs.
            (1, vec![4]),
        ] {
            let cut = reports.len() < 4;
            assert_eq!(
                read(&mut plotted, wanted(10), budget(work)),
                [(reports, cut)],
                "{work}"
            );
        }
        let on_spec = Wanted {
            testbeds: vec![(testbed(1), Some(SpecId::try_from_raw(100).unwrap()))],
            ..wanted(10)
        };
        assert_eq!(
            read(&mut plotted, on_spec, budget(24)),
            [(vec![2, 1], false)]
        );
    }

    // Kills: a line that keeps fewer reports than its part because each has several of its results.
    #[test]
    fn a_line_keeps_as_many_reports_however_many_results_each_has() {
        let mut plotted = Plotted::new();
        for seconds in 1..=4 {
            plotted.report(seconds, &[(2, 3)]);
        }
        for seconds in 5..=60 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let both = Wanted {
            sought: every_variant(&mut plotted),
            ..wanted(100)
        };
        // Room for 16 reports with 1 result, and a quarter of it for the newest 2 of each line. The 2
        // with 3 results cost as much as 3 of the others.
        let budget = Budget {
            work: 16 * 8,
            ..Budget::REQUEST
        };
        assert_eq!(
            read(&mut plotted, both, budget),
            [(vec![4, 3], true), ((48..=60).rev().collect(), true)]
        );
    }

    // Kills: a report that is charged although it has nothing of what is sought.
    #[test]
    fn a_report_without_results_costs_nothing() {
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.testbed();
        for (seconds, size) in (1..).zip([1, 2, 1, 2, 1, 2]) {
            plotted.report(seconds, &[(size, 1)]);
        }
        // The size has more reports elsewhere, so all 6 of the head are looked at.
        let elsewhere = On {
            benchmark: 1,
            ..ELSEWHERE
        };
        for seconds in 1..=4 {
            plotted.report_on(elsewhere, seconds, &[(1, 1)]);
        }
        for (work, reports) in [(3 * 8, vec![5, 3, 1]), (3 * 8 - 1, vec![5, 3])] {
            let budget = Budget {
                work,
                ..Budget::REQUEST
            };
            let cut = reports.len() < 3;
            assert_eq!(
                read(&mut plotted, wanted(10), budget),
                [(reports, cut)],
                "{work}"
            );
        }
    }

    // Kills: plots of a page that each hold all that their newest report has, however much that is,
    // the first of its results held in place of the last, and a line that has more of them and does
    // not say so, or that says so although it has none, such as one on a branch without reports.
    #[test]
    fn plots_share_the_results_of_a_report_that_has_too_many() {
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.report(1, &[(1, 1), (2, 20)]);
        let sought = every_variant(&mut plotted);
        let one = || Wanted {
            head_ids: [1, 2].map(|id| HeadId::try_from_raw(id).unwrap()).to_vec(),
            sought: sought.clone(),
            ..wanted(10)
        };
        let budget = Budget {
            results: 24,
            ..Budget::REQUEST
        };
        let page = choose(&mut plotted.conn, vec![one(), one(), one()], budget).unwrap();
        assert_eq!(page.len(), 3);
        for chosen in page {
            let held = chosen.results.iter().map(|result| i32::from(result.id));
            assert_eq!(held.collect::<Vec<_>>(), [21, 20, 19, 18, 17, 16, 15, 1]);
            assert_eq!(
                groups_read(&chosen),
                [
                    (vec![1], false),
                    (vec![1], true),
                    (vec![], false),
                    (vec![], false),
                ]
            );
        }
    }

    // Kills: more results looked at than the limit, reports counted as searched whose results were
    // not all read, a newest report with nothing because it has more of them than that, and a head
    // that is not cut although a report that it shares was not searched.
    #[test]
    fn the_newest_results_are_looked_at() {
        let mut plotted = Plotted::new();
        plotted.report(1, &[(1, 1)]);
        plotted.report(2, &[(1, 2)]);
        plotted.report(3, &[(1, 5)]);
        // Another branch starts from the last of these versions.
        plotted.branch();
        plotted
            .conn
            .batch_execute(
                "INSERT INTO head_version (head_id, version_id) SELECT 2, id FROM version;",
            )
            .unwrap();
        let benchmark = || Wanted {
            head_ids: [1, 2].map(|id| HeadId::try_from_raw(id).unwrap()).to_vec(),
            sought: Sought::Benchmarks(vec![BenchmarkId::try_from_raw(1).unwrap()]),
            ..wanted(10)
        };
        for (results, reports) in [
            (8, vec![3, 2, 1]),
            (7, vec![3, 2]),
            (6, vec![3]),
            (4, vec![3]),
        ] {
            let budget = Budget {
                results,
                ..Budget::REQUEST
            };
            let cut = reports.len() < 3;
            assert_eq!(
                read(&mut plotted, benchmark(), budget),
                [(reports.clone(), cut), (reports, cut)],
                "{results}"
            );
        }
    }

    // Kills: older reports that are not said to be left out once the newest one has more results than
    // the limit, of a line that has all of its own there and of one that has none, and more results
    // of the newest one that are not said of a branch that has only that one.
    #[test]
    fn a_newest_report_with_too_many_results_leaves_out_the_older_ones() {
        let mut plotted = Plotted::new();
        plotted.report(1, &[(1, 1), (2, 1), (3, 1)]);
        plotted.report(2, &[(1, 6), (2, 20)]);
        plotted.branch();
        plotted
            .conn
            .batch_execute("INSERT INTO head_version (head_id, version_id) VALUES (2, 2);")
            .unwrap();
        let every = Wanted {
            head_ids: [1, 2].map(|id| HeadId::try_from_raw(id).unwrap()).to_vec(),
            sought: every_variant(&mut plotted),
            ..wanted(10)
        };
        // The third has nothing there, and half of the limit is just what the first has.
        let budget = Budget {
            results: 12,
            ..Budget::REQUEST
        };
        assert_eq!(
            read(&mut plotted, every, budget),
            [
                (vec![2], true),
                (vec![2], true),
                (vec![], true),
                (vec![2], false),
                (vec![2], true),
                (vec![], false),
            ]
        );
    }

    // Kills: the newest reports of a testbed looked at although the window ended before them.
    #[test]
    fn the_newest_reports_of_the_window_are_looked_at() {
        let mut plotted = Plotted::new();
        for seconds in 1..=40 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let budget = Budget {
            candidates: 8,
            ..Budget::REQUEST
        };
        assert_eq!(
            read(&mut plotted, wanted(20), budget),
            [((13..=20).rev().collect(), true)]
        );
    }

    // Kills: the reports that a version has on other testbeds taken for ones that it has on those of
    // the plot, and ones that cost nothing to walk.
    #[test]
    fn a_version_with_many_reports_on_another_testbed_is_walked_within_the_limit() {
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.testbed();
        let on = |branch, testbed| On {
            branch,
            testbed,
            ..On::FIRST
        };
        plotted.report(1, &[(1, 1)]);
        for seconds in 2..=40 {
            plotted.report_on(on(1, 2), seconds, &[(1, 1)]);
            plotted.report_on(on(2, 1), seconds, &[(1, 1)]);
        }
        plotted
            .conn
            .batch_execute(
                "DELETE FROM head_version WHERE head_id = 1 AND version_id <> 1;
                UPDATE report SET version_id = 1 WHERE testbed_id = 2;",
            )
            .unwrap();
        // The 1 version of the head has 1 report on the testbed, and 39 on the other.
        for (candidates, read_of_head) in [(2, (vec![1], false)), (1, (vec![], true))] {
            let budget = Budget {
                candidates,
                ..Budget::REQUEST
            };
            assert_eq!(
                read(&mut plotted, wanted(100), budget),
                [read_of_head],
                "{candidates}"
            );
        }
    }

    // Kills: a version whose reports are walked to their end although they are more than the limit,
    // and versions, or reports on a testbed, that cost nothing to walk.
    #[test]
    fn a_version_with_very_many_reports_is_walked_no_further_than_the_limit() {
        let on = On {
            benchmark: 2,
            ..On::FIRST
        };
        let mut plotted = crowded(on, 1);
        copy(&mut plotted, 2, 2_500);
        plotted
            .conn
            .batch_execute(
                "UPDATE report SET version_id = 2 WHERE id > 5;
                DELETE FROM head_version WHERE version_id > 105;",
            )
            .unwrap();
        let looked = Look::new(&mut plotted.conn, &wanted(100), 1 << 15).unwrap();
        let (_, report_ids) = looked.read;
        assert_eq!((report_ids.len(), looked.cut), (4, false));
        // The 105 versions, 1,025 of their reports, as many on the testbed, and the 4 results: 32 for
        // each of 68.
        assert_eq!(looked.spent, 68);
    }
}
