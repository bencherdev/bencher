use bencher_json::{
    Boundary, CdfBoundary, IqrBoundary, PercentageBoundary, project::boundary::BoundaryLimit,
};
use slog::{Logger, debug};
use statrs::distribution::{ContinuousCDF as _, LogNormal, Normal, StudentsT};

use crate::{BoundaryError, ln::Ln, quartiles::Quartiles};

mod limit;

use limit::MetricsLimit;

#[derive(Debug, Default)]
pub struct MetricsLimits {
    pub baseline: Option<f64>,
    pub lower: Option<MetricsLimit>,
    pub upper: Option<MetricsLimit>,
}

#[derive(Clone, Copy)]
pub enum NormalTestKind {
    Z,
    T { sample_size: f64 },
}

impl MetricsLimits {
    pub fn new_static(lower_boundary: Option<Boundary>, upper_boundary: Option<Boundary>) -> Self {
        Self {
            baseline: None,
            lower: lower_boundary.map(Into::into),
            upper: upper_boundary.map(Into::into),
        }
    }

    /// Limits at the least and the greatest of `data`, on the sides that are set.
    pub fn new_zero_spread(
        log: &Logger,
        baseline: f64,
        data: &[f64],
        lower: bool,
        upper: bool,
    ) -> Self {
        if !lower && !upper {
            return Self::default();
        }

        let min = data.iter().copied().fold(f64::INFINITY, f64::min);
        let max = data.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        // The mean can round past every value, so hold the baseline within them.
        let baseline = baseline.clamp(min, max);
        debug!(
            log,
            "Zero spread: baseline={baseline}, min={min}, max={max}"
        );
        Self {
            baseline: Some(baseline),
            lower: lower.then_some(MetricsLimit { value: min }),
            upper: upper.then_some(MetricsLimit { value: max }),
        }
    }

    pub fn new_percentage(
        log: &Logger,
        mean: f64,
        lower_boundary: Option<PercentageBoundary>,
        upper_boundary: Option<PercentageBoundary>,
    ) -> Self {
        if lower_boundary.is_none() && upper_boundary.is_none() {
            return Self::default();
        }

        debug!(log, "Percentage: mean={mean}");
        let lower = lower_boundary.map(|boundary| MetricsLimit::percentage_lower(mean, boundary));
        let upper = upper_boundary.map(|boundary| MetricsLimit::percentage_upper(mean, boundary));

        Self {
            baseline: Some(mean),
            lower,
            upper,
        }
    }

    pub fn new_normal(
        log: &Logger,
        mean: f64,
        std_dev: f64,
        test_kind: NormalTestKind,
        lower_boundary: Option<CdfBoundary>,
        upper_boundary: Option<CdfBoundary>,
    ) -> Result<Self, BoundaryError> {
        if lower_boundary.is_none() && upper_boundary.is_none() {
            return Ok(Self::default());
        }

        Ok(match test_kind {
            // Create a normal distribution and calculate the boundary limits for the threshold based on the boundary percentiles.
            NormalTestKind::Z => {
                debug!(log, "Normal distribution: mean={mean}, std_dev={std_dev}");
                let normal = Normal::new(mean, std_dev).map_err(|error| BoundaryError::Normal {
                    mean,
                    std_dev,
                    error,
                })?;
                let lower = lower_boundary.map(|limit| {
                    let abs_limit = normal.inverse_cdf(limit.into());
                    MetricsLimit::inverse_cdf_lower(mean, abs_limit)
                });
                let upper = upper_boundary.map(|limit| {
                    let abs_limit = normal.inverse_cdf(limit.into());
                    MetricsLimit::inverse_cdf_upper(abs_limit)
                });
                Self {
                    baseline: Some(mean),
                    lower,
                    upper,
                }
            },
            // Create a Student's t distribution and calculate the boundary limits for the threshold based on the boundary percentiles.
            // The scale factor `sqrt(1 + 1/n)` turns the confidence interval for the
            // mean into a prediction interval for a new observation under unknown
            // mean and unknown variance (see https://en.wikipedia.org/wiki/Prediction_interval).
            NormalTestKind::T { sample_size } => {
                let freedom = sample_size - 1.0;
                let scale = std_dev * (1.0 + 1.0 / sample_size).sqrt();
                debug!(
                    log,
                    "Students T distribution: mean={mean}, scale={scale}, freedom={freedom}, sample_size={sample_size}"
                );
                let students_t = StudentsT::new(mean, scale, freedom).map_err(|error| {
                    BoundaryError::StudentsT {
                        mean,
                        scale,
                        freedom,
                        error,
                    }
                })?;
                let lower = lower_boundary.map(|limit| {
                    let abs_limit = students_t.inverse_cdf(limit.into());
                    MetricsLimit::inverse_cdf_lower(mean, abs_limit)
                });
                let upper = upper_boundary.map(|limit| {
                    let abs_limit = students_t.inverse_cdf(limit.into());
                    MetricsLimit::inverse_cdf_upper(abs_limit)
                });
                Self {
                    baseline: Some(mean),
                    lower,
                    upper,
                }
            },
        })
    }

