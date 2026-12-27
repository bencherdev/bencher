//! What the lines of a plot read of the results chosen for it.

use std::collections::{HashMap, HashSet};

use bencher_json::MetricName;
use bencher_schema::{
    context::DbConnection,
    model::project::{measure::MeasureId, metric::MetricId, variant::VariantId},
};

use super::{AskedMetrics, Chosen, Group, MetricOf, Names};
use crate::{
    budget::{Part, read_first},
    search::{MAX_IDS, unique},
};

/// A line, by what it reads.
pub(crate) struct LineRead {
    /// Its group and its variant, unless it has nothing to read.
    pub of: Option<(Group, VariantId)>,
    /// The metrics that it reads: the one of a name, or every one of the measure.
    pub metrics: Vec<(MeasureId, Option<MetricName>)>,
}

/// The lines of a plot, by the metrics that they read.
pub(crate) struct LineReads<'c> {
    chosen: &'c Chosen,
    /// Every metric that the lines read, by its result, unless they are to be read yet.
    held: Option<&'c [MetricOf]>,
    /// The group of each line.
    groups: Vec<Option<Group>>,
    /// The lines that read a metric, each with the place of the metric among those of the line.
    index: HashMap<MetricKey, Vec<(usize, usize)>>,
    variant_ids: Vec<VariantId>,
    measure_ids: Vec<MeasureId>,
    names: Vec<MetricName>,
}

/// A metric of a variant on a head and a testbed, by where these stand in what is wanted, with the
/// number of its name, or `None` for every metric of the measure.
type MetricKey = ((usize, usize), VariantId, MeasureId, Option<u32>);

/// A metric that a line reads.
#[derive(Clone, Copy)]
struct MetricRead {
    metric: MetricOf,
    line: usize,
    place: usize,
}

/// A row of a metric that a line reads.
pub(crate) struct LineRow<R> {
    pub line: usize,
    /// The place of the metric among those of the line.
    pub place: usize,
    pub metric: MetricOf,
    pub row: R,
}

impl<'c> LineReads<'c> {
    pub fn new(
        chosen: &'c Chosen,
        held: Option<&'c [MetricOf]>,
        lines: &[LineRead],
        names: &mut Names,
    ) -> Self {
        let mut index: HashMap<_, Vec<_>> = HashMap::new();
        for (line, LineRead { of, metrics }) in lines.iter().enumerate() {
            let Some((Group { head, testbed, .. }, variant_id)) = of else {
                continue;
            };
            for (place, (measure_id, name)) in metrics.iter().enumerate() {
                let name = name.as_ref().map(|name| names.number(name.clone()));
                let metric = ((*head, *testbed), *variant_id, *measure_id, name);
                index.entry(metric).or_default().push((line, place));
            }
        }
        let metrics = || lines.iter().flat_map(|line| &line.metrics);
        let names = unique(metrics().filter_map(|(_, name)| name.as_ref()));
        Self {
            chosen,
            held,
            groups: lines
                .iter()
                .map(|line| line.of.map(|(group, _)| group))
                .collect(),
            index,
            variant_ids: unique(lines.iter().filter_map(|line| Some(line.of?.1))),
            measure_ids: unique(metrics().map(|(measure_id, _)| *measure_id)),
            names: names.into_iter().cloned().collect(),
        }
    }

    /// Whether a line may have older points than those that it reads.
    pub fn is_cut(&self) -> bool {
        let mut groups = self.groups.iter().flatten();
        groups.any(|group| self.chosen.is_cut(*group))
    }

