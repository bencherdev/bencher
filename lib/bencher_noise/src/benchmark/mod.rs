pub mod cache;
pub mod compute;
pub mod io;

/// Result of running a synthetic benchmark.
#[derive(Debug, Clone)]
pub struct BenchmarkResult {
    pub iterations: u64,
    pub mean_ns: f64,
    pub stddev_ns: f64,
    pub cov_percent: f64,
    pub p99_ns: f64,
}

impl BenchmarkResult {
    /// Construct a `BenchmarkResult` from raw timing samples (in nanoseconds).
    /// The first 10% of samples are discarded as warmup.
    pub fn from_samples(mut samples: Vec<f64>) -> Self {
        // Discard first 10% as warmup
        #[expect(clippy::integer_division, reason = "discarding first 10% as warmup")]
        let warmup_count = samples.len() / 10;
        samples.drain(..warmup_count);

        if samples.is_empty() {
            return Self {
                iterations: 0,
                mean_ns: 0.0,
                stddev_ns: 0.0,
                cov_percent: 0.0,
                p99_ns: 0.0,
            };
        }

        let iterations = u64::try_from(samples.len()).unwrap_or(u64::MAX);
        let mean_ns = mean(&samples);
        let stddev_ns = stddev(&samples, mean_ns);
        let cov_percent = if mean_ns > 0.0 {
            (stddev_ns / mean_ns) * 100.0
        } else {
            0.0
        };
        let p99_ns = percentile(&mut samples, 99.0);

        Self {
            iterations,
            mean_ns,
            stddev_ns,
            cov_percent,
            p99_ns,
        }
    }
}

fn mean(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample count fits within f64 precision"
    )]
    let len = samples.len() as f64;
    samples.iter().sum::<f64>() / len
}

fn stddev(samples: &[f64], mean: f64) -> f64 {
    if samples.len() < 2 {
        return 0.0;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample count fits within f64 precision"
    )]
    let len_minus_one = (samples.len() - 1) as f64;
    let variance = samples.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / len_minus_one;
    variance.sqrt()
}

#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "index arithmetic from sample count and percentage"
)]
fn percentile(samples: &mut [f64], pct: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((pct / 100.0) * (samples.len() - 1) as f64).round() as usize;
    let idx = idx.min(samples.len() - 1);
    #[expect(
        clippy::indexing_slicing,
        reason = "idx is clamped to valid range above"
    )]
    samples[idx]
}