    pub fn new_log_normal(
        log: &Logger,
        ln: Ln,
        lower_boundary: Option<CdfBoundary>,
        upper_boundary: Option<CdfBoundary>,
    ) -> Result<Self, BoundaryError> {
        if lower_boundary.is_none() && upper_boundary.is_none() {
            return Ok(Self::default());
        }

        let Ln { location, scale } = ln;
        debug!(
            log,
            "Log Normal distribution: location={location}, scale={scale}"
        );
        let normal = LogNormal::new(location, scale).map_err(|error| BoundaryError::LogNormal {
            location,
            scale,
            error,
        })?;
        let baseline = location.exp();
        let lower = lower_boundary.map(|limit| {
            let abs_limit = normal.inverse_cdf(limit.into());
            MetricsLimit::inverse_cdf_lower(baseline, abs_limit)
        });
        let upper = upper_boundary.map(|limit| {
            let abs_limit = normal.inverse_cdf(limit.into());
            MetricsLimit::inverse_cdf_upper(abs_limit)
        });

        Ok(Self {
            baseline: Some(baseline),
            lower,
            upper,
        })
    }

    pub fn new_iqr(
        log: &Logger,
        quartiles: Quartiles,
        delta_quartiles: Option<Quartiles>,
        lower_boundary: Option<IqrBoundary>,
        upper_boundary: Option<IqrBoundary>,
    ) -> Self {
        if lower_boundary.is_none() && upper_boundary.is_none() {
            return Self::default();
        }

        if let Some(delta_quartiles) = delta_quartiles {
            debug!(
                log,
                "Delta IQR: quartiles={quartiles:?}, delta_quartiles={delta_quartiles:?}"
            );
            let lower = lower_boundary.map(|boundary| {
                MetricsLimit::delta_iqr_lower(quartiles, delta_quartiles, boundary)
            });
            let upper = upper_boundary.map(|boundary| {
                MetricsLimit::delta_iqr_upper(quartiles, delta_quartiles, boundary)
            });

            Self {
                baseline: Some(quartiles.q2),
                lower,
                upper,
            }
        } else {
            debug!(log, "IQR: quartiles={quartiles:?}");
            let lower = lower_boundary.map(|boundary| MetricsLimit::iqr_lower(quartiles, boundary));
            let upper = upper_boundary.map(|boundary| MetricsLimit::iqr_upper(quartiles, boundary));

            Self {
                baseline: Some(quartiles.q2),
                lower,
                upper,
            }
        }
    }

    // An outlier occurs when the  datum exceeds a boundary limit.
    pub fn outlier(&self, datum: f64) -> Option<BoundaryLimit> {
        match (self.lower.as_ref(), self.upper.as_ref()) {
            (Some(lower), Some(upper)) => {
                if datum < lower.value {
                    Some(BoundaryLimit::Lower)
                } else if datum > upper.value {
                    Some(BoundaryLimit::Upper)
                } else {
                    None
                }
            },
            (Some(lower), None) => (datum < lower.value).then_some(BoundaryLimit::Lower),
            (None, Some(upper)) => (datum > upper.value).then_some(BoundaryLimit::Upper),
            (None, None) => None,
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::float_cmp,
    clippy::unreadable_literal,
    reason = "limits of whole numbers and of data scaled by a power of two are exact, and float literals are expected values"
)]
mod tests {
    use std::f64::consts::LN_2;

    use bencher_json::{
        Boundary, CdfBoundary, IqrBoundary, PercentageBoundary, project::boundary::BoundaryLimit,
    };
    use bencher_logger::bootstrap_logger;
    use hegel::{TestCase, generators as gs};
    use ordered_float::OrderedFloat;
    use pretty_assertions::assert_eq;
    use slog::{Discard, Logger, o};
    use statrs::distribution::{ContinuousCDF as _, Normal};

