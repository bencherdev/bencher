use std::{collections::HashMap, fmt, str::FromStr, sync::Arc};

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

#[cfg(feature = "db")]
use super::jsonb;
use super::{ParameterKey, ParameterScalar, ParameterSet, ParameterSetInput, ParametersError};

/// The most sets one parameters filter may name as input.
///
/// Only [`ParameterFilterInput`] enforces it, never a read, for the same reason
/// [`MAX_PARAMETER_KEYS`](super::MAX_PARAMETER_KEYS) is only enforced on input.
pub const MAX_FILTER_SETS: usize = 8;

/// A filter over variants: a list of parameter sets, OR across the list and
/// subset match within each set.
///
/// A variant matches when any set of the list is a subset of it, so a filter
/// names only the keys it cares about and a variant that pins more keys still
/// matches. The empty list matches every variant, and so does a list holding the
/// empty set, because the empty set is a subset of everything: both are match all,
/// and both canonicalize to the same empty list here and to `NULL` in the column.
///
/// The canonical form sorts the sets by their RFC 8785 canonical bytes, drops
/// duplicates, and drops any set that another set of the list already covers, so
/// `[{"a":1},{"a":1.0}]` and `[{"a":1},{"a":1,"b":2}]` are both one set and any
/// spelling of one filter is one stored value.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Jsonb))]
pub struct ParameterFilter(
    // Shared by every clone, since a filter goes with each value that its threshold checked.
    Arc<[ParameterSet]>,
);

impl ParameterFilter {
    /// The canonical filter over these sets.
    #[must_use]
    pub fn new(sets: Vec<ParameterSet>) -> Self {
        // The empty set is a subset of every variant, so a list holding it
        // matches everything the rest of the list could have narrowed.
        if sets.iter().any(ParameterSet::is_empty) {
            return Self::default();
        }
        let mut canonical = sets
            .into_iter()
            .map(|set| (set.canonical(), set))
            .collect::<Vec<_>>();
        canonical.sort_by(|(left, _), (right, _)| left.as_bytes().cmp(right.as_bytes()));
        canonical.dedup_by(|(left, _), (right, _)| left == right);
        // A set that another one covers matches nothing that other one does not, so
        // it narrows the filter by nothing. Duplicates are already gone, so no two
        // sets cover each other and this can never drop both.
        let covered = canonical
            .iter()
            .map(|(_, set)| {
                canonical
                    .iter()
                    .any(|(_, smaller)| smaller != set && smaller.is_subset_of(set))
            })
            .collect::<Vec<_>>();
        Self(
            canonical
                .into_iter()
                .zip(covered)
                .filter(|(_, covered)| !covered)
                .map(|((_, set), _)| set)
                .collect(),
        )
    }

    /// Whether this filter matches every variant.
    ///
    /// A match all filter is stored as `NULL`, so this is what decides that.
    #[must_use]
    pub fn is_match_all(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether this filter matches a variant.
    #[must_use]
    pub fn matches(&self, variant: &ParameterSet) -> bool {
        self.is_match_all() || self.0.iter().any(|set| set.is_subset_of(variant))
    }

    /// The sets this filter names, in canonical order.
    #[must_use]
    pub fn sets(&self) -> &[ParameterSet] {
        &self.0
    }

    /// The RFC 8785 (JCS) canonical serialization of this filter.
    #[must_use]
    pub fn canonical(&self) -> String {
        let mut canonical = String::from("[");
        for (index, set) in self.0.iter().enumerate() {
            if index > 0 {
                canonical.push(',');
            }
            canonical.push_str(&set.canonical());
        }
        canonical.push(']');
        canonical
    }

    /// The `SQLite` JSONB encoding of the canonical form.
    ///
    /// A filter is only ever written by this encoder, never minted in SQL, but it
    /// is read back through `SQLite`'s own JSON functions, so it is encoded the way
    /// `SQLite` encodes a JSON array of the same objects.
    #[cfg(feature = "db")]
    pub fn to_jsonb(&self) -> Result<Vec<u8>, jsonb::JsonbError> {
        let mut array = jsonb::Array::default();
        for set in self.0.iter() {
            array.push(&set.to_jsonb()?);
        }
        array.into_blob()
    }
}

/// Many filters, which a variant is matched against all at once.
///
/// Each key of the variant is looked up once, and not once for each set of each filter.
#[derive(Debug, Clone, Default)]
pub struct ParameterFilters {
    filters: usize,
    /// The filter that each set is of, and how many keys the set has.
    sets: Vec<(usize, usize)>,
    /// The sets that have a key at a value.
    having: HashMap<(ParameterKey, ParameterScalar), Vec<usize>>,
}

impl ParameterFilters {
    pub fn push(&mut self, filter: &ParameterFilter) {
        // The empty set matches what the empty list does.
        let every = [ParameterSet::default()];
        let sets = if filter.is_match_all() {
            every.as_slice()
        } else {
            filter.sets()
        };
        for ParameterSet(set) in sets {
            let index = self.sets.len();
            self.sets.push((self.filters, set.len()));
            for (key, value) in set {
                let entry = (key.clone(), value.clone());
                self.having.entry(entry).or_default().push(index);
            }
        }
        self.filters += 1;
    }