#[cfg(test)]
#[expect(
    clippy::float_cmp,
    reason = "nearest-rank percentiles are samples, and power-of-two scaling is exact"
)]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "the samples are whole numbers well within an i128 and an f64"
)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    #[test]
    fn percentile_calculation() {
        let mut samples: Vec<f64> = (1..=100).map(f64::from).collect();
        // The rank `pct / 100 * (n - 1)` rounds to the nearest sample, and half rounds up.
        assert_eq!(percentile(&mut samples, 99.0), 99.0);
        assert_eq!(percentile(&mut samples, 50.0), 51.0);
    }

    /// Timing samples in nanoseconds: whole numbers, so every statistic below is exact.
    fn samples() -> impl gs::PrintableGenerator<Vec<u32>> {
        gs::vecs(gs::integers::<u32>().max_value(1 << 20)).max_size(200)
    }

    #[hegel::test]
    #[hegel::explicit_test_case(samples = Vec::<u32>::new(), percent = 50u8, warmup = 0u32)]
    #[hegel::explicit_test_case(samples = vec![7u32], percent = 99u8, warmup = 1u32)]
    #[hegel::explicit_test_case(samples = vec![1u32, 3], percent = 50u8, warmup = 0u32)]
    #[hegel::explicit_test_case(samples = vec![0u32; 20], percent = 99u8, warmup = 1u32)]
    #[hegel::explicit_test_case(samples = vec![100u32; 20], percent = 99u8, warmup = 9u32)]
    #[hegel::explicit_test_case(samples = (1..=100).collect::<Vec<u32>>(), percent = 99u8, warmup = 1000u32)]
    fn property_from_samples_describes_the_samples_after_warmup(tc: TestCase) {
        let samples: Vec<u32> = tc.draw(samples());
        let percent = tc.draw(gs::integers::<u8>().max_value(100));
        let warmup = tc.draw(gs::integers::<u32>().max_value(1 << 20));
        let samples = samples.into_iter().map(f64::from).collect::<Vec<_>>();
        // The first tenth of the samples is warmup, so whatever it measured is ignored.
        #[expect(
            clippy::integer_division,
            reason = "the warmup is the first tenth, rounded down"
        )]
        let skipped = samples.len() / 10;
        let mut warmed = samples.clone();
        for sample in warmed.iter_mut().take(skipped) {
            *sample = f64::from(warmup);
        }
        let result = BenchmarkResult::from_samples(samples.clone());
        let other = BenchmarkResult::from_samples(warmed);
        assert_eq!(
            (
                other.iterations,
                other.mean_ns,
                other.stddev_ns,
                other.cov_percent,
                other.p99_ns
            ),
            (
                result.iterations,
                result.mean_ns,
                result.stddev_ns,
                result.cov_percent,
                result.p99_ns
            ),
            "{samples:?}"
        );

        let measured = samples.get(skipped..).unwrap_or_default();
        assert_eq!(result.iterations, u64::try_from(measured.len()).unwrap());
        let Some(&first) = measured.first() else {
            assert_eq!(
                (
                    result.mean_ns,
                    result.stddev_ns,
                    result.cov_percent,
                    result.p99_ns
                ),
                (0.0, 0.0, 0.0, 0.0)
            );
            return;
        };
        let min = measured.iter().copied().fold(f64::INFINITY, f64::min);
        let max = measured.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert!(
            min <= result.mean_ns && result.mean_ns <= max,
            "{measured:?}: {}",
            result.mean_ns
        );
        assert!(
            result.stddev_ns >= 0.0 && result.cov_percent >= 0.0,
            "{measured:?}"
        );
        assert!(result.cov_percent.is_finite(), "{measured:?}");
        let constant = measured.iter().all(|sample| *sample == first);
        assert_eq!(result.stddev_ns == 0.0, constant, "{measured:?}");
        assert_eq!(result.cov_percent > 0.0, !constant, "{measured:?}");
        // The sample variance by the one-pass sums, `(n Σx² - (Σx)²) / (n (n - 1))`, in exact
        // integer arithmetic.
        let whole = measured.iter().map(|sample| *sample as i128);
        let (count, sum, squares) = whole.fold((0i128, 0i128, 0i128), |(n, s, q), x| {
            (n + 1, s + x, q + x * x)
        });
        if count >= 2 {
            let variance = (count * squares - sum.pow(2)) as f64 / (count * (count - 1)) as f64;
            let std_dev = variance.sqrt();
            assert!(
                (result.stddev_ns - std_dev).abs() <= 1e-9 * std_dev,
                "{measured:?}: {} is not {std_dev}",
                result.stddev_ns
            );
        }
        if let [a, b] = *measured {
            // Two samples: the mean is their midpoint, and the sample standard deviation is
            // their distance over the square root of two.
            assert_eq!(result.mean_ns, f64::midpoint(a, b));
            let std_dev = (a - b).abs() / 2f64.sqrt();
            assert!(
                (result.stddev_ns - std_dev).abs() <= 1e-9 * std_dev,
                "{measured:?}"
            );
            if a + b > 0.0 {
                let cov = 100.0 * std_dev / result.mean_ns;
                assert!(
                    (result.cov_percent - cov).abs() <= 1e-9 * cov,
                    "{measured:?}"
                );
            }
        }
        // The rank `pct / 100 * (n - 1)`, rounded to the nearest sample.
        let mut sorted = measured.to_vec();
        let at = percentile(&mut sorted, f64::from(percent));
        let n = f64::from(u32::try_from(measured.len()).unwrap());
        let rank = f64::from(percent) / 100.0 * (n - 1.0);
        let below = measured.iter().filter(|sample| **sample < at).count();
        let through = measured.iter().filter(|sample| **sample <= at).count();
        let (below, through) = (
            f64::from(u32::try_from(below).unwrap()),
            f64::from(u32::try_from(through).unwrap()),
        );
        assert!(
            below <= rank.round() && rank.round() < through,
            "{percent}% of {measured:?} is {at}"
        );
        let mut p99 = measured.to_vec();
        assert_eq!(result.p99_ns, percentile(&mut p99, 99.0), "{measured:?}");
    }

    #[hegel::test]
    fn property_cov_is_the_same_in_any_unit(tc: TestCase) {
        let samples: Vec<u32> = tc.draw(samples());
        let exponent = tc.draw(gs::integers::<i32>().min_value(-30).max_value(30));
        let factor = 2f64.powi(exponent);
        let samples = samples.into_iter().map(f64::from).collect::<Vec<_>>();
        let scaled = samples.iter().map(|sample| sample * factor).collect();
        let (result, scaled) = (
            BenchmarkResult::from_samples(samples),
            BenchmarkResult::from_samples(scaled),
        );
        assert_eq!(scaled.cov_percent, result.cov_percent);
        assert_eq!(scaled.mean_ns, result.mean_ns * factor);
        assert_eq!(scaled.p99_ns, result.p99_ns * factor);
    }
}
