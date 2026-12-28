//! What a report holds of its results until the last of them is read.

use std::collections::HashSet;

use bencher_adapter::{
    AdapterResults, Folding,
    results::{
        adapter_metrics::{AdapterMetric, MAX_METRIC_NAMES},
        adapter_results::Skipped,
    },
};
use bencher_json::{
    BmfVersion, MeasureNameId, ParameterSet,
    project::report::{Iteration, JsonFold, MAX_REPORT_ITERATIONS, MAX_REPORT_ROWS},
};

/// What a report stores at most.
#[derive(Debug, Clone, Copy)]
pub struct ReportLimits {
    pub iterations: usize,
    pub rows: usize,
}

impl ReportLimits {
    pub const MAX: Self = Self {
        iterations: MAX_REPORT_ITERATIONS,
        rows: MAX_REPORT_ROWS,
    };

    /// Cut the results to the first ones that a report stores, where `rows` is how many rows a
    /// measure takes, and return what is cut, counted as skipped.
    pub fn cut<F>(self, results_array: &mut Vec<(Iteration, AdapterResults)>, rows: F) -> Skipped
    where
        F: Fn(&ParameterSet, &MeasureNameId, &AdapterMetric) -> usize,
    {
        let mut kept = NumberedResults::new(self);
        let mut cut = Skipped::default();
        for (number, results) in std::mem::take(results_array) {
            cut = cut + kept.push(number, results, &rows);
        }
        *results_array = kept.iterations;
        cut
    }
}

/// The results of a report's iterations as they are read, 1 after another, of which it holds no
/// more than it takes to know what the report stores.
///
/// They are held as they came until they pass the report's limits, which an ordinary report never
/// does. From then on each iteration is cut, or folded, as soon as it is read.
#[derive(Debug)]
pub struct HeldResults {
    limits: ReportLimits,
    /// Every name of the measures that the report keeps, or `None` when it keeps all of them.
    names: Option<HashSet<MeasureNameId>>,
    /// The results that are not cut or folded yet.
    whole: Vec<(Iteration, AdapterResults)>,
    /// At least how many rows `whole` takes.
    rows: usize,
    past_limits: bool,
    kept: Kept,
    skipped: Skipped,
}

#[derive(Debug)]
enum Kept {
    Numbered(NumberedResults),
    Folding(Box<Folding>),
}

impl HeldResults {
    /// No results yet, of a report that folds with `fold`, which it does at BMF v0 only.
    pub fn new(limits: ReportLimits, fold: Option<JsonFold>, bmf_version: BmfVersion) -> Self {
        let ReportLimits { iterations, rows } = limits;
        let kept = fold
            .and_then(|fold| Folding::new(fold, bmf_version, rows))
            .map_or_else(
                || {
                    // Room for 1 measure more than the report stores, so that the first one that
                    // does not fit is held too, and ends the report where it would with them all.
                    let rows = rows + MAX_METRIC_NAMES;
                    Kept::Numbered(NumberedResults::new(ReportLimits { iterations, rows }))
                },
                |folding| Kept::Folding(Box::new(folding)),
            );
        Self {
            limits,
            names: None,
            whole: Vec::new(),
            rows: 0,
            past_limits: false,
            kept,
            skipped: Skipped::default(),
        }
    }

    /// The same results of only the measures with one of these `names`, which are the only ones
    /// that it holds from now on. It must not have let go of any results yet.
    #[must_use]
    pub fn of_measures(mut self, names: HashSet<MeasureNameId>) -> Self {
        debug_assert!(
            !self.past_limits,
            "results that are let go of are not found"
        );
        for (_, results) in &mut self.whole {
            results.retain_measures(&|measure| names.contains(measure));
        }
        self.names = Some(names);
        self
    }

    pub fn push(&mut self, number: Iteration, mut results: AdapterResults) {
        if let Some(names) = &self.names {
            results.retain_measures(&|measure| names.contains(measure));
        }
        self.skipped = self.skipped + std::mem::take(&mut results.skipped);
        self.rows += least_rows(&results);
        self.whole.push((number, results));
        let ReportLimits { iterations, rows } = self.limits;
        self.past_limits |= self.rows > rows
            || (matches!(self.kept, Kept::Numbered(_)) && self.whole.len() > iterations);
    }

    /// Whether the results have passed the limits of the report, so that some are let go of.
    pub fn is_past_limits(&self) -> bool {
        self.past_limits
    }

    /// Let go of what the report does not store, once the results have passed its limits.
    pub fn limit(&mut self) {
        if self.past_limits {
            self.cut_or_fold();
        }
    }