    use crate::{ln::Ln, quartiles::Quartiles};

    use super::{MetricsLimit, MetricsLimits, NormalTestKind};

    fn close(actual: f64, expected: f64, scale: f64) -> bool {
        (actual - expected).abs() <= 1e-9 * scale.abs().max(expected.abs()).max(1.0)
    }

    fn lower_of(limits: &MetricsLimits) -> Option<f64> {
        limits.lower.as_ref().map(|limit| limit.value)
    }

    fn upper_of(limits: &MetricsLimits) -> Option<f64> {
        limits.upper.as_ref().map(|limit| limit.value)
    }

    fn finite() -> gs::FloatGenerator<f64> {
        gs::floats::<f64>().min_value(-1e6).max_value(1e6)
    }

    fn percentile() -> gs::FloatGenerator<f64> {
        gs::floats::<f64>().min_value(0.5).max_value(0.999)
    }

    fn cdf(percentile: f64) -> CdfBoundary {
        percentile.try_into().unwrap()
    }

    /// A limit is set for exactly the sides that have a boundary, and with neither there is no
    /// baseline either. A datum is an outlier only when it is strictly past a limit, so a datum
    /// on a limit is not one.
    fn assert_sides_and_outliers(limits: &MetricsLimits, sides: (bool, bool), data: &[f64]) {
        assert_eq!(
            (limits.lower.is_some(), limits.upper.is_some()),
            sides,
            "{limits:?}"
        );
        if sides == (false, false) {
            assert_eq!(limits.baseline, None, "{limits:?}");
        }
        let mut data = data.to_vec();
        for limit in [lower_of(limits), upper_of(limits)].into_iter().flatten() {
            data.extend([limit.next_down(), limit, limit.next_up()]);
        }
        for datum in data {
            let expected = if lower_of(limits).is_some_and(|lower| datum < lower) {
                Some(BoundaryLimit::Lower)
            } else if upper_of(limits).is_some_and(|upper| datum > upper) {
                Some(BoundaryLimit::Upper)
            } else {
                None
            };
            assert_eq!(limits.outlier(datum), expected, "{datum} with {limits:?}");
        }
    }

    #[hegel::test]
    #[hegel::explicit_test_case(lower = Some(-5.0), upper = Some(5.0), datum = 10.0)]
    #[hegel::explicit_test_case(lower = Some(-5.0), upper = None::<f64>, datum = -10.0)]
    #[hegel::explicit_test_case(lower = None::<f64>, upper = Some(5.0), datum = 5.0)]
    #[hegel::explicit_test_case(lower = None::<f64>, upper = None::<f64>, datum = 1.0)]
    fn property_static_limits_are_the_boundaries(tc: TestCase) {
        let lower = tc.draw(gs::optional(finite()));
        let upper = tc.draw(gs::optional(finite()));
        let datum = tc.draw(finite());
        let (lower, upper) = match (lower, upper) {
            (Some(lower), Some(upper)) => (Some(lower.min(upper)), Some(lower.max(upper))),
            sides => sides,
        };
        let boundary = |limit: f64| Boundary::try_from(limit).unwrap();
        let limits = MetricsLimits::new_static(lower.map(boundary), upper.map(boundary));
        assert_eq!(limits.baseline, None);
        assert_eq!(lower_of(&limits), lower);
        assert_eq!(upper_of(&limits), upper);
        assert_sides_and_outliers(&limits, (lower.is_some(), upper.is_some()), &[datum]);
    }

