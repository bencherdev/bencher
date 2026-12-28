use std::{
    collections::{BTreeMap, btree_map},
    iter::{Chain, Map},
    mem, slice, vec,
};

/// The most entries that a [`SmallMap`] holds in a list, as an insert moves those after it.
const MAX_LISTED: usize = 1 << 3;

/// A map in the order of its keys, which takes only the memory of its entries while they are few.
///
/// Most benchmarks report 1 variant, most variants a few measures, and most measures a few metrics.
/// A `BTreeMap` makes room for 11 entries for each of them and a `HashMap` for 4, which is most of
/// the memory that a payload's results take.
#[derive(Debug, Clone)]
pub enum SmallMap<K, V> {
    /// At most [`MAX_LISTED`] entries, in the order of their keys.
    Listed(Vec<(K, V)>),
    Mapped(BTreeMap<K, V>),
}

impl<K, V> Default for SmallMap<K, V> {
    fn default() -> Self {
        Self::Listed(Vec::new())
    }
}

impl<K, V> SmallMap<K, V> {
    pub fn len(&self) -> usize {
        match self {
            Self::Listed(entries) => entries.len(),
            Self::Mapped(entries) => entries.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> Iter<'_, K, V> {
        self.into_iter()
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        let (listed, mapped) = match self {
            Self::Listed(entries) => (entries.as_mut_slice(), None),
            Self::Mapped(entries) => (&mut [][..], Some(entries)),
        };
        listed
            .iter_mut()
            .map(|(_, value)| value)
            .chain(mapped.into_iter().flat_map(BTreeMap::values_mut))
    }
}

impl<K: Ord, V> SmallMap<K, V> {
    pub fn get(&self, key: &K) -> Option<&V> {
        match self {
            Self::Listed(entries) => {
                let index = search(entries, key).ok()?;
                entries.get(index).map(|(_, value)| value)
            },
            Self::Mapped(entries) => entries.get(key),
        }
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        match self {
            Self::Listed(entries) => {
                let index = search(entries, key).ok()?;
                entries.get_mut(index).map(|(_, value)| value)
            },
            Self::Mapped(entries) => entries.get_mut(key),
        }
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    /// Set the value of `key`, and return the one it had.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.with_room_for(&key) {
            Self::Listed(entries) => match search(entries, &key) {
                Ok(index) => entries
                    .get_mut(index)
                    .map(|(_, held)| mem::replace(held, value)),
                Err(index) => {
                    entries.reserve_exact(1);
                    entries.insert(index, (key, value));
                    None
                },
            },
            Self::Mapped(entries) => entries.insert(key, value),
        }
    }

    /// The value of `key`, which is the default one if it had none.
    pub fn or_default(&mut self, key: K) -> &mut V
    where
        V: Default,
    {
        match self.with_room_for(&key) {
            Self::Listed(entries) => {
                let (index, entry) = match search(entries, &key) {
                    Ok(index) => (index, entries.remove(index)),
                    Err(index) => {
                        entries.reserve_exact(1);
                        (index, (key, V::default()))
                    },
                };
                let (_, value) = entries.insert_mut(index, entry);
                value
            },
            Self::Mapped(entries) => entries.entry(key).or_default(),
        }
    }

    /// Keep only the entries that `keep` holds to.
    pub fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(&K, &mut V) -> bool,
    {
        match self {
            Self::Listed(entries) => entries.retain_mut(|(key, value)| keep(key, value)),
            Self::Mapped(entries) => entries.retain(keep),
        }
    }

    /// The map itself, which is no list any more if `key` would be 1 entry too many for one.
    fn with_room_for(&mut self, key: &K) -> &mut Self {
        if let Self::Listed(entries) = self
            && entries.len() == MAX_LISTED
            && search(entries, key).is_err()
        {
            *self = Self::Mapped(mem::take(entries).into_iter().collect());
        }
        self
    }
}

/// The place of `key` in `entries`, or the place it would take.
fn search<K: Ord, V>(entries: &[(K, V)], key: &K) -> Result<usize, usize> {
    entries.binary_search_by(|(held, _)| held.cmp(key))
}

