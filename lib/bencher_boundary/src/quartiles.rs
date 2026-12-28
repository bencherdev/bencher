use bencher_json::IqrBoundary;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quartiles {
    pub q1: f64,
    pub q2: f64,
    pub q3: f64,
}

impl Quartiles {
    pub fn new(data: &[f64]) -> Option<Self> {
        if data.is_empty() {
            return None;
        }

        let mut data = data.to_vec();
        data.sort_unstable_by(f64::total_cmp);

        Some(Self {
            q1: Self::q1(&data)?,
            q2: Self::q2(&data)?,
            q3: Self::q3(&data)?,
        })
    }

    pub fn new_delta(data: &[f64]) -> Option<Self> {
        // Do not calculate delta inter-quartile range if there are less than 2 data points
        if data.len() < 2 {
            return None;
        }

        let deltas = Self::percent_changes(data);

        Some(Self {
            q1: Self::q1(&deltas)?,
            q2: Self::q2(&deltas)?,
            q3: Self::q3(&deltas)?,
        })
    }

    pub fn iqr(self, boundary: IqrBoundary) -> f64 {
        (self.q3 - self.q1) * f64::from(boundary)
    }

    fn q1(data: &[f64]) -> Option<f64> {
        Self::percentile_of_sorted(data, 0.25).and_then(|q| q.is_finite().then_some(q))
    }

    fn q2(data: &[f64]) -> Option<f64> {
        Self::percentile_of_sorted(data, 0.50).and_then(|q| q.is_finite().then_some(q))
    }