    // The limits are a fraction of the size of the mean, so they keep their sides of a negative
    // mean, and a datum at the mean is never an outlier.
    #[hegel::test]
    // The documented example: a mean of 100 and a boundary of 0.10 limit at 90 and 110.
    #[hegel::explicit_test_case(size = 100.0, negative = false, lower = Some(0.1), upper = Some(0.1), exponent = 0, datum = 89.0)]
    #[hegel::explicit_test_case(size = 1.0, negative = false, lower = Some(5.0), upper = None::<f64>, exponent = 1, datum = -10.0)]
    #[hegel::explicit_test_case(size = 1.0, negative = false, lower = None::<f64>, upper = Some(5.0), exponent = 0, datum = 10.0)]
    #[hegel::explicit_test_case(size = 1.0, negative = false, lower = None::<f64>, upper = None::<f64>, exponent = 0, datum = 10.0)]
    #[hegel::explicit_test_case(size = 1.0, negative = true, lower = Some(5.0), upper = Some(5.0), exponent = 0, datum = -7.0)]
    #[hegel::explicit_test_case(size = 1.0, negative = true, lower = Some(0.1), upper = Some(0.1), exponent = 0, datum = 5.0)]
    #[hegel::explicit_test_case(size = 0.0, negative = false, lower = Some(5.0), upper = Some(5.0), exponent = 3, datum = 0.0)]
    fn property_percentage_limits_are_a_fraction_of_the_mean_either_side(tc: TestCase) {
        let size = tc.draw(gs::floats::<f64>().min_value(1e-9).max_value(1e9));
        let negative = tc.draw(gs::booleans());
        let mean = if negative { -size } else { size };
        let lower = tc.draw(gs::optional(
            gs::floats::<f64>().min_value(0.0).max_value(10.0),
        ));
        let upper = tc.draw(gs::optional(
            gs::floats::<f64>().min_value(0.0).max_value(10.0),
        ));
        let exponent = tc.draw(gs::integers::<i32>().min_value(-16).max_value(16));
        let datum = tc.draw(finite());
        let log = Logger::root(Discard, o!());
        let percentage = |boundary: f64| PercentageBoundary::try_from(boundary).unwrap();
        let limits_of = |mean| {
            MetricsLimits::new_percentage(&log, mean, lower.map(percentage), upper.map(percentage))
        };
        let limits = limits_of(mean);
        assert_sides_and_outliers(&limits, (lower.is_some(), upper.is_some()), &[datum, mean]);
        if lower.is_none() && upper.is_none() {
            return;
        }
        assert_eq!(limits.baseline, Some(mean));
        assert_eq!(limits.outlier(mean), None, "{limits:?}");
        if let (Some(boundary), Some(limit)) = (lower, lower_of(&limits)) {
            assert!(close(mean - limit, size * boundary, size), "{limits:?}");
        }
        if let (Some(boundary), Some(limit)) = (upper, upper_of(&limits)) {
            assert!(close(limit - mean, size * boundary, size), "{limits:?}");
        }
        // The limits are in the units of the data, so they scale with it.
        let factor = 2f64.powi(exponent);
        let scaled = limits_of(mean * factor);
        assert_eq!(
            scaled.baseline,
            limits.baseline.map(|baseline| baseline * factor)
        );
        assert_eq!(
            lower_of(&scaled),
            lower_of(&limits).map(|limit| limit * factor)
        );
        assert_eq!(
            upper_of(&scaled),
            upper_of(&limits).map(|limit| limit * factor)
        );
    }