impl<K: PartialEq, V: PartialEq> PartialEq for SmallMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl<K: Eq, V: Eq> Eq for SmallMap<K, V> {}

impl<K: Ord, V> Extend<(K, V)> for SmallMap<K, V> {
    fn extend<I>(&mut self, iter: I)
    where
        I: IntoIterator<Item = (K, V)>,
    {
        for (key, value) in iter {
            self.insert(key, value);
        }
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for SmallMap<K, V> {
    fn from_iter<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
    {
        let mut map = Self::default();
        map.extend(iter);
        map
    }
}

type Iter<'a, K, V> = Chain<
    Map<slice::Iter<'a, (K, V)>, fn(&'a (K, V)) -> (&'a K, &'a V)>,
    btree_map::Iter<'a, K, V>,
>;

impl<'a, K, V> IntoIterator for &'a SmallMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        let (listed, mapped) = match self {
            SmallMap::Listed(entries) => (entries.as_slice(), btree_map::Iter::default()),
            SmallMap::Mapped(entries) => (&[][..], entries.iter()),
        };
        let by_ref: fn(&'a (K, V)) -> (&'a K, &'a V) = |(key, value)| (key, value);
        listed.iter().map(by_ref).chain(mapped)
    }
}

impl<K, V> IntoIterator for SmallMap<K, V> {
    type Item = (K, V);
    type IntoIter = Chain<vec::IntoIter<(K, V)>, btree_map::IntoIter<K, V>>;

    fn into_iter(self) -> Self::IntoIter {
        let (listed, mapped) = match self {
            Self::Listed(entries) => (entries, BTreeMap::new()),
            Self::Mapped(entries) => (Vec::new(), entries),
        };
        listed.into_iter().chain(mapped)
    }
}

#[cfg(test)]
mod test_small_map {
    use std::{collections::BTreeMap, ops::Index};

    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{MAX_LISTED, SmallMap};

    impl<K: Ord, V, const N: usize> From<[(K, V); N]> for SmallMap<K, V> {
        fn from(entries: [(K, V); N]) -> Self {
            entries.into_iter().collect()
        }
    }

    impl<K: Ord, V> Index<&K> for SmallMap<K, V> {
        type Output = V;

        fn index(&self, index: &K) -> &V {
            self.get(index).expect("Missing key")
        }
    }

    /// Whatever is done to it, a small map holds what a `BTreeMap` holds, in its order.
    ///
    /// Kills: an insert at the wrong place, one that drops the value it replaces or keeps it, a
    /// list that loses an entry as it becomes a map, and an entry that is found under another key.
    #[hegel::test]
    fn property_small_map_is_a_btree_map(tc: TestCase) {
        let mut small = SmallMap::<u8, u8>::default();
        let mut map = BTreeMap::new();
        let steps = gs::vecs(gs::tuples!(
            gs::integers::<u8>().max_value(3),
            gs::integers::<u8>().max_value(15),
            gs::integers::<u8>(),
        ))
        .max_size(4 * MAX_LISTED);
        for (step, key, value) in tc.draw(steps) {
            match step {
                0 | 1 => assert_eq!(small.insert(key, value), map.insert(key, value)),
                2 => assert_eq!(small.or_default(key), map.entry(key).or_default()),
                _ => {
                    small.retain(|held, _| held % 4 != key % 4);
                    map.retain(|held, _| held % 4 != key % 4);
                },
            }
            assert_eq!(small.get(&key), map.get(&key));
            assert_eq!(small.get_mut(&key), map.get_mut(&key));
            assert_eq!(small.contains_key(&key), map.contains_key(&key));
            assert_eq!(small.len(), map.len());
            assert_eq!(small.is_empty(), map.is_empty());
            assert!(small.iter().eq(&map), "{small:?} is not {map:?}");
            assert!(small.values_mut().eq(map.values_mut()), "{small:?}");
        }
        assert_eq!(small, map.clone().into_iter().rev().collect());
        assert!(small.into_iter().eq(map), "not the same entries by value");
    }
}
