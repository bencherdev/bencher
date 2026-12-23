//! What one request reads, however much its project stores.

/// The most that one request reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Budget {
    /// The variants read to choose the lines.
    pub variants: usize,
    /// The metrics read to learn which lines reported.
    pub names: usize,
    /// The reports that a step of the request looks at, as [`crate::search::Search`] counts them.
    pub reports: usize,
}

impl Budget {
    /// What one request may spend.
    pub const REQUEST: Self = Self {
        variants: 1 << 16,
        names: 1 << 21,
        reports: 1 << 22,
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

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use hegel::{TestCase, generators as gs};

    use super::{Part, share, within};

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
}