    #[hegel::test]
    #[hegel::explicit_test_case(mean = 0.0, std_dev = 1.0, lower = Some(0.85), upper = Some(0.85), sample_size = None::<u16>, datum = -1.5)]
    #[hegel::explicit_test_case(mean = 0.0, std_dev = 1.0, lower = Some(0.85), upper = None::<f64>, sample_size = Some(6u16), datum = 1.5)]
    #[hegel::explicit_test_case(mean = 0.0, std_dev = 1.0, lower = None::<f64>, upper = Some(0.5), sample_size = None::<u16>, datum = 0.0)]
    #[hegel::explicit_test_case(mean = 0.0, std_dev = 1.0, lower = None::<f64>, upper = None::<f64>, sample_size = Some(6u16), datum = 1.5)]
    #[hegel::explicit_test_case(mean = 0.0, std_dev = 1.0, lower = Some(0.99995), upper = Some(0.99995), sample_size = None::<u16>, datum = 0.0)]
    fn property_normal_limits_mirror_about_the_mean(tc: TestCase) {
        let mean = tc.draw(finite());
        let std_dev = tc.draw(gs::floats::<f64>().min_value(1e-3).max_value(1e6));
        let lower = tc.draw(gs::optional(percentile()));
        let upper = tc.draw(gs::optional(percentile()));
        let sample_size = tc.draw(gs::optional(
            gs::integers::<u16>().min_value(2).max_value(10_000),
        ));
        let datum = tc.draw(finite());
        let log = Logger::root(Discard, o!());
        let kind = sample_size.map_or(NormalTestKind::Z, |sample_size| NormalTestKind::T {
            sample_size: f64::from(sample_size),
        });
        let limits_of = |std_dev, lower: Option<f64>, upper: Option<f64>| {
            MetricsLimits::new_normal(&log, mean, std_dev, kind, lower.map(cdf), upper.map(cdf))
                .unwrap()
        };
        let limits = limits_of(std_dev, lower, upper);
        assert_sides_and_outliers(&limits, (lower.is_some(), upper.is_some()), &[datum, mean]);
        if lower.is_none() && upper.is_none() {
            return;
        }
        assert_eq!(limits.baseline, Some(mean));
        // Each side is set by its own boundary alone.
        assert_eq!(
            lower_of(&limits),
            lower_of(&limits_of(std_dev, lower, None))
        );
        assert_eq!(
            upper_of(&limits),
            upper_of(&limits_of(std_dev, None, upper))
        );
        let wider = limits_of(std_dev * 2.0, lower, upper);
        for percentile in [lower, upper].into_iter().flatten() {
            let mirror = limits_of(std_dev, Some(percentile), Some(percentile));
            let (low, high) = (lower_of(&mirror).unwrap(), upper_of(&mirror).unwrap());
            // Near the median, the inverse CDF of Student's t is accurate to about 1e-7.
            let slack = 1e-6 * std_dev;
            assert!(low <= mean + slack && mean <= high + slack, "{mirror:?}");
            assert!(close(low + high, 2.0 * mean, high - low), "{mirror:?}");
            if let NormalTestKind::Z = kind {
                // The upper limit is the percentile of a normal distribution, shown here for
                // the standard one, since the distance from the mean scales and shifts below.
                let standard =
                    MetricsLimits::new_normal(&log, 0.0, 1.0, kind, None, Some(cdf(percentile)))
                        .unwrap();
                let z = upper_of(&standard).unwrap();
                let at = Normal::new(0.0, 1.0).unwrap().cdf(z);
                assert!(
                    (at - percentile).abs() <= 1e-8,
                    "{z} is at {at}, not {percentile}"
                );
            }
        }
        // The distance from the mean is in units of the standard deviation.
        for (limit, wider) in [
            (lower_of(&limits), lower_of(&wider)),
            (upper_of(&limits), upper_of(&wider)),
        ] {
            if let (Some(limit), Some(wider)) = (limit, wider) {
                assert!(
                    close(wider - mean, 2.0 * (limit - mean), mean),
                    "{limits:?} doubled to {wider}"
                );
            }
        }
    }

    // As the sample grows, the t-test prediction interval narrows toward the z-score interval at
    // the same percentile and standard deviation, and it is always the wider of the two.
    // `limits_t_docs` pins the `sqrt(1 + 1/n)` scaling itself.
    #[hegel::test]
    #[hegel::explicit_test_case(sample_size = 2u16, more = 0u16, percentile = 0.85)]
    #[hegel::explicit_test_case(sample_size = 10_000u16, more = 0u16, percentile = 0.85)]
    #[hegel::explicit_test_case(sample_size = 9_999u16, more = 1u16, percentile = 0.55)]
    #[hegel::explicit_test_case(sample_size = 8_166u16, more = 26u16, percentile = 0.7783203125)]
    fn property_t_limits_narrow_toward_z_as_the_sample_grows(tc: TestCase) {
        let sample_size = tc.draw(gs::integers::<u16>().min_value(2).max_value(10_000));
        let more = tc.draw(gs::integers::<u16>().max_value(10_000 - sample_size));
        // The inverse CDF of Student's t is accurate to about 1e-7 near the median, so the
        // percentiles here stay clear of it.
        let percentile = tc.draw(gs::floats::<f64>().min_value(0.55).max_value(0.999));
        let log = Logger::root(Discard, o!());
        let limits_of = |kind| {
            MetricsLimits::new_normal(
                &log,
                0.0,
                1.0,
                kind,
                Some(cdf(percentile)),
                Some(cdf(percentile)),
            )
            .unwrap()
        };
        let t = |sample_size: u16| {
            upper_of(&limits_of(NormalTestKind::T {
                sample_size: f64::from(sample_size),
            }))
            .unwrap()
        };
        let z = upper_of(&limits_of(NormalTestKind::Z)).unwrap();
        let (small, large) = (t(sample_size), t(sample_size + more));
        assert!(small.is_finite(), "{small}");
        // The inverse CDF of Student's t is accurate to about 1e-7.
        assert!(small >= large - 1e-6, "{small} at {sample_size} < {large}");
        if percentile > 0.5 {
            assert!(
                large > z,
                "t {large} at {} is not wider than z {z}",
                sample_size + more
            );
        }
        if sample_size + more >= 10_000 {
            assert!(large - z < 1e-3, "t {large} has not reached z {z}");
        }
    }

