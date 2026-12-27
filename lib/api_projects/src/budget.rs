//! What one request reads and holds, however much its project stores.

use std::{iter, mem::replace};

#[cfg(feature = "plus")]
use bencher_schema::model::project::threshold::changepoint_watcher::MAX_THRESHOLDS;

/// The most that one request reads and holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Budget {
    /// The variants read to choose the lines.
    pub variants: usize,
    /// The metrics read to learn which lines reported.
    pub names: usize,
    /// The reports that a step of the request looks at, as [`crate::search::Search`] counts them.
    pub reports: usize,
    /// The reports that the plots look at to choose those that they read, or, when that is more, what
    /// they walk to find them.
    pub candidates: usize,
    /// The results in those reports that are looked at.
    pub results: usize,
    /// What the reports that the plots read cost: [`crate::choice::REPORT_COST`] for each, and
    /// [`crate::choice::RESULT_COST`] for each of its results.
    pub work: usize,
    /// The rows read for the lines, one for each metric, each threshold that checked it, and each
    /// line that reads it.
    pub rows: usize,
    /// The values that the lines hold: each has one, or a null, at every point.
    pub points: usize,
    /// The thresholds on the branches and testbeds of the lines that no threshold checked, looked
    /// at to learn which changepoint models watch them.
    #[cfg(feature = "plus")]
    pub thresholds: usize,
    /// The changepoint models among them that could watch the lines, as [`MAX_THRESHOLDS`] counts
    /// them.
    #[cfg(feature = "plus")]
    pub watchers: usize,
    /// The alerts of one report that a page orders by the names of their lines.
    pub alerts: usize,
}

impl Budget {
    /// What one request may spend.
    pub const REQUEST: Self = Self {
        variants: 1 << 16,
        names: 1 << 21,
        reports: 1 << 22,
        candidates: 1 << 15,
        results: 1 << 20,
        work: 1 << 16,
        rows: 1 << 18,
        points: 1 << 21,
        #[cfg(feature = "plus")]
        thresholds: 1 << 16,
        #[cfg(feature = "plus")]
        watchers: MAX_THRESHOLDS,
        alerts: 1 << 18,
    };
}

/// One part of a request, as far as the limit it was read with let it.
#[derive(Debug, Clone)]
pub(crate) struct Part<T> {
    pub read: T,
    pub spent: usize,
    /// Whether the limit left some of it out.
    pub cut: bool,
}

/// Read the parts of a request that share `limit`. Each is read whole when they fit in it
/// together, and otherwise they are read [`fairly`]. One alone has all of it at once.
pub(crate) fn within<P, T, E, F>(limit: usize, parts: &[P], mut read: F) -> Result<Vec<Part<T>>, E>
where
    F: FnMut(&P, usize) -> Result<Part<T>, E>,
{
    let mut left = limit;
    let mut whole = Vec::with_capacity(parts.len());
    for part in parts {
        let part = read(part, left)?;
        if part.cut && parts.len() > 1 {
            // They are read again, and are not to be held twice.
            drop((whole, part));
            return fairly(limit, parts, read);
        }
        left = left.saturating_sub(part.spent);
        whole.push(part);
    }
    Ok(whole)
}

/// Read the parts of a request that do not fit in `limit` together. None is held to less than an
/// equal part of it, and those that need more are read once more with what the others leave.
pub(crate) fn fairly<P, T, E, F>(limit: usize, parts: &[P], mut read: F) -> Result<Vec<Part<T>>, E>
where
    F: FnMut(&P, usize) -> Result<Part<T>, E>,
{
    let mut left = limit;
    let mut shared = Vec::with_capacity(parts.len());
    for (position, part) in parts.iter().enumerate() {
        let part = read(part, share(left, parts.len() - position))?;
        left = left.saturating_sub(part.spent);
        shared.push(part);
    }

    let mut cut = shared
        .iter_mut()
        .zip(parts)
        .filter(|(shared, _)| shared.cut)
        .collect::<Vec<_>>();
    if left < cut.len() {
        return Ok(shared);
    }
    left += cut.iter().map(|(shared, _)| shared.spent).sum::<usize>();
    let mut parts_left = cut.len();
    for (shared, part) in &mut cut {
        **shared = read(part, share(left, parts_left))?;
        left = left.saturating_sub(shared.spent);
        parts_left -= 1;
    }
    Ok(shared)
}

/// An equal part of `total` for each of `parts`, and never nothing.
pub(crate) fn share(total: usize, parts: usize) -> usize {
    total.checked_div(parts).unwrap_or(total).max(1)
}

