//! Which reports are looked at for what a plot draws.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    slice,
};

use bencher_schema::{
    context::DbConnection,
    model::project::{
        benchmark::BenchmarkId,
        branch::{head::HeadId, version::VersionId},
        report::{ReportId, report_benchmark::ReportBenchmarkId},
        testbed::TestbedId,
        variant::VariantId,
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::DefaultLoadingMode,
    sqlite::Sqlite,
};

use super::{Group, ReportAge, Wanted};
use crate::{
    budget::{KEPT, Part, fairly, growing, share},
    search::{MAX_IDS, to_i64},
};

/// The index entries walked at the cost of one report looked at. A way to find the reports that walks
/// more of them than its limit is worth counts as one that finds too many.
const ENTRIES_PER_REPORT: usize = 1 << 5;

/// The most variants that each report is searched for one by one.
pub(crate) const MAX_SOUGHT_VARIANTS: usize = 1 << 6;

/// The results that lines are of.
#[derive(Debug, Clone)]
pub(crate) enum Sought {
    Variants(Vec<VariantId>),
    Benchmarks(Vec<BenchmarkId>),
}

/// How far back every report is looked at.
#[derive(Default)]
pub(super) struct Look {
    /// The oldest report of each testbed that is looked at with every newer one, or `None` when all
    /// of them are.
    since: Vec<Option<ReportAge>>,
    /// The heads, and the variants or benchmarks, whose reports are all looked at.
    heads: HashSet<usize>,
    subjects: HashSet<usize>,
}

impl Look {
    /// The reports to look at: every one that can have what is wanted, or, when those are more than
    /// `limit`, the newest of each testbed. It spends one for each of them, or, when that is more,
    /// what it walked to find them.
    pub fn new(
        conn: &mut DbConnection,
        wanted: &Wanted,
        limit: usize,
    ) -> diesel::QueryResult<Part<(Self, HashSet<ReportId>)>> {
        let Part {
            read: every,
            spent: walked,
            cut,
        } = fewest(conn, wanted, limit)?;
        let (look, report_ids) = if cut {
            Self::newest(conn, wanted, limit)?
        } else {
            (Self::default(), every)
        };
        let spent = report_ids.len().max(walked.div_ceil(ENTRIES_PER_REPORT));
        Ok(Part {
            read: (look, report_ids),
            spent: spent.min(limit),
            cut,
        })
    }

    /// The newest reports of each testbed, and every one of a head, a variant, or a benchmark that has
    /// only a few, no more than `limit` together.
    fn newest(
        conn: &mut DbConnection,
        wanted: &Wanted,
        limit: usize,
    ) -> diesel::QueryResult<(Self, HashSet<ReportId>)> {
        let Wanted {
            window,
            head_ids,
            testbeds,
            sought,
        } = wanted;
        let mut look = Self::default();
        let mut report_ids = HashSet::new();
        // The newest reports of a testbed may have nothing of one with only a few.
        let few = share(limit.div_euclid(KEPT), head_ids.len() + sought.len());
        for (head, head_id) in head_ids.iter().enumerate() {
            let of_head = of_heads(conn, wanted, slice::from_ref(head_id), few)?;
            if !of_head.cut {
                report_ids.extend(of_head.read);
                look.heads.insert(head);
            }
        }
        for (subject, sought) in sought.each().iter().enumerate() {
            let with_subject = sought.reports(conn, few)?;
            if !with_subject.cut {
                report_ids.extend(with_subject.read);
                look.subjects.insert(subject);
            }
        }

        let left = limit.saturating_sub(report_ids.len());
        let newest = fairly(left, testbeds, |(testbed_id, spec_id), limit| {
            window.newest(conn, *testbed_id, *spec_id, limit)
        })?;
        for Part { read, cut, .. } in newest {
            look.since.push(read.last().copied().filter(|_| cut));
            report_ids.extend(read.into_iter().map(|(_, report_id)| report_id));
        }
        Ok((look, report_ids))
    }

    /// The oldest report from which on every one of a group is looked at, or `None` when they all
    /// are.
    pub fn since(&self, group: Group) -> Option<ReportAge> {
        let Self {
            since,
            heads,
            subjects,
        } = self;
        let Group {
            head,
            testbed,
            subject,
        } = group;
        let since = since.get(testbed).copied().flatten();
        since.filter(|_| !heads.contains(&head) && !subjects.contains(&subject))
    }
}

/// The reports of the versions of the heads, those on the testbeds, or those that ever had what is
/// sought: whichever are the fewest, unless each are more than `limit`. It spends the index entries
/// that it walks.
fn fewest(
    conn: &mut DbConnection,
    wanted: &Wanted,
    limit: usize,
) -> diesel::QueryResult<Part<HashSet<ReportId>>> {
    let Wanted {
        window,
        head_ids,
        testbeds: _,
        sought,
    } = wanted;
    let mut walked = 0;
    for limit in growing(limit) {
        let of_heads = of_heads(conn, wanted, head_ids, limit)?;
        let limit = if of_heads.cut {
            limit
        } else {
            of_heads.read.len()
        };
        let on_testbeds = window.reports(conn, limit)?;
        let limit = if on_testbeds.cut {
            limit
        } else {
            on_testbeds.read.len()
        };
        let with_sought = sought.reports(conn, limit)?;
        // Each of them that is not cut has no more reports than those after it.
        let ways = [with_sought, on_testbeds, of_heads];
        walked += ways.iter().map(|way| way.spent).sum::<usize>();
        if let Some(fewest) = ways.into_iter().find(|way| !way.cut) {
            return Ok(Part {
                spent: walked,
                ..fewest
            });
        }
    }
    Ok(Part {
        read: HashSet::new(),
        spent: walked,
        cut: true,
    })
}

/// The reports on the testbeds of the versions of some heads, unless there are more than `limit`
/// of either.
fn of_heads(
    conn: &mut DbConnection,
    wanted: &Wanted,
    head_ids: &[HeadId],
    limit: usize,
) -> diesel::QueryResult<Part<HashSet<ReportId>>> {
    let version_ids = schema::head_version::table
        .filter(schema::head_version::head_id.eq_any(head_ids))
        .limit(to_i64(limit).saturating_add(1))
        .select(schema::head_version::version_id)
        .load::<VersionId>(conn)?;
    if version_ids.len() > limit {
        return Ok(Part {
            read: HashSet::new(),
            spent: version_ids.len(),
            cut: true,
        });
    }
    let mut entries = Entries {
        walked: version_ids.len(),
        ..Entries::new(limit)
    };
    for version_ids in version_ids.chunks(MAX_IDS) {
        let reports = schema::report::table
            .filter(schema::report::version_id.eq_any(version_ids))
            .select((schema::report::id, schema::report::testbed_id))
            .load_iter::<(ReportId, TestbedId), DefaultLoadingMode>(conn)?;
        for report in reports {
            let (report_id, testbed_id) = report?;
            // Left out here and not by SQLite, so that each entry walked is counted.
            let is_wanted = wanted.testbeds.iter().any(|(on, _)| *on == testbed_id);
            entries.add(is_wanted.then_some(report_id));
            if !entries.are_few() {
                return Ok(entries.into());
            }
        }
    }
    Ok(entries.into())
}

/// The reports that the entries of an index name, while they are few.
struct Entries {
    report_ids: HashSet<ReportId>,
    walked: usize,
    limit: usize,
}

impl Entries {
    fn new(limit: usize) -> Self {
        Self {
            report_ids: HashSet::new(),
            walked: 0,
            limit,
        }
    }

    /// One more entry, with the report that it names if that is one that is looked for.
    fn add(&mut self, report_id: Option<ReportId>) {
        self.walked += 1;
        self.report_ids.extend(report_id);
    }

    fn are_few(&self) -> bool {
        self.report_ids.len() <= self.limit
            && self.walked <= self.limit.saturating_mul(ENTRIES_PER_REPORT)
    }
}

impl From<Entries> for Part<HashSet<ReportId>> {
    fn from(entries: Entries) -> Self {
        let cut = !entries.are_few();
        let Entries {
            report_ids,
            walked,
            limit: _,
        } = entries;
        Self {
            read: report_ids,
            spent: walked,
            cut,
        }
    }
}

impl Sought {
    /// The variants when they are few enough, and otherwise their benchmarks, which finds every
    /// variant that reported.
    pub fn new(variant_ids: Option<Vec<VariantId>>, benchmark_ids: Vec<BenchmarkId>) -> Self {
        variant_ids
            .filter(|variant_ids| variant_ids.len() <= MAX_SOUGHT_VARIANTS)
            .map_or(Self::Benchmarks(benchmark_ids), Self::Variants)
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Variants(ids) => ids.len(),
            Self::Benchmarks(ids) => ids.len(),
        }
    }

    /// Where the one that a variant of a benchmark is of stands among them.
    pub(super) fn subject(
        &self,
        variant_id: VariantId,
        benchmark_id: BenchmarkId,
    ) -> Option<usize> {
        match self {
            Self::Variants(ids) => ids.iter().position(|id| *id == variant_id),
            Self::Benchmarks(ids) => ids.iter().position(|id| *id == benchmark_id),
        }
    }

    /// Each of them by itself.
    pub(super) fn each(&self) -> Vec<Self> {
        match self {
            Self::Variants(ids) => ids.iter().map(|id| Self::Variants(vec![*id])).collect(),
            Self::Benchmarks(ids) => ids.iter().map(|id| Self::Benchmarks(vec![*id])).collect(),
        }
    }

    /// The results of any of them.
    fn every_result(&self) -> schema::report_benchmark::BoxedQuery<'_, Sqlite> {
        let results = schema::report_benchmark::table.into_boxed();
        match self {
            Self::Variants(ids) => results.filter(schema::report_benchmark::variant_id.eq_any(ids)),
            Self::Benchmarks(ids) => {
                results.filter(schema::report_benchmark::benchmark_id.eq_any(ids))
            },
        }
    }

    /// The reports that ever had any of them, unless they are more than `limit`.
    fn reports(
        &self,
        conn: &mut DbConnection,
        limit: usize,
    ) -> diesel::QueryResult<Part<HashSet<ReportId>>> {
        let results = self
            .every_result()
            .select(schema::report_benchmark::report_id);
        let mut entries = Entries::new(limit);
        for report_id in results.load_iter::<ReportId, DefaultLoadingMode>(conn)? {
            entries.add(Some(report_id?));
            if !entries.are_few() {
                break;
            }
        }
        Ok(entries.into())
    }

    /// The last `limit` results that one report has of any of them.
    pub(super) fn last_results(
        &self,
        conn: &mut DbConnection,
        report_id: ReportId,
        limit: usize,
    ) -> diesel::QueryResult<Part<Vec<ReportBenchmarkId>>> {
        let mut last = self
            .every_result()
            .filter(schema::report_benchmark::report_id.eq(report_id))
            .order(schema::report_benchmark::id.desc())
            .limit(to_i64(limit).saturating_add(1))
            .select(schema::report_benchmark::id)
            .load(conn)?;
        let cut = last.len() > limit;
        last.truncate(limit);
        Ok(Part {
            spent: last.len(),
            read: last,
            cut,
        })
    }

    /// The results that some reports have of them, at most `limit`, each with its report and where
    /// its variant or benchmark stands among them.
    pub(super) fn results(
        &self,
        conn: &mut DbConnection,
        report_ids: &[ReportId],
        limit: usize,
    ) -> diesel::QueryResult<Vec<(ReportId, ReportBenchmarkId, usize)>> {
        let results = schema::report_benchmark::table
            .filter(schema::report_benchmark::report_id.eq_any(report_ids))
            .limit(to_i64(limit));
        // All that the index of a variant or a benchmark has. With one more column, SQLite reads
        // every result of each report.
        let result = (
            schema::report_benchmark::report_id,
            schema::report_benchmark::id,
        );
        Ok(match self {
            Self::Variants(ids) => by_subject(
                results
                    .filter(schema::report_benchmark::variant_id.eq_any(ids))
                    .select((result, schema::report_benchmark::variant_id))
                    .load(conn)?,
                ids,
            ),
            Self::Benchmarks(ids) => by_subject(
                results
                    .filter(schema::report_benchmark::benchmark_id.eq_any(ids))
                    .select((result, schema::report_benchmark::benchmark_id))
                    .load(conn)?,
                ids,
            ),
        })
    }
}

fn by_subject<Id: Eq + Hash>(
    results: Vec<((ReportId, ReportBenchmarkId), Id)>,
    sought: &[Id],
) -> Vec<(ReportId, ReportBenchmarkId, usize)> {
    let subjects = sought.iter().zip(0..).collect::<HashMap<_, _>>();
    results
        .into_iter()
        .filter_map(|((report_id, id), of)| Some((report_id, id, *subjects.get(&of)?)))
        .collect()
}