    #[hegel::test]
    #[hegel::explicit_test_case(location = 1.0, scale = 0.5, lower = Some(0.85), upper = Some(0.85), exponent = 1, datum = 0.0)]
    #[hegel::explicit_test_case(location = 1.0, scale = 0.5, lower = None::<f64>, upper = Some(0.5), exponent = 0, datum = 3.0)]
    #[hegel::explicit_test_case(location = 1.0, scale = 0.5, lower = Some(0.5), upper = None::<f64>, exponent = 0, datum = 3.0)]
    #[hegel::explicit_test_case(location = 1.0, scale = 0.5, lower = None::<f64>, upper = None::<f64>, exponent = 0, datum = 3.0)]
    fn property_log_normal_limits_scale_with_the_data(tc: TestCase) {
        let location = tc.draw(gs::floats::<f64>().min_value(-20.0).max_value(20.0));
        let scale = tc.draw(gs::floats::<f64>().min_value(0.01).max_value(3.0));
        let lower = tc.draw(gs::optional(percentile()));
        let upper = tc.draw(gs::optional(percentile()));
        let exponent = tc.draw(gs::integers::<i32>().min_value(-16).max_value(16));
        let datum = tc.draw(finite());
        let log = Logger::root(Discard, o!());
        let limits_of = |location, scale, lower: Option<f64>, upper: Option<f64>| {
            MetricsLimits::new_log_normal(
                &log,
                Ln { location, scale },
                lower.map(cdf),
                upper.map(cdf),
            )
            .unwrap()
        };
        let limits = limits_of(location, scale, lower, upper);
        let baseline = location.exp();
        assert_sides_and_outliers(
            &limits,
            (lower.is_some(), upper.is_some()),
            &[datum, baseline],
        );
        if lower.is_none() && upper.is_none() {
            return;
        }
        // The baseline is the median of the distribution, which the 0.5 percentile is.
        assert_eq!(limits.baseline, Some(baseline));
        for percentile in [lower, upper].into_iter().flatten() {
            let mirror = limits_of(location, scale, Some(percentile), Some(percentile));
            let (low, high) = (lower_of(&mirror).unwrap(), upper_of(&mirror).unwrap());
            assert!(low <= baseline && baseline <= high, "{mirror:?}");
            assert!(close(low + high, 2.0 * baseline, high), "{mirror:?}");
            if percentile == 0.5 {
                assert!(close(high, baseline, high), "{mirror:?}");
            }
            let wider = limits_of(location, scale * 2.0, Some(percentile), Some(percentile));
            assert!(
                upper_of(&wider).unwrap() >= high,
                "{wider:?} from {mirror:?}"
            );
        }
        // Scaling the data shifts the location of its logarithm, and scales every limit.
        let factor = 2f64.powi(exponent);
        let scaled = limits_of(location + f64::from(exponent) * LN_2, scale, lower, upper);
        for (limit, scaled) in [
            (limits.baseline, scaled.baseline),
            (lower_of(&limits), lower_of(&scaled)),
            (upper_of(&limits), upper_of(&scaled)),
        ] {
            let (limit, scaled) = (limit.unwrap_or_default(), scaled.unwrap_or_default());
            assert!(
                close(scaled, limit * factor, baseline * factor),
                "{scaled} is not {limit} times {factor}"
            );
        }
    }

    /// Three whole numbers in order, as quartiles.
    fn ordered(values: [i32; 3]) -> [f64; 3] {
        let mut values = values.map(f64::from);
        values.sort_by(f64::total_cmp);
        values
    }