/// Limits that grow up to `limit`, for a search that can go several ways and tries them all with one
/// after the other: the way that finds the least sets the price of all of them.
pub(crate) fn growing(limit: usize) -> impl Iterator<Item = usize> {
    iter::successors(Some(limit.min(1 << 10)), move |last| {
        (*last < limit).then(|| limit.min(last.saturating_mul(8)))
    })
}

/// How many parts [`read_first`] reads at first.
const FIRST_PARTS: usize = 1 << 9;

/// Read the parts of a request in their order for as long as they fit in `limit`, and return each
/// read with how many parts all of them are of. One that does not fit is of no use, since its rows
/// come in another order than its parts. So each is of twice as many parts as the one before it,
/// until one is of too many, and of fewer from there on.
pub(crate) fn read_first<P, T, E, F>(
    limit: usize,
    parts: &[P],
    mut read: F,
) -> Result<Part<(Vec<T>, usize)>, E>
where
    F: FnMut(&[P], usize) -> Result<Part<T>, E>,
{
    let mut first = Vec::new();
    let mut spent = 0usize;
    let mut unread = parts;
    let mut size = FIRST_PARTS;
    let mut grows = true;
    while !unread.is_empty() {
        let (some, rest) = unread.split_at(size.min(unread.len()));
        let part = read(some, limit.saturating_sub(spent))?;
        if !part.cut {
            first.push(part.read);
            spent = spent.saturating_add(part.spent);
            unread = rest;
            if grows {
                size = size.saturating_mul(2);
            }
        } else if some.len() > 1 {
            size = some.len().div_ceil(4);
            grows = false;
        } else {
            break;
        }
    }
    Ok(Part {
        read: (first, parts.len() - unread.len()),
        spent,
        cut: !unread.is_empty(),
    })
}

/// One in this many of what a limit has room for is kept for the newest of each line.
pub(crate) const KEPT: usize = 4;

/// What a line keeps of what it shares with others, each told by its age: 0 for the newest of all.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Run {
    /// The oldest that the line keeps, and it keeps everything newer that it has.
    pub oldest: Option<usize>,
    /// Whether the line has more than that.
    pub cut: bool,
}

impl Run {
    /// The newest of a line, up to the first that is not kept.
    pub fn of<L, F>(line: L, is_kept: F) -> Self
    where
        L: Iterator<Item = usize>,
        F: Fn(usize) -> bool,
    {
        let mut run = Self::default();
        for age in line {
            if !is_kept(age) {
                return Self { cut: true, ..run };
            }
            run.oldest = Some(age);
        }
        run
    }

    pub fn keeps(self, age: usize) -> bool {
        self.oldest.is_some_and(|oldest| age <= oldest)
    }
}

/// What lines share, in the order in which a limit with room for `room` of it keeps it: the newest of
/// each line in turns, up to its part of [`KEPT`], and then the newest of `all`. Each comes once,
/// and with whether it is the very newest of a line. A line has its own newest first.
pub(crate) fn by_worth<L>(
    mut lines: Vec<L>,
    room: usize,
    all: usize,
) -> impl Iterator<Item = (usize, bool)>
where
    L: Iterator<Item = usize> + Clone,
{
    let not_empty = lines.iter().filter(|line| (*line).clone().next().is_some());
    let own = share(room.div_euclid(KEPT), not_empty.count());
    let mut seen = vec![false; all];
    (0..own)
        .map_while(move |turn| {
            let ages = lines.iter_mut().filter_map(Iterator::next);
            let ages = ages.map(|age| (age, turn == 0)).collect::<Vec<_>>();
            (!ages.is_empty()).then_some(ages)
        })
        .flatten()
        .chain((0..all).map(|age| (age, false)))
        .filter(move |(age, _)| seen.get_mut(*age).is_some_and(|seen| !replace(seen, true)))
}

/// What each line keeps of what the lines share, whose `costs` come newest first: all of it when
/// they fit in `limit` together, and otherwise what fits in the order of [`by_worth`], which has
/// `room` for so many. The very newest of a line is kept whatever it costs.
pub(crate) fn newest_that_fit<L>(
    limit: usize,
    room: usize,
    lines: Vec<L>,
    costs: &[usize],
) -> Part<Vec<Run>>
where
    L: Iterator<Item = usize> + Clone,
{
    let total = costs.iter().sum::<usize>();
    let cut = total > limit;
    let mut kept = vec![!cut; costs.len()];
    let mut spent = total;
    if cut {
        spent = 0;
        for (age, is_newest) in by_worth(lines.clone(), room, costs.len()) {
            if let (Some(cost), Some(kept)) = (costs.get(age), kept.get_mut(age))
                && (is_newest || spent + cost <= limit)
            {
                spent += cost;
                *kept = true;
            }
        }
    }
    Part {
        read: lines
            .into_iter()
            .map(|line| Run::of(line, |age| kept.get(age) == Some(&true)))
            .collect(),
        spent,
        cut,
    }
}

