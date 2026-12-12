#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mean {
    pub mean: f64,
}

impl Mean {
    pub fn new(data: &[f64]) -> Option<Self> {
        mean(data).map(|mean| Self { mean })
    }

    pub fn std_deviation(self, data: &[f64]) -> Option<f64> {
        std_deviation(self.mean, data)
    }
}

pub fn mean(data: &[f64]) -> Option<f64> {
    if data.is_empty() {
        None
    } else {
        #[expect(
            clippy::cast_precision_loss,
            reason = "data length as f64 is fine for mean"
        )]
        let mean = data.iter().sum::<f64>() / data.len() as f64;
        mean.is_finite().then_some(mean)
    }
}

pub fn std_deviation(location: f64, data: &[f64]) -> Option<f64> {
    variance(location, data)
        // If the variance is zero then the standard deviation is not going to work with `statrs`
        .filter(|&variance| variance != 0.0)
        .map(f64::sqrt)
        .and_then(|std_dev| std_dev.is_finite().then_some(std_dev))
}

fn variance(location: f64, data: &[f64]) -> Option<f64> {
    // Do not calculate variance if there are less than 2 data points
    if data.len() < 2 {
        None
    } else {
        #[expect(
            clippy::cast_precision_loss,
            reason = "data length as f64 is fine for variance"
        )]
        Some(
            data.iter()
                .map(|&value| (value - location).powi(2))
                .sum::<f64>()
                / (data.len() - 1) as f64,
        )
        .and_then(|v| v.is_finite().then_some(v))
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::{Mean, mean, std_deviation, variance};

    /// Whole numbers small enough that every sum, every difference from a whole location,
    /// and every square of one is exact in an `f64`.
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

    fn len(data: &[i32]) -> i128 {
        i128::try_from(data.len()).unwrap()
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "the sums of whole numbers here fit"
    )]
    fn float(value: i128) -> f64 {
        value as f64
    }

    /// The sum of the squared differences from `location`, in exact integer arithmetic.
    fn squares_about(location: i32, data: &[i32]) -> i128 {
        data.iter()
            .map(|&x| (i128::from(x) - i128::from(location)).pow(2))
            .sum()
    }

    #[hegel::test]
    #[hegel::explicit_test_case(data = Vec::<i32>::new())]
    #[hegel::explicit_test_case(data = vec![1])]
    #[hegel::explicit_test_case(data = vec![1, 2])]
    #[hegel::explicit_test_case(data = vec![-1, -2, -3, -4, -5])]
    fn property_mean_is_the_average(tc: TestCase) {
        let data: Vec<i32> = tc.draw(whole_numbers());
        let mean = Mean::new(&floats(&data));
        if data.is_empty() {
            assert_eq!(mean, None);
            return;
        }
        let sum = data.iter().copied().map(i128::from).sum::<i128>();
        let mean = mean.unwrap().mean;
        // The mean is the sum over the count, rounded once.
        let error = (mean * float(len(&data)) - float(sum)).abs();
        assert!(
            error <= mean.abs() * f64::EPSILON * float(len(&data)),
            "{data:?}: {mean}"
        );
    }

    #[hegel::test]
    #[hegel::explicit_test_case(data = Vec::<i32>::new(), location = 0)]
    #[hegel::explicit_test_case(data = vec![1], location = 1)]
    #[hegel::explicit_test_case(data = vec![1, 2], location = 0)]
    #[hegel::explicit_test_case(data = vec![1, 1, 1, 1, 1], location = 1)]
    #[hegel::explicit_test_case(data = vec![1, 1, 1, 1, 1], location = 0)]
    #[hegel::explicit_test_case(data = vec![-1, -2, -3, -4, -5], location = -3)]
    fn property_spread_about_a_location_is_the_sample_variance(tc: TestCase) {
        let data: Vec<i32> = tc.draw(whole_numbers());
        let location = tc.draw(
            gs::integers::<i32>()
                .min_value(-(1 << 20))
                .max_value(1 << 20),
        );
        let squares = squares_about(location, &data);
        let variance = variance(f64::from(location), &floats(&data));
        let std_dev = std_deviation(f64::from(location), &floats(&data));
        if data.len() < 2 {
            assert_eq!(variance, None, "{data:?}");
            assert_eq!(std_dev, None, "{data:?}");
            return;
        }
        // Bessel's correction: divide by one less than the count.
        let expected = float(squares) / float(len(&data) - 1);
        assert_eq!(variance, Some(expected), "{data:?} about {location}");
        if squares == 0 {
            assert_eq!(std_dev, None, "{data:?} about {location}");
        } else {
            assert_eq!(std_dev, Some(expected.sqrt()), "{data:?} about {location}");
        }
    }

    #[hegel::test]
    #[hegel::explicit_test_case(data = vec![1, 2, 3, 4, 5], shift = 1_000_000)]
    fn property_std_deviation_about_the_mean_ignores_a_shift(tc: TestCase) {
        let data: Vec<i32> = tc.draw(whole_numbers());
        let shift = tc.draw(
            gs::integers::<i32>()
                .min_value(-(1 << 20))
                .max_value(1 << 20),
        );
        let std_dev = |data: &[f64]| Mean::new(data).and_then(|mean| mean.std_deviation(data));
        let shifted = data
            .iter()
            .map(|&x| f64::from(x) + f64::from(shift))
            .collect::<Vec<_>>();
        let (std_dev, shifted) = (std_dev(&floats(&data)), std_dev(&shifted));
        // The textbook one-pass form, in exact integer arithmetic.
        let sum = data.iter().copied().map(i128::from).sum::<i128>();
        let n = len(&data);
        let spread = n * squares_about(0, &data) - sum * sum;
        if n < 2 || spread == 0 {
            assert_eq!(std_dev, None, "{data:?}");
            assert_eq!(shifted, None, "{data:?}");
            return;
        }
        let expected = (float(spread) / float(n * (n - 1))).sqrt();
        for actual in [std_dev.unwrap(), shifted.unwrap()] {
            assert!(
                (actual - expected).abs() <= 1e-9 * expected,
                "{data:?} shifted {shift}: {actual} is not {expected}"
            );
        }
    }

    /// A finite `f64` far from overflow and underflow: a whole mantissa times a power of two.
    fn dyadic() -> impl gs::PrintableGenerator<(i64, i32)> {
        gs::tuples!(
            gs::integers::<i64>()
                .min_value(-(1 << 40))
                .max_value(1 << 40),
            gs::integers::<i32>().min_value(-40).max_value(40),
        )
    }

    #[hegel::test]
    fn property_mean_and_std_deviation_scale_with_the_data(tc: TestCase) {
        let parts: Vec<(i64, i32)> = tc.draw(gs::vecs(dyadic()).max_size(64));
        let exponent = tc.draw(gs::integers::<i32>().min_value(-64).max_value(64));
        let negative = tc.draw(gs::booleans());
        #[expect(
            clippy::cast_precision_loss,
            reason = "a mantissa of at most 2^40 is exact"
        )]
        let data = parts
            .iter()
            .map(|&(mantissa, power)| mantissa as f64 * 2f64.powi(power))
            .collect::<Vec<_>>();
        let factor = if negative { -1.0 } else { 1.0 } * 2f64.powi(exponent);
        let scaled = data.iter().map(|x| x * factor).collect::<Vec<_>>();
        let mean = Mean::new(&data);
        let scaled_mean = Mean::new(&scaled);
        assert_eq!(
            scaled_mean,
            mean.map(|Mean { mean }| Mean {
                mean: mean * factor
            })
        );
        assert_eq!(
            scaled_mean.and_then(|mean| mean.std_deviation(&scaled)),
            mean.and_then(|mean| mean.std_deviation(&data))
                .map(|std_dev| std_dev * factor.abs()),
            "{data:?} times {factor}"
        );
    }

    #[hegel::test]
    #[hegel::explicit_test_case(halves = vec![1.0f64, 1.0])]
    fn property_statistics_that_overflow_are_none(tc: TestCase) {
        let halves: Vec<f64> = tc.draw(
            gs::vecs(gs::floats::<f64>().min_value(0.75).max_value(1.0))
                .min_size(2)
                .max_size(8),
        );
        let data = halves
            .iter()
            .map(|half| half * f64::MAX)
            .collect::<Vec<_>>();
        assert_eq!(mean(&data), None, "{data:?}");
        assert_eq!(std_deviation(0.0, &data), None, "{data:?}");
    }
}