    #[hegel::test]
    #[hegel::explicit_test_case(quartiles = [1, 2, 3], delta = None::<[i32; 3]>, lower = Some(6u8), upper = Some(6u8), exponent = 0, datum = 6.0)]
    #[hegel::explicit_test_case(quartiles = [1, 2, 3], delta = Some([512, 1024, 1536]), lower = Some(6u8), upper = None::<u8>, exponent = 1, datum = -1.5)]
    #[hegel::explicit_test_case(quartiles = [1, 2, 3], delta = None::<[i32; 3]>, lower = None::<u8>, upper = Some(0u8), exponent = 0, datum = 2.0)]
    #[hegel::explicit_test_case(quartiles = [1, 2, 3], delta = Some([512, 1024, 1536]), lower = None::<u8>, upper = None::<u8>, exponent = 0, datum = 6.0)]
    #[hegel::explicit_test_case(quartiles = [-3, -2, -1], delta = Some([512, 1024, 1536]), lower = Some(6u8), upper = Some(6u8), exponent = 0, datum = -6.0)]
    #[hegel::explicit_test_case(quartiles = [-1, 0, 1], delta = Some([512, 1024, 1536]), lower = Some(6u8), upper = Some(6u8), exponent = 0, datum = 1.0)]
    fn property_iqr_limits_are_multiples_of_the_spread_from_the_median(tc: TestCase) {
        let whole = || {
            gs::integers::<i32>()
                .min_value(-(1 << 20))
                .max_value(1 << 20)
        };
        let quartiles = tc.draw(gs::arrays::<_, i32, 3>(whole()));
        let delta = tc.draw(gs::optional(gs::arrays::<_, i32, 3>(
            gs::integers::<i32>().min_value(0).max_value(1 << 12),
        )));
        let lower = tc.draw(gs::optional(gs::integers::<u8>().max_value(40)));
        let upper = tc.draw(gs::optional(gs::integers::<u8>().max_value(40)));
        let exponent = tc.draw(gs::integers::<i32>().min_value(-16).max_value(16));
        let datum = tc.draw(finite());
        let [q1, q2, q3] = ordered(quartiles);
        // The delta quartiles are fractions in 1024ths, so every product below is exact.
        let delta = delta.map(|delta| ordered(delta).map(|fraction| fraction / 1024.0));
        let multiplier = |quarters: u8| IqrBoundary::try_from(f64::from(quarters) / 4.0).unwrap();
        let log = Logger::root(Discard, o!());
        let limits_of = |factor: f64| {
            MetricsLimits::new_iqr(
                &log,
                Quartiles {
                    q1: q1 * factor,
                    q2: q2 * factor,
                    q3: q3 * factor,
                },
                delta.map(|[q1, q2, q3]| Quartiles { q1, q2, q3 }),
                lower.map(multiplier),
                upper.map(multiplier),
            )
        };
        let limits = limits_of(1.0);
        assert_sides_and_outliers(&limits, (lower.is_some(), upper.is_some()), &[datum, q2]);
        if lower.is_none() && upper.is_none() {
            return;
        }
        assert_eq!(limits.baseline, Some(q2));
        assert_eq!(limits.outlier(q2), None, "{limits:?}");
        // The spread is the interquartile range, or for delta IQR the size of the median times
        // the interquartile range of the percent changes.
        let spread = delta.map_or(q3 - q1, |[low, _, high]| q2.abs() * (high - low));
        if let Some(quarters) = lower {
            assert_eq!(
                lower_of(&limits),
                Some(q2 - spread * f64::from(quarters) / 4.0)
            );
        }
        if let Some(quarters) = upper {
            assert_eq!(
                upper_of(&limits),
                Some(q2 + spread * f64::from(quarters) / 4.0)
            );
        }
        let factor = 2f64.powi(exponent);
        let scaled = limits_of(factor);
        assert_eq!(
            scaled.baseline,
            limits.baseline.map(|baseline| baseline * factor)
        );
        assert_eq!(
            lower_of(&scaled),
            lower_of(&limits).map(|limit| limit * factor)
        );
        assert_eq!(
            upper_of(&scaled),
            upper_of(&limits).map(|limit| limit * factor)
        );
    }

    #[test]
    fn limits_z_docs() {
        const MEAN_100: f64 = 100.0;
        let log = bootstrap_logger();
        let boundary = 0.977.try_into().expect("Failed to create boundary.");
        let limits = MetricsLimits::new_normal(
            &log,
            MEAN_100,
            10.0,
            NormalTestKind::Z,
            Some(boundary),
            Some(boundary),
        )
        .unwrap();
        assert_eq!(
            OrderedFloat::from(limits.baseline.unwrap()),
            OrderedFloat::from(MEAN_100)
        );
        assert_eq!(
            limits.lower,
            Some(MetricsLimit {
                value: 80.04606689832175
            })
        );
        assert_eq!(
            limits.upper,
            Some(MetricsLimit {
                value: 119.95393310167825
            })
        );

        let side = limits.outlier(75.0);
        assert_eq!(side, Some(BoundaryLimit::Lower));

        let side = limits.outlier(90.0);
        assert_eq!(side, None);

        let side = limits.outlier(100.0);
        assert_eq!(side, None);

        let side = limits.outlier(110.0);
        assert_eq!(side, None);

        let side = limits.outlier(125.0);
        assert_eq!(side, Some(BoundaryLimit::Upper));
    }