    fn q3(data: &[f64]) -> Option<f64> {
        Self::percentile_of_sorted(data, 0.75).and_then(|q| q.is_finite().then_some(q))
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        clippy::indexing_slicing,
        reason = "percentile math requires casts; index is bounds-checked by logic"
    )]
    // https://doc.rust-lang.org/1.75.0/src/test/stats.rs.html#260
    fn percentile_of_sorted(sorted_data: &[f64], percentile: f64) -> Option<f64> {
        if sorted_data.is_empty() || !(0.0..=1.0).contains(&percentile) {
            None
        } else if sorted_data.len() == 1 {
            sorted_data.first().copied()
        } else if (percentile - 1.0).abs() < 0.001 {
            sorted_data.last().copied()
        } else {
            let length = (sorted_data.len() - 1) as f64;
            let rank = percentile * length;
            let floor_rank = rank.floor();
            let rank_delta = rank - floor_rank;
            let index = floor_rank as usize;
            let floor = sorted_data[index];
            let ceil = sorted_data[index + 1];
            Some(floor + (ceil - floor) * rank_delta)
        }
    }

    // The percent change of the absolute deltas between adjacent results
    // sorted from smallest delta to largest, and last those from 0 to 0, which are no number
    // https://github.com/aochagavia/rustls-bench-app/blob/c1b31a018d98547e201867b9b71df1c23e55b95c/ci-bench-runner/src/job/bench_pr.rs#L398
    // https://github.com/rust-lang/rustc-perf/blob/4f313add609f43e928e98132358e8426ed3969ae/site/src/comparison.rs#L1219
    fn percent_changes(data: &[f64]) -> Vec<f64> {
        const WINDOW_SIZE: usize = 2;
        #[expect(
            clippy::indexing_slicing,
            clippy::missing_asserts_for_indexing,
            reason = "windows guarantees WINDOW_SIZE elements; assert is inside map"
        )]
        let mut changes = data
            .windows(WINDOW_SIZE)
            .map(|window| {
                assert!(
                    window.len() == WINDOW_SIZE,
                    "window size is not {WINDOW_SIZE}"
                );
                Self::abs_percent_change(window[0], window[1])
            })
            .collect::<Vec<_>>();
        changes.sort_unstable_by(f64::total_cmp);
        changes
    }

    fn abs_percent_change(baseline: f64, next: f64) -> f64 {
        // Always return a positive percentage
        ((next - baseline) / baseline).abs()
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::IqrBoundary;
    use hegel::{Generator as _, TestCase, generators as gs};

    use super::Quartiles;

    /// Whole numbers small enough that a quarter of any difference of two is exact.
    fn whole_numbers() -> impl gs::PrintableGenerator<Vec<i32>> {
        gs::vecs(
            gs::integers::<i32>()
                .min_value(-(1 << 20))
                .max_value(1 << 20),
        )
        .max_size(64)
    }

    fn floats(data: &[i32]) -> Vec<f64> {
        data.iter().copied().map(f64::from).collect()
    }

    /// The `quarter`th quartile of `sorted` by the R type 7 (linear) definition: the
    /// order statistics at `j` and `j + 1` for `(n - 1) * quarter / 4 = j + g`, weighted by `g`.
    fn type_7(sorted: &[f64], quarter: usize) -> f64 {
        let rank = (sorted.len() - 1) * quarter;
        let (j, g) = (rank.div_euclid(4), rank.rem_euclid(4));
        let low = sorted[j];
        if g == 0 {
            return low;
        }
        let high = sorted[j + 1];
        #[expect(clippy::cast_precision_loss, reason = "g is at most 3")]
        let weight = g as f64 / 4.0;
        low + (high - low) * weight
    }

    fn oracle(data: &[f64]) -> Option<Quartiles> {
        if data.is_empty() {
            return None;
        }
        let mut sorted = data.to_vec();
        sorted.sort_by(f64::total_cmp);
        Some(Quartiles {
            q1: type_7(&sorted, 1),
            q2: type_7(&sorted, 2),
            q3: type_7(&sorted, 3),
        })
    }

    #[hegel::test]
    #[hegel::explicit_test_case(data = Vec::<i32>::new(), rotate = 0usize, multiplier = 0u8)]
    #[hegel::explicit_test_case(data = vec![1], rotate = 0usize, multiplier = 4u8)]
    #[hegel::explicit_test_case(data = vec![1, 2], rotate = 1usize, multiplier = 8u8)]
    #[hegel::explicit_test_case(data = vec![1, 2, 3], rotate = 0usize, multiplier = 12u8)]
    #[hegel::explicit_test_case(data = vec![5, 4, 3, 2, 1], rotate = 2usize, multiplier = 20u8)]
    #[hegel::explicit_test_case(data = vec![-6, -6, 1, 1, 9, 9], rotate = 3usize, multiplier = 6u8)]
    fn property_quartiles_interpolate_between_order_statistics(tc: TestCase) {
        let data: Vec<i32> = tc.draw(whole_numbers());
        let rotate = tc.draw(gs::integers::<usize>().max_value(64));
        let multiplier = tc.draw(gs::integers::<u8>().max_value(40));
        let multiplier = f64::from(multiplier) / 4.0;
        let data = floats(&data);
        let quartiles = Quartiles::new(&data);
        assert_eq!(quartiles, oracle(&data), "{data:?}");
        let Some(Quartiles { q1, q2, q3 }) = quartiles else {
            return;
        };
        let min = data.iter().copied().fold(f64::INFINITY, f64::min);
        let max = data.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert!(min <= q1 && q1 <= q2 && q2 <= q3 && q3 <= max, "{data:?}");

        // The order the data arrive in does not matter.
        let mut reordered = data.clone();
        reordered.rotate_left(rotate % data.len());
        assert_eq!(Quartiles::new(&reordered), quartiles, "{reordered:?}");
        reordered.reverse();
        assert_eq!(Quartiles::new(&reordered), quartiles, "{reordered:?}");

        assert_eq!(
            quartiles
                .unwrap()
                .iqr(IqrBoundary::try_from(multiplier).unwrap()),
            (q3 - q1) * multiplier,
            "{data:?} at {multiplier}"
        );
    }

    #[hegel::test]
    #[hegel::explicit_test_case(data = vec![1, 2, 3, 4, 5], exponent = 0, negative = true, shift = 0)]
    #[hegel::explicit_test_case(data = vec![1, 2, 3, 4, 5], exponent = 1, negative = false, shift = 100)]
    fn property_quartiles_follow_a_linear_map_of_the_data(tc: TestCase) {
        let data: Vec<i32> = tc.draw(whole_numbers());
        let exponent = tc.draw(gs::integers::<i32>().min_value(-8).max_value(8));
        let negative = tc.draw(gs::booleans());
        let shift = tc.draw(
            gs::integers::<i32>()
                .min_value(-(1 << 20))
                .max_value(1 << 20),
        );
        let factor = if negative { -1.0 } else { 1.0 } * 2f64.powi(exponent);
        let map = |x: f64| x * factor + f64::from(shift);
        let data = floats(&data);
        let mapped = data.iter().copied().map(map).collect::<Vec<_>>();
        // A negative factor reverses the order, so the first and third quartiles trade places.
        let expected = Quartiles::new(&data).map(|Quartiles { q1, q2, q3 }| {
            let (q1, q3) = if negative { (q3, q1) } else { (q1, q3) };
            Quartiles {
                q1: map(q1),
                q2: map(q2),
                q3: map(q3),
            }
        });
        assert_eq!(Quartiles::new(&mapped), expected, "{data:?} as {mapped:?}");
    }

    /// Results of a line with zeros among them, some next to each other, and with values that are no
    /// number when `nan` is set.
    fn with_zeros(nan: bool) -> impl gs::PrintableGenerator<Vec<f64>> {
        let mut values = vec![0.0, 0.0, 0.0, -0.0, 1.0, 2.0, -3.0];
        if nan {
            values.extend([f64::NAN, -f64::NAN, f64::INFINITY]);
        }
        gs::vecs(gs::sampled_from(values)).max_size(64)
    }

    /// Kills a sort by an order in which a value that is no number equals every other, which can
    /// panic.
    #[hegel::test]
    fn property_quartiles_do_not_follow_the_order_of_values_that_are_no_number(tc: TestCase) {
        let data: Vec<f64> = tc.draw(with_zeros(true));
        let mut sorted = data.clone();
        sorted.sort_by(f64::total_cmp);
        assert_eq!(Quartiles::new(&data), Quartiles::new(&sorted), "{data:?}");
        sorted.reverse();
        assert_eq!(Quartiles::new(&data), Quartiles::new(&sorted), "{data:?}");
    }

    /// The step from one zero to the next is no number, and the step from a zero to anything else
    /// has no end.
    ///
    /// Kills a sort by an order in which a step that is no number equals every other, which can
    /// panic.
    #[hegel::test]
    fn property_the_steps_of_a_line_with_zeros_are_in_order(tc: TestCase) {
        let data: Vec<f64> = tc.draw(with_zeros(false));
        let mut steps = data
            .windows(2)
            .map(|pair| ((pair[1] - pair[0]) / pair[0]).abs())
            .collect::<Vec<_>>();
        let numbers = steps.iter().filter(|step| !step.is_nan()).count();
        let changes = Quartiles::percent_changes(&data);
        assert!(changes[..numbers].is_sorted(), "{data:?}: {changes:?}");
        assert!(
            changes[numbers..].iter().all(|change| change.is_nan()),
            "{data:?}: {changes:?}"
        );
        steps.sort_by(f64::total_cmp);
        assert_eq!(
            changes[..numbers],
            steps[..numbers],
            "{data:?}: every step is among them"
        );
    }

    /// Whole numbers that are never zero, so every percent change between neighbors is finite.
    fn nonzero_whole_numbers() -> impl gs::PrintableGenerator<Vec<i32>> {
        gs::vecs(
            gs::integers::<i32>()
                .min_value(-(1 << 20))
                .max_value(1 << 20)
                .filter(|x| *x != 0),
        )
        .max_size(64)
    }

    #[hegel::test]
    #[hegel::explicit_test_case(data = Vec::<i32>::new(), exponent = 0, negative = false)]
    #[hegel::explicit_test_case(data = vec![1], exponent = 0, negative = false)]
    #[hegel::explicit_test_case(data = vec![1, 2], exponent = 0, negative = false)]
    #[hegel::explicit_test_case(data = vec![1, 2, 3], exponent = 0, negative = true)]
    #[hegel::explicit_test_case(data = vec![5, 4, 3, 2, 1], exponent = 3, negative = false)]
    #[hegel::explicit_test_case(data = vec![1, 1, 1, 1, 1], exponent = 0, negative = false)]
    #[hegel::explicit_test_case(data = vec![-6, -6, 1, 1, 9, 9], exponent = -2, negative = true)]
    fn property_delta_quartiles_are_quartiles_of_each_step(tc: TestCase) {
        let data: Vec<i32> = tc.draw(nonzero_whole_numbers());
        let exponent = tc.draw(gs::integers::<i32>().min_value(-8).max_value(8));
        let negative = tc.draw(gs::booleans());
        let data = floats(&data);
        // The size of each step from one result to the next, in the order they arrived,
        // as a fraction of the result it stepped from.
        let steps = data
            .windows(2)
            .map(|pair| ((pair[1] - pair[0]) / pair[0]).abs())
            .collect::<Vec<_>>();
        let delta = Quartiles::new_delta(&data);
        assert_eq!(delta, oracle(&steps), "{data:?}");
        if let Some(Quartiles { q1, .. }) = delta {
            assert!(q1 >= 0.0, "{data:?}");
        }
        // Percent changes have no units, so scaling the data changes none of them.
        let factor = if negative { -1.0 } else { 1.0 } * 2f64.powi(exponent);
        let scaled = data.iter().map(|x| x * factor).collect::<Vec<_>>();
        assert_eq!(
            Quartiles::new_delta(&scaled),
            delta,
            "{data:?} times {factor}"
        );
    }
}