    /// The rows that `load` finds for the metrics of the lines, when they `cost` no more than
    /// `limit` together, and otherwise those of the newest results of each line. Given some metrics,
    /// `load` finds each of their rows, up to a limit, and given some rows, `cost` says what they
    /// add to those before them, unless that is more than a limit.
    pub fn rows<R, L, C>(
        &self,
        conn: &mut DbConnection,
        limit: usize,
        names: &mut Names,
        mut load: L,
        mut cost: C,
    ) -> diesel::QueryResult<Part<Vec<LineRow<R>>>>
    where
        R: Clone,
        L: FnMut(&mut DbConnection, &[MetricId], usize) -> diesel::QueryResult<Vec<(MetricId, R)>>,
        C: FnMut(&[LineRow<R>], usize) -> Option<usize>,
    {
        let groups = unique(self.groups.iter().flatten().copied());
        let results = self.chosen.in_order(&groups, limit);
        let Part { read, spent, cut } = read_first(limit, &results, |results, limit| {
            let rows = self.rows_of(conn, results, limit, names, &mut load)?;
            let read = rows.and_then(|rows| Some((cost(&rows, limit)?, rows)));
            let cut = read.is_none();
            let (spent, read) = read.unwrap_or_default();
            Ok::<_, diesel::result::Error>(Part { read, spent, cut })
        })?;
        let (rows, read) = read;
        let mut rows = rows.into_iter().flatten().collect::<Vec<_>>();
        if cut {
            let read = results.into_iter().take(read).collect::<HashSet<_>>();
            let kept = self
                .groups
                .iter()
                .map(|group| group.map(|group| self.chosen.kept(group, &read)))
                .collect::<Vec<_>>();
            rows.retain(|LineRow { line, metric, .. }| {
                let kept = kept.get(*line).copied().flatten();
                kept.is_some_and(|kept| kept.keeps(metric.result))
            });
        }
        Ok(Part {
            read: rows,
            spent,
            cut,
        })
    }

    /// The rows of some results, once for each line that reads them, or `None` when they are more
    /// than `limit`.
    fn rows_of<R, L>(
        &self,
        conn: &mut DbConnection,
        results: &[usize],
        limit: usize,
        names: &mut Names,
        load: &mut L,
    ) -> diesel::QueryResult<Option<Vec<LineRow<R>>>>
    where
        R: Clone,
        L: FnMut(&mut DbConnection, &[MetricId], usize) -> diesel::QueryResult<Vec<(MetricId, R)>>,
    {
        let Some(mut metrics) = self.metrics(conn, results, limit, names)? else {
            return Ok(None);
        };
        metrics.sort_unstable_by_key(|read| read.metric.id);
        let metrics = metrics
            .chunk_by(|read, next| read.metric.id == next.metric.id)
            .collect::<Vec<_>>();
        let mut rows = Vec::new();
        for metrics in metrics.chunks(MAX_IDS) {
            let ids = metrics.iter().filter_map(|reads| reads.first());
            let ids = ids.map(|read| read.metric.id).collect::<Vec<_>>();
            let one_more = (limit - rows.len()).saturating_add(1);
            for (id, row) in load(conn, &ids, one_more)? {
                let position = ids.binary_search(&id).ok();
                let reads = position.and_then(|position| metrics.get(position));
                rows.extend(reads.into_iter().copied().flatten().map(|read| {
                    let MetricRead {
                        metric,
                        line,
                        place,
                    } = *read;
                    LineRow {
                        line,
                        place,
                        metric,
                        row: row.clone(),
                    }
                }));
                if rows.len() > limit {
                    return Ok(None);
                }
            }
        }
        Ok(Some(rows))
    }

    /// The metrics of some results, once for each line that reads them, or `None` when they are more
    /// than `limit`.
    fn metrics(
        &self,
        conn: &mut DbConnection,
        results: &[usize],
        limit: usize,
        names: &mut Names,
    ) -> diesel::QueryResult<Option<Vec<MetricRead>>> {
        let mut reads = Vec::new();
        if let Some(held) = self.held {
            for result in results {
                let (_, from) = held.split_at(held.partition_point(|held| held.result < *result));
                let of_result = from.iter().take_while(|held| held.result == *result);
                reads.extend(of_result.flat_map(|metric| self.reading(*metric)));
            }
        } else {
            let asked = AskedMetrics {
                measure_ids: &self.measure_ids,
                variant_ids: Some(&self.variant_ids),
                names: Some(self.names.as_slice()).filter(|names| !names.is_empty()),
            };
            let read = self
                .chosen
                .metrics(conn, results, asked, limit, names, |metric| {
                    reads.extend(self.reading(metric));
                })?;
            if read.is_none() {
                return Ok(None);
            }
        }
        Ok(Some(reads).filter(|reads| reads.len() <= limit))
    }

    /// Each line that reads a metric.
    fn reading(&self, metric: MetricOf) -> impl Iterator<Item = MetricRead> {
        let MetricOf {
            result,
            variant_id,
            measure_id,
            name,
            ..
        } = metric;
        self.chosen
            .reading(result)
            .flat_map(move |Group { head, testbed, .. }| {
                [Some(name), None].into_iter().filter_map(move |name| {
                    self.index
                        .get(&((head, testbed), variant_id, measure_id, name))
                })
            })
            .flatten()
            .map(move |(line, place)| MetricRead {
                metric,
                line: *line,
                place: *place,
            })
    }
}