    #[test]
    fn limits_t_docs() {
        const MEAN_100: f64 = 100.0;
        let log = bootstrap_logger();
        let boundary = 0.977.try_into().expect("Failed to create boundary.");
        let limits = MetricsLimits::new_normal(
            &log,
            MEAN_100,
            10.0,
            NormalTestKind::T { sample_size: 25.0 },
            Some(boundary),
            Some(boundary),
        )
        .unwrap();
        assert_eq!(
            OrderedFloat::from(limits.baseline.unwrap()),
            OrderedFloat::from(MEAN_100)
        );
        assert_eq!(
            limits.lower,
            Some(MetricsLimit {
                value: 78.53909652847402
            })
        );
        assert_eq!(
            limits.upper,
            Some(MetricsLimit {
                value: 121.46090347152598
            })
        );

        let side = limits.outlier(75.0);
        assert_eq!(side, Some(BoundaryLimit::Lower));

        let side = limits.outlier(90.0);
        assert_eq!(side, None);

        let side = limits.outlier(100.0);
        assert_eq!(side, None);

        let side = limits.outlier(110.0);
        assert_eq!(side, None);

        let side = limits.outlier(125.0);
        assert_eq!(side, Some(BoundaryLimit::Upper));
    }

    #[test]
    fn limits_log_normal_docs() {
        let log = bootstrap_logger();
        let ln = Ln::new(&[
            98.0, 99.0, 100.0, 101.0, 102.0, 98.0, 99.0, 100.0, 101.0, 102.0, 98.0, 99.0, 100.0,
            101.0, 102.0, 98.0, 99.0, 100.0, 101.0, 102.0, 98.0, 99.0, 100.0, 101.0, 102.0, 200.0,
        ])
        .unwrap();
        let boundary = 0.977.try_into().expect("Failed to create boundary.");
        let limits =
            MetricsLimits::new_log_normal(&log, ln, Some(boundary), Some(boundary)).unwrap();
        assert_eq!(
            OrderedFloat::from(limits.baseline.unwrap()),
            OrderedFloat::from(102.69192869301948)
        );
        assert_eq!(
            limits.lower,
            Some(MetricsLimit {
                value: 70.49040406473313
            })
        );
        assert_eq!(
            limits.upper,
            Some(MetricsLimit {
                value: 134.89345332130583
            })
        );

        let side = limits.outlier(70.0);
        assert_eq!(side, Some(BoundaryLimit::Lower));

        let side = limits.outlier(90.0);
        assert_eq!(side, None);

        let side = limits.outlier(100.0);
        assert_eq!(side, None);

        let side = limits.outlier(110.0);
        assert_eq!(side, None);

        let side = limits.outlier(140.0);
        assert_eq!(side, Some(BoundaryLimit::Upper));
    }

    #[test]
    fn limits_delta_iqr_docs() {
        let log = bootstrap_logger();
        let quartiles = Quartiles {
            q1: 95.0,
            q2: 100.0,
            q3: 105.0,
        };
        let delta_quartiles = Quartiles {
            q1: 0.1,
            q2: 0.2,
            q3: 0.3,
        };
        let multiplier = IqrBoundary::try_from(2.0).unwrap();
        let limits = MetricsLimits::new_iqr(
            &log,
            quartiles,
            Some(delta_quartiles),
            Some(multiplier),
            Some(multiplier),
        );
        assert_eq!(
            OrderedFloat::from(limits.baseline.unwrap()),
            OrderedFloat::from(100.0)
        );
        assert_eq!(limits.lower, Some(MetricsLimit { value: 60.0 }));
        assert_eq!(limits.upper, Some(MetricsLimit { value: 140.0 }));

        let side = limits.outlier(50.0);
        assert_eq!(side, Some(BoundaryLimit::Lower));

        let side = limits.outlier(100.0);
        assert_eq!(side, None);

        let side = limits.outlier(150.0);
        assert_eq!(side, Some(BoundaryLimit::Upper));
    }
}