    fn cut_or_fold(&mut self) {
        self.rows = 0;
        for (number, results) in std::mem::take(&mut self.whole) {
            match &mut self.kept {
                Kept::Numbered(kept) => {
                    let cut = kept.push(number, results, |_, _, metric| metric.inner.len());
                    self.skipped = self.skipped + cut;
                },
                Kept::Folding(folding) => folding.add(results),
            }
        }
    }

    /// Each iteration's results under its number, or 1 iteration that folds them all, and what the
    /// report skips of them so far. No results fold into no iteration.
    pub fn finish(mut self) -> (Vec<(Iteration, AdapterResults)>, Skipped) {
        self.cut_or_fold();
        match self.kept {
            Kept::Numbered(kept) => (kept.iterations, self.skipped),
            Kept::Folding(folding) => {
                let (folded, skipped) = folding.finish();
                let folded = folded.map(|folded| (Iteration::default(), folded));
                (folded.into_iter().collect(), self.skipped + skipped)
            },
        }
    }
}

/// The first iterations that fit in what is left of a report's limits.
#[derive(Debug)]
struct NumberedResults {
    left: ReportLimits,
    iterations: Vec<(Iteration, AdapterResults)>,
}

impl NumberedResults {
    fn new(limits: ReportLimits) -> Self {
        Self {
            left: limits,
            iterations: Vec::new(),
        }
    }

    /// Keep the first results of 1 more iteration that fit, and return what is cut.
    fn push<F>(&mut self, number: Iteration, mut results: AdapterResults, rows: F) -> Skipped
    where
        F: Fn(&ParameterSet, &MeasureNameId, &AdapterMetric) -> usize,
    {
        let ReportLimits {
            iterations,
            rows: left,
        } = &mut self.left;
        if *iterations == 0 {
            *left = 0;
        }
        let cut = results.cut(left, rows);
        if *left > 0 || !results.is_empty() {
            *iterations -= 1;
            self.iterations.push((number, results));
        }
        cut
    }
}

/// How many rows the results take with no boundaries, as [`AdapterResults::cut`] counts them, and
/// at least 1 for each iteration.
fn least_rows(results: &AdapterResults) -> usize {
    let benchmarks = results.inner.values().map(|entries| {
        let variants = entries.values().map(|metrics| {
            let measures = metrics.inner.values();
            let rows: usize = measures.map(|metric| metric.inner.len().max(1)).sum();
            rows.max(1)
        });
        variants.sum::<usize>().max(1)
    });
    benchmarks.sum::<usize>().max(1)
}

#[cfg(test)]
mod tests {
    use bencher_adapter::{
        AdapterResults, Folding,
        results::{
            adapter_metrics::{AdapterMetric, MAX_METRIC_NAMES},
            adapter_results::Skipped,
        },
    };
    use bencher_json::{
        BmfVersion, MeasureNameId, ParameterSet,
        project::report::{Iteration, JsonFold},
    };
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{HeldResults, Kept, ReportLimits, least_rows};

    /// What a report stores is the same as if it held all of its results until the last of them is
    /// read, folded them, and then cut them, and so is the count of what it skips. Once it is past
    /// its limits, it holds little more than it stores.
    ///
    /// Kills: a fold of only the iterations that a report stores, a cut that a threshold or the
    /// filter would have made elsewhere, a metric that is counted twice or in silence let go, an
    /// iteration under another number, and results that are held whole to the end.
    #[hegel::test]
    fn property_held_results_are_what_all_results_would_be(tc: TestCase) {
        let limits = ReportLimits {
            iterations: tc.draw_named("most_iterations", gs::integers().min_value(1).max_value(4)),
            rows: tc.draw_named("most_rows", gs::integers().min_value(1).max_value(80)),
        };
        let bmf_version = tc.draw(gs::sampled_from(vec![BmfVersion::V0, BmfVersion::V1]));
        let fold = tc.draw(gs::sampled_from(vec![
            None,
            Some(JsonFold::Max),
            Some(JsonFold::Mean),
        ]));
        let iterations = tc.draw(gs::vecs(iteration(bmf_version)).max_size(8));
        let numbered: Vec<_> = (0..).map(Iteration).zip(iterations).collect();
        let checks = tc.draw_named("checks", gs::integers::<usize>().max_value(3));
        let checked: MeasureNameId = "a".parse().unwrap();
        let rows = |_: &ParameterSet, measure: &MeasureNameId, metric: &AdapterMetric| {
            metric.inner.len() + if *measure == checked { checks } else { 0 }
        };

        let folding = fold.and_then(|fold| Folding::new(fold, bmf_version, usize::MAX >> 1));
        let mut expected = if let Some(mut folding) = folding {
            for (_, results) in numbered.clone() {
                folding.add(results);
            }
            let folded = folding.finish().0;
            folded
                .map(|folded| (Iteration::default(), folded))
                .into_iter()
                .collect()
        } else {
            numbered.clone()
        };
        let expected_cut = limits.cut(&mut expected, rows);

        let mut held = HeldResults::new(limits, fold, bmf_version);
        let mut remaining = numbered.into_iter().peekable();
        while remaining.peek().is_some() {
            let batch = tc.draw_named("batch", gs::integers::<usize>().min_value(1).max_value(3));
            for (number, results) in remaining.by_ref().take(batch) {
                held.push(number, results);
            }
            held.limit();
            assert_holds_little(&held);
        }
        let (mut actual, mut cut) = held.finish();
        cut = cut + limits.cut(&mut actual, rows);

        assert_eq!(actual, expected);
        assert_eq!(cut, expected_cut);
    }

