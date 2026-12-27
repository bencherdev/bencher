//! What one request reads and holds, however much its project stores.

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
/// together, and otherwise they are read [`fairly`].
pub(crate) fn within<P, T, E, F>(limit: usize, parts: &[P], mut read: F) -> Result<Vec<Part<T>>, E>
where
    F: FnMut(&P, usize) -> Result<Part<T>, E>,
{
    let mut left = limit;
    let mut whole = Vec::with_capacity(parts.len());
    for part in parts {
        let part = read(part, left)?;
        if part.cut {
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
    use std::convert::Infallible;

    use hegel::{TestCase, generators as gs};

    use super::{Part, share, whole_points, within};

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