    /// Whether each filter, in the order they were pushed, matches a variant, as
    /// [`ParameterFilter::matches`] says of 1.
    #[must_use]
    pub fn matches(&self, variant: &ParameterSet) -> Vec<bool> {
        let mut missing: Vec<usize> = self.sets.iter().map(|(_, keys)| *keys).collect();
        for (key, value) in &variant.0 {
            let having = self.having.get(&(key.clone(), value.clone()));
            for &index in having.into_iter().flatten() {
                if let Some(missing) = missing.get_mut(index) {
                    *missing -= 1;
                }
            }
        }
        let mut matches = vec![false; self.filters];
        for ((filter, _), missing) in self.sets.iter().zip(missing) {
            if let Some(matches) = matches.get_mut(*filter) {
                *matches |= missing == 0;
            }
        }
        matches
    }
}

impl fmt::Display for ParameterFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.canonical())
    }
}

impl FromStr for ParameterFilter {
    type Err = ParametersError;

    fn from_str(filter: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(filter).map_err(ParametersError::Json)
    }
}

impl Serialize for ParameterFilter {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ParameterFilter {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Vec::<ParameterSet>::deserialize(deserializer).map(Self::new)
    }
}

/// A list of parameter sets.
///
/// Written out by hand for the same reason [`ParameterSet`]'s is: the element has
/// a hand written schema, and a newtype over a `Vec` does not derive to the array
/// the wire carries.
#[cfg(feature = "schema")]
impl JsonSchema for ParameterFilter {
    fn schema_name() -> String {
        "ParameterFilter".to_owned()
    }

    fn json_schema(generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        parameter_filter_schema(ParameterSet::json_schema(generator), None)
    }
}

/// A parameters filter as input, which refuses more than [`MAX_FILTER_SETS`] sets
/// and any set past [`MAX_PARAMETER_KEYS`](super::MAX_PARAMETER_KEYS) keys.
#[derive(Debug, Clone, Default)]
pub struct ParameterFilterInput(ParameterFilter);

impl From<ParameterFilterInput> for ParameterFilter {
    fn from(input: ParameterFilterInput) -> Self {
        input.0
    }
}

impl Serialize for ParameterFilterInput {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ParameterFilterInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // The cap bounds what was written, before duplicates collapse, so a filter
        // that spells one set eight times is still eight sets here.
        let sets = Vec::<ParameterSetInput>::deserialize(deserializer)?;
        if sets.len() > MAX_FILTER_SETS {
            return Err(de::Error::custom(format!(
                "A parameters filter may carry at most {MAX_FILTER_SETS} entries, found {}",
                sets.len()
            )));
        }
        Ok(Self(ParameterFilter::new(
            sets.into_iter().map(Into::into).collect(),
        )))
    }
}

#[cfg(feature = "schema")]
impl JsonSchema for ParameterFilterInput {
    fn schema_name() -> String {
        "ParameterFilterInput".to_owned()
    }

    fn json_schema(generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        parameter_filter_schema(
            ParameterSetInput::json_schema(generator),
            u32::try_from(MAX_FILTER_SETS).ok(),
        )
    }
}

#[cfg(feature = "schema")]
fn parameter_filter_schema(
    set: schemars::schema::Schema,
    max_items: Option<u32>,
) -> schemars::schema::Schema {
    use schemars::schema::{ArrayValidation, InstanceType, SchemaObject};

    SchemaObject {
        instance_type: Some(InstanceType::Array.into()),
        array: Some(Box::new(ArrayValidation {
            items: Some(set.into()),
            max_items,
            ..Default::default()
        })),
        ..Default::default()
    }
    .into()
}

