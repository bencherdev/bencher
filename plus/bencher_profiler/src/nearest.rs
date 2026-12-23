//! Finds the symbol that each address is in, with memory for the addresses alone, however many
//! symbols there are.

use crate::clock::Clock;

pub(crate) struct Nearest<'a, N> {
    /// In order.
    addresses: &'a [u64],
    found: Vec<Found<N>>,
}

struct Found<N> {
    /// The symbol whose size covers the address and that starts closest to it.
    covering: Option<(u64, N)>,
    /// Where the closest symbol before the address starts, of those after the address before it, with
    /// its name if it has no size of its own.
    before: Option<(u64, Option<N>)>,
}

/// How far a symbol reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Extent {
    Size(u64),
    /// To the next symbol, as the kernel's list and assembly leave it.
    ToNext,
}

impl<'a, N> Nearest<'a, N>
where
    N: Clone,
{
    pub(crate) fn new(addresses: &'a [u64]) -> Self {
        Self {
            addresses,
            found: addresses
                .iter()
                .map(|_address| Found {
                    covering: None,
                    before: None,
                })
                .collect(),
        }
    }

    /// Adds a symbol. `wins` says whether it names an address over the symbol that did so far, which
    /// starts at the given place and has the given name. Symbols without a size are asked about only if
    /// they start at the same place, since each ends where the next starts.
    pub(crate) fn offer<F>(
        &mut self,
        start: u64,
        extent: Extent,
        name: &N,
        wins: F,
        clock: &mut Clock,
    ) where
        F: Fn(u64, &N) -> bool,
    {
        let first = self.addresses.partition_point(|address| *address < start);
        let Some((_, found)) = self.found.split_at_mut_checked(first) else {
            return;
        };
        if let Some(Found { before, .. }) = found.first_mut()
            && before.as_ref().is_none_or(|(known, taken)| {
                start > *known
                    || (start == *known
                        && taken
                            .as_ref()
                            .is_some_and(|taken| extent != Extent::ToNext || wins(*known, taken)))
            })
        {
            *before = Some((start, (extent == Extent::ToNext).then(|| name.clone())));
        }
        let Extent::Size(size) = extent else {
            return;
        };
        let addresses = self.addresses.iter().skip(first);
        for (address, Found { covering, .. }) in addresses.zip(found) {
            if *address - start >= size || clock.is_up() {
                return;
            }
            if covering
                .as_ref()
                .is_none_or(|(known, taken)| wins(*known, taken))
            {
                *covering = Some((start, name.clone()));
            }
        }
    }

    /// The name of each address that has one, with the address's index.
    pub(crate) fn finish(self) -> impl Iterator<Item = (usize, N)> {
        let mut before = None;
        self.found
            .into_iter()
            .enumerate()
            .filter_map(move |(index, found)| {
                if found.before.is_some() {
                    before = found.before;
                }
                let name = match found.covering {
                    Some((_start, name)) => Some(name),
                    None => before.as_ref().and_then(|(_start, name)| name.clone()),
                };
                Some((index, name?))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hegel::{TestCase, generators as gs};

    use super::*;

    fn clock() -> Clock {
        Clock::new(Duration::from_secs(60))
    }

    fn named(
        addresses: &[u64],
        symbols: &[(u64, Extent, &'static str)],
    ) -> Vec<(u64, &'static str)> {
        let mut nearest = Nearest::new(addresses);
        for (start, extent, name) in symbols {
            let wins = |known, _: &_| *start > known;
            nearest.offer(*start, *extent, name, wins, &mut clock());
        }
        nearest
            .finish()
            .map(|(index, name)| (addresses[index], name))
            .collect()
    }

    // Kills a name for an address past the end of its symbol, an inner symbol that hides the rest of
    // the one around it, and a symbol without a size that reaches past the next one.
    #[test]
    fn each_address_gets_the_closest_symbol_that_holds_it() {
        use Extent::{Size, ToNext};
        let addresses = [5, 10, 15, 19, 20, 30, 40, 45, 55];
        let symbols = [
            (10, Size(10), "outer"),
            (14, Size(2), "inner"),
            (28, ToNext, "label"),
            (42, Size(1), "short"),
            (50, ToNext, "last"),
        ];
        let expected = [
            (10, "outer"),
            (15, "inner"),
            (19, "outer"),
            (30, "label"),
            (40, "label"),
            (55, "last"),
        ];

        assert_eq!(named(&addresses, &symbols), expected);
        let mut reversed = symbols;
        reversed.reverse();
        assert_eq!(named(&addresses, &reversed), expected, "in any order");
    }

    // Kills a search that differs from looking at every symbol for every address.
    #[hegel::test]
    fn property_the_search_agrees_with_one_that_looks_at_every_symbol(tc: TestCase) {
        let small = || gs::integers::<u64>().max_value(40);
        let mut addresses = tc.draw(gs::vecs(small()).max_size(12));
        addresses.sort_unstable();
        addresses.dedup();
        let symbols: Vec<(u64, u64)> = tc
            .draw(gs::vecs(small()).max_size(10))
            .into_iter()
            .map(|start| (start, tc.draw(small())))
            .collect();
        let mut nearest = Nearest::new(&addresses);
        for (index, (start, size)) in symbols.iter().enumerate() {
            nearest.offer(
                *start,
                Extent::Size(*size),
                &index,
                |known, _index| *start > known,
                &mut clock(),
            );
        }

        let found: Vec<_> = nearest.finish().collect();

        let expected: Vec<_> = addresses
            .iter()
            .enumerate()
            .filter_map(|(at, address)| {
                let holds = |(start, size): (u64, u64)| (start..start + size).contains(address);
                let best = symbols
                    .iter()
                    .enumerate()
                    .filter(|(_index, symbol)| holds(**symbol))
                    .min_by_key(|(index, (start, _size))| (std::cmp::Reverse(*start), *index))?;
                Some((at, best.0))
            })
            .collect();
        assert_eq!(found, expected);
    }
}