    /// Assert that the results hold no more rows and iterations than it takes to know what the
    /// report stores.
    fn assert_holds_little(held: &HeldResults) {
        let ReportLimits { iterations, rows } = held.limits;
        let count = |results: &[(Iteration, AdapterResults)]| {
            results
                .iter()
                .map(|(_, results)| least_rows(results))
                .sum::<usize>()
        };
        let whole = count(&held.whole);
        assert!(whole <= rows, "{whole} rows are held whole");
        assert!(
            held.whole.len() <= rows,
            "{} iterations are held whole",
            held.whole.len()
        );
        if let Kept::Numbered(kept) = &held.kept {
            assert!(held.whole.len() <= iterations);
            assert!(kept.iterations.len() <= iterations);
            // An iteration with no results takes no row, and counts as 1 here.
            let most = rows + MAX_METRIC_NAMES + iterations;
            let kept = count(&kept.iterations);
            assert!(kept <= most, "{kept} rows are kept");
        }
    }

    /// An iteration of some benchmarks, each with measures of up to a full set of metrics. The last
    /// benchmark is the only one with no measures at BMF v0, and has none in any iteration.
    #[hegel::composite]
    fn iteration(tc: &TestCase, version: BmfVersion) -> AdapterResults {
        let mut results = AdapterResults {
            version,
            ..AdapterResults::default()
        };
        for benchmark in tc.draw_named(
            "benchmarks",
            gs::subsequences(vec!["bench-1", "bench-2", "bench-3"]),
        ) {
            let entries = results.inner.entry(benchmark.parse().unwrap()).or_default();
            let metrics = entries.or_default(ParameterSet::default());
            let mut measures = tc.draw_named("measures", gs::subsequences(vec!["a", "b", "c"]));
            if version == BmfVersion::V0 && benchmark == "bench-3" {
                measures.clear();
            } else if version == BmfVersion::V0 && measures.is_empty() {
                measures.push("a");
            }
            for measure in measures {
                let metric = metrics.inner.or_default(measure.parse().unwrap());
                let value = tc.draw_named("value", gs::integers::<i8>());
                let names = if version == BmfVersion::V0 {
                    1
                } else {
                    tc.draw_named("names", gs::integers::<usize>().max_value(MAX_METRIC_NAMES))
                };
                for name in 0..names {
                    let name = if name == 0 {
                        "value".to_owned()
                    } else {
                        format!("m{name}")
                    };
                    metric
                        .inner
                        .insert(name.parse().unwrap(), f64::from(value).into());
                }
            }
        }
        results
    }

    /// What was skipped as an iteration was read counts, whatever becomes of the iteration.
    ///
    /// Kills: a count that is lost with an iteration that is cut or folded, and iterations with no
    /// results that are held without end.
    #[test]
    fn held_results_count_what_each_iteration_skipped() {
        let limits = ReportLimits {
            iterations: 1,
            rows: 1,
        };
        for fold in [None, Some(JsonFold::Min)] {
            let mut held = HeldResults::new(limits, fold, BmfVersion::V0);
            for number in 0..3 {
                let skipped = Skipped {
                    metrics: 1,
                    ..Skipped::default()
                };
                let results = AdapterResults {
                    skipped,
                    ..AdapterResults::default()
                };
                held.push(Iteration(number), results);
                held.limit();
                assert_holds_little(&held);
            }
            assert_eq!(held.finish().1.metrics, 3, "{fold:?}");
        }
    }
}