/// The JSONB encoding is `SQLite`'s, so these impls are too.
///
/// Every other backend spells `Jsonb` differently, and a generic impl would be
/// claiming an encoding it does not have.
#[cfg(feature = "db")]
mod db {
    use super::{ParameterFilter, jsonb};

    impl diesel::serialize::ToSql<diesel::sql_types::Jsonb, diesel::sqlite::Sqlite>
        for ParameterFilter
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, diesel::sqlite::Sqlite>,
        ) -> diesel::serialize::Result {
            out.set_value(self.to_jsonb()?);
            Ok(diesel::serialize::IsNull::No)
        }
    }

    impl diesel::deserialize::FromSql<diesel::sql_types::Jsonb, diesel::sqlite::Sqlite>
        for ParameterFilter
    {
        fn from_sql(
            mut bytes: diesel::sqlite::SqliteValue<'_, '_, '_>,
        ) -> diesel::deserialize::Result<Self> {
            Ok(jsonb::to_json(bytes.read_blob())?.parse()?)
        }
    }
}

#[cfg(test)]
mod tests {
    use hegel::{Generator as _, TestCase, generators as gs};

    use super::{MAX_FILTER_SETS, ParameterFilter, ParameterFilterInput, ParameterFilters};
    use crate::{
        MAX_PARAMETER_KEYS, ParameterSet,
        project::{
            parameter::tests::{small_set, spell},
            threshold::MAX_ACTIVE_THRESHOLDS,
        },
    };

    fn filter(filter: &str) -> ParameterFilter {
        filter.parse().expect("Invalid parameters filter")
    }