/// The rows of the first points that fit in `limit`, each point with all of its rows or left out.
/// A row comes with its point and what it spends, and the rows of a point come together.
pub(crate) fn whole_points<K, R, E, I>(rows: I, limit: usize) -> Result<Part<Vec<R>>, E>
where
    K: PartialEq,
    I: Iterator<Item = Result<(K, usize, R), E>>,
{
    let mut read = Vec::new();
    let mut spent = 0usize;
    // The last point, with the rows and what they spent before it.
    let mut last = None;
    for row in rows {
        let (point, size, row) = row?;
        let (rows_before, spent_before) = match &last {
            Some((last, before)) if *last == point => *before,
            Some(_) | None => (read.len(), spent),
        };
        spent = spent.saturating_add(size);
        if spent > limit {
            read.truncate(rows_before);
            return Ok(Part {
                read,
                spent: spent_before,
                cut: true,
            });
        }
        last = Some((point, (rows_before, spent_before)));
        read.push(row);
    }
    Ok(Part {
        read,
        spent,
        cut: false,
    })
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, convert::Infallible};

    use hegel::{TestCase, generators as gs};

    use super::{FIRST_PARTS, Part, newest_that_fit, read_first, share, whole_points, within};

    /// What each part spends of a limit, by how much it needs.
    fn spent(limit: usize, needs: &[usize]) -> Vec<Part<()>> {
        within(limit, needs, |need, limit| {
            Ok::<_, Infallible>(Part {
                read: (),
                spent: limit.min(*need),
                cut: *need > limit,
            })
        })
        .unwrap()
    }

    // Kills: a part cut although all of them fit, parts that together spend more than the limit,
    // one held to less than an equal part, and one cut to it while the others leave room.
    #[hegel::test]
    #[hegel::explicit_test_case(needs = vec![90_usize, 0, 0, 10], limit = 100_usize)]
    #[hegel::explicit_test_case(needs = vec![200_usize, 0, 0, 10], limit = 100_usize)]
    #[hegel::explicit_test_case(needs = vec![200_usize, 200, 200, 200], limit = 100_usize)]
    fn property_parts_share_a_limit(tc: TestCase) {
        let needs = tc.draw(
            gs::vecs(gs::integers::<usize>().min_value(0).max_value(100))
                .min_size(1)
                .max_size(8),
        );
        // At least one for each part.
        let limit = tc.draw(gs::integers::<usize>().min_value(8).max_value(300));

        let parts = spent(limit, &needs);
        let total = parts.iter().map(|part| part.spent).sum::<usize>();
        let cut = parts.iter().filter(|part| part.cut).count();

        assert!(total <= limit);
        assert_eq!(cut == 0, needs.iter().sum::<usize>() <= limit);
        let equal = share(limit, needs.len());
        for (part, need) in parts.iter().zip(&needs) {
            assert!(part.spent >= equal.min(*need));
            assert_eq!(part.cut, part.spent < *need);
        }
        if cut > 0 && needs.iter().filter(|need| **need > equal).count() == 1 {
            assert_eq!(total, limit, "the one that needs more has all that is left");
        }
    }

    // Kills: parts read out of their order or more than once, one left out although it fits, one kept
    // that does not, and reads that go through all of the parts again after each that is too many.
    #[hegel::test]
    #[hegel::explicit_test_case(needs = vec![1_usize; 3 * FIRST_PARTS], limit = 3 * FIRST_PARTS)]
    #[hegel::explicit_test_case(needs = vec![1_usize; 3 * FIRST_PARTS], limit = 3 * FIRST_PARTS - 1)]
    #[hegel::explicit_test_case(needs = vec![7_usize, 1, 1], limit = 6_usize)]
    fn property_first_parts_are_all_that_fit(tc: TestCase) {
        let need = gs::integers::<usize>().min_value(0).max_value(9);
        let needs = tc.draw(gs::vecs(need).max_size(4 * FIRST_PARTS));
        let limit = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(9 * FIRST_PARTS),
        );

        let mut rows = 0;
        let parts = needs.iter().copied().enumerate().collect::<Vec<_>>();
        let read = read_first(limit, &parts, |parts, limit| {
            let need = parts.iter().map(|(_, need)| need).sum::<usize>();
            rows += need.min(limit + 1);
            Ok::<_, Infallible>(Part {
                read: parts.to_vec(),
                spent: need,
                cut: need > limit,
            })
        });
        let Part { read, spent, cut } = read.unwrap();
        let (read, count) = read;

        let fit = (0..=needs.len())
            .take_while(|count| needs[..*count].iter().sum::<usize>() <= limit)
            .count()
            - 1;
        assert_eq!(count, fit);
        assert_eq!(read.concat(), parts[..fit]);
        assert_eq!(spent, needs[..fit].iter().sum::<usize>());
        assert_eq!(cut, fit < needs.len());
        assert!(rows <= 4 * limit + 40, "{rows} rows for {limit}");
    }

    // Kills: a line with nothing, one that is cut without a sign or although all of them fit, more
    // kept than the limit has room for, and a line that has a gap.
    #[hegel::test]
    #[hegel::explicit_test_case(
        lines = vec![vec![0_usize, 1, 2, 9], vec![9]],
        costs = vec![1_usize; 10],
        limit = 4_usize
    )]
    #[hegel::explicit_test_case(
        lines = vec![vec![0_usize, 1, 2, 9], vec![9]],
        costs = vec![1_usize; 10],
        limit = 10_usize
    )]
    #[hegel::explicit_test_case(
        lines = vec![vec![0_usize], vec![1], vec![2]],
        costs = vec![9_usize; 10],
        limit = 10_usize
    )]
    fn property_lines_keep_the_newest_that_fit(tc: TestCase) {
        const ALL: usize = 10;
        let age = gs::integers::<usize>().min_value(0).max_value(ALL - 1);
        let lines = tc.draw(gs::vecs(gs::vecs(age)).max_size(4));
        let cost = gs::integers::<usize>().min_value(1).max_value(9);
        let costs = tc.draw(gs::vecs(cost).min_size(ALL).max_size(ALL));
        let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(90));
        let lines = lines
            .into_iter()
            .map(BTreeSet::from_iter)
            .collect::<Vec<_>>();

        let ages = lines.iter().map(|line| line.iter().copied()).collect();
        let Part { read, spent, cut } = newest_that_fit(limit, limit, ages, &costs);

        assert_eq!(cut, costs.iter().sum::<usize>() > limit);
        let newest = lines.iter().filter_map(BTreeSet::first);
        let newest = newest.collect::<BTreeSet<_>>();
        let newest = newest.into_iter().map(|age| costs[*age]).sum::<usize>();
        assert!(spent <= limit.max(newest));
        let mut kept = BTreeSet::new();
        for (line, run) in lines.iter().zip(&read) {
            let keeps = line.iter().filter(|age| run.keeps(**age));
            let keeps = keeps.copied().collect::<Vec<_>>();
            assert!(keeps.iter().eq(line.iter().take(keeps.len())));
            assert_eq!(keeps.is_empty(), line.is_empty());
            assert_eq!(run.cut, keeps.len() < line.len());
            assert!(cut || !run.cut);
            kept.extend(keeps);
        }
        assert!(kept.into_iter().map(|age| costs[age]).sum::<usize>() <= spent);
    }

    // Kills: more or less than a quarter kept for the newest of each line, and a part of it kept for
    // a line that has nothing.
    #[test]
    fn each_line_has_an_equal_part_of_a_quarter() {
        let lines = vec![0..100, 100..120, 120..120];
        let Part { read, .. } = newest_that_fit(80, 80, lines, &[1; 120]);
        let kept = read.iter().map(|run| (run.oldest, run.cut));
        assert_eq!(
            kept.collect::<Vec<_>>(),
            [(Some(69), true), (Some(109), true), (None, false)]
        );
    }

    // Kills: a point kept with only some of its rows, one left out that ends at the limit, and a
    // row counted as one whatever it spends.
    #[test]
    fn a_point_is_whole_or_left_out() {
        let rows = [('a', 1), ('a', 1), ('b', 3), ('c', 1), ('c', 1)];
        let read = |limit| {
            let rows = rows
                .iter()
                .enumerate()
                .map(|(row, (point, size))| Ok::<_, Infallible>((*point, *size, row)));
            let Part { read, spent, cut } = whole_points(rows, limit).unwrap();
            (read, spent, cut)
        };
        assert_eq!(read(1), (vec![], 0, true));
        assert_eq!(read(2), (vec![0, 1], 2, true));
        assert_eq!(read(4), (vec![0, 1], 2, true));
        assert_eq!(read(6), (vec![0, 1, 2], 5, true));
        assert_eq!(read(7), (vec![0, 1, 2, 3, 4], 7, false));
    }
}