    /// Covering uses the same value equality the subset match does, so a number
    /// spelled two ways is one value here too.
    #[test]
    fn covering_is_number_spelling_blind() {
        let parsed = filter(r#"[{"a": 1}, {"a": 1.0, "b": 2}]"#);
        assert_eq!(parsed.sets().len(), 1);
        assert_eq!(parsed.canonical(), r#"[{"a":1}]"#);
    }

    /// Kills a read that enforces either cap, which breaks every client compiled
    /// with a lower cap the day a server raises it.
    #[test]
    fn reads_past_both_caps() {
        let parsed = filter(&sets(MAX_FILTER_SETS + 1, MAX_PARAMETER_KEYS + 1));
        assert_eq!(parsed.sets().len(), MAX_FILTER_SETS + 1);
    }

    /// Kills an input that drops either cap or is off by one. The set cap bounds what
    /// was written, before duplicates collapse.
    #[test]
    fn input_caps_the_set_count_and_the_key_count() {
        let at_caps = input(&sets(MAX_FILTER_SETS, MAX_PARAMETER_KEYS))
            .expect("Failed to parse a filter at both caps");
        assert_eq!(at_caps.sets().len(), MAX_FILTER_SETS);

        input(&sets(MAX_FILTER_SETS + 1, 1)).expect_err("A filter past the set cap is refused");
        input(&sets(1, MAX_PARAMETER_KEYS + 1))
            .expect_err("A filter with a set past the key cap is refused");

        // Eight spellings of one set are eight sets at the cap and one set after.
        let restated = [r#"{"size":512}"#; MAX_FILTER_SETS].join(",");
        let collapsed = input(&format!("[{restated}]")).expect("Failed to parse restated sets");
        assert_eq!(collapsed.sets().len(), 1);
        assert_eq!(collapsed.canonical(), r#"[{"size":512}]"#);
    }

    /// Sorting, dropping duplicates, and dropping covered sets never change a verdict.
    #[hegel::test]
    fn property_matches_as_the_sets_it_was_given(tc: TestCase) {
        let sets = tc.draw(gs::vecs(small_set()).max_size(MAX_FILTER_SETS));
        let filter = ParameterFilter::new(sets.clone());
        let variant = tc.draw(small_set());
        assert_eq!(
            filter.matches(&variant),
            sets.is_empty() || sets.iter().any(|set| set.is_subset_of(&variant)),
            "{filter} over {variant}"
        );
        assert_eq!(
            filter.is_match_all(),
            sets.is_empty() || sets.iter().any(ParameterSet::is_empty),
            "{filter}"
        );

        // Every set given is covered by a set that is left.
        for set in &sets {
            assert!(
                filter.is_match_all() || filter.sets().iter().any(|kept| kept.is_subset_of(set)),
                "{set} is covered by {filter}"
            );
        }

        // What is left is some of the sets given, in canonical order, none covering another.
        for (index, set) in filter.sets().iter().enumerate() {
            assert!(sets.contains(set), "{set} was given");
            for (other_index, other) in filter.sets().iter().enumerate() {
                assert!(
                    index == other_index || !other.is_subset_of(set),
                    "{other} covers {set}"
                );
            }
        }
        for pair in filter.sets().windows(2) {
            if let [first, second] = pair {
                assert!(first.canonical() < second.canonical(), "{filter}");
            }
        }
    }

    /// Filters matched at once each match what they match alone.
    #[hegel::test]
    fn property_filters_match_at_once_as_each_does_alone(tc: TestCase) {
        let filters = tc.draw(
            gs::vecs(
                gs::vecs(small_set())
                    .max_size(MAX_FILTER_SETS)
                    .map(ParameterFilter::new),
            )
            .max_size(4),
        );
        let variant = tc.draw(small_set());
        let mut at_once = ParameterFilters::default();
        for filter in &filters {
            at_once.push(filter);
        }
        let alone: Vec<_> = filters
            .iter()
            .map(|filter| filter.matches(&variant))
            .collect();
        assert_eq!(at_once.matches(&variant), alone, "{variant}");
    }

    /// So many that a variant compared with every set of the filters takes minutes.
    const VARIANTS: usize = 1 << 15;

    /// Kills a match that compares a variant with every set of every filter, when they share all
    /// of their keys but the last.
    #[test]
    fn filters_look_up_each_key_of_a_variant_once() {
        let keys = (1..MAX_PARAMETER_KEYS)
            .map(|key| format!(r#""a{key}":0"#))
            .collect::<Vec<_>>()
            .join(",");
        let set = |last: usize| format!(r#"{{{keys},"b":{last}}}"#);
        let mut filters = ParameterFilters::default();
        for sets in (1..=MAX_ACTIVE_THRESHOLDS * MAX_FILTER_SETS)
            .map(set)
            .collect::<Vec<_>>()
            .chunks(MAX_FILTER_SETS)
        {
            filters.push(&filter(&format!("[{}]", sets.join(","))));
        }
        let variant: ParameterSet = set(0).parse().expect("Invalid parameter set");
        for _ in 0..VARIANTS {
            assert!(!filters.matches(&variant).contains(&true));
        }
    }

    /// Any order, any repeat, and any spelling of the sets is one filter.
    #[hegel::test]
    fn property_canonical_is_one_spelling_of_many(tc: TestCase) {
        let sets = tc.draw(gs::vecs(small_set()).max_size(MAX_FILTER_SETS));
        let expected = ParameterFilter::new(sets.clone());

        let respelled = tc
            .draw(gs::permutations(sets))
            .into_iter()
            .flat_map(|set| {
                let repeats = tc.draw(gs::integers::<usize>().min_value(1).max_value(2));
                std::iter::repeat_n(set, repeats)
            })
            .map(|set| spell(&tc, &set))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(filter(&format!("[{respelled}]")), expected);

        assert_eq!(expected.to_string(), expected.canonical());
        assert_eq!(filter(&expected.to_string()), expected);
        #[cfg(feature = "db")]
        assert_eq!(
            super::jsonb::to_json(&expected.to_jsonb().unwrap()).unwrap(),
            expected.canonical()
        );
        assert_eq!(
            serde_json::to_value(&expected).unwrap(),
            serde_json::from_str::<serde_json::Value>(&expected.canonical()).unwrap()
        );
    }

    fn input(filter: &str) -> Result<ParameterFilter, serde_json::Error> {
        serde_json::from_str::<ParameterFilterInput>(filter).map(Into::into)
    }

    /// `count` distinct sets of `keys` keys each.
    fn sets(count: usize, keys: usize) -> String {
        let sets = (0..count)
            .map(|set| {
                let keys = (0..keys)
                    .map(|key| format!(r#""k{key}":{set}"#))
                    .collect::<Vec<_>>()
                    .join(",");
                format!("{{{keys}}}")
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("[{sets}]")
    }
}
