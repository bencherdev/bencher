use bencher_json::{Boundary, ModelTest, SampleSize, project::boundary::BoundaryLimit};
use slog::Logger;

use crate::limits::{MetricsLimits, NormalTestKind};
use crate::ln::Ln;
use crate::mean::Mean;
use crate::quartiles::Quartiles;
use crate::{BoundaryError, MetricsData};

#[derive(Debug, Default)]
pub struct MetricsBoundary {
    pub limits: MetricsLimits,
    pub outlier: Option<BoundaryLimit>,
}

impl MetricsBoundary {
    pub fn new(
        log: &Logger,
        datum: f64,
        metrics_data: &MetricsData,
        model_test: ModelTest,
        min_sample_size: Option<SampleSize>,
        lower_boundary: Option<Boundary>,
        upper_boundary: Option<Boundary>,
    ) -> Result<Self, BoundaryError> {
        Self::new_inner(
            log,
            datum,
            metrics_data,
            model_test,
            min_sample_size,
            lower_boundary,
            upper_boundary,
        )
        .map(Option::unwrap_or_default)
    }

    fn new_inner(
        log: &Logger,
        datum: f64,
        metrics_data: &MetricsData,
        model_test: ModelTest,
        min_sample_size: Option<SampleSize>,
        lower_boundary: Option<Boundary>,
        upper_boundary: Option<Boundary>,
    ) -> Result<Option<Self>, BoundaryError> {
        // If there is no boundary, then simply return.
        if lower_boundary.is_none() && upper_boundary.is_none() {
            slog::debug!(
                log,
                "No lower or upper boundary for threshold model test {model_test:?}",
            );
            return Ok(None);
        }
        let data = &metrics_data.data;
        let data_len = data.len();
        // If there is a min sample size, then check to see if it is met.
        // Otherwise, simply return.
        if let Some(min_sample_size) = min_sample_size {
            if data_len < min_sample_size.into() {
                slog::debug!(
                    log,
                    "Data length ({data_len}) is less than min sample size ({min_sample_size})",
                );
                return Ok(None);
            }
        } else if data_len == 0 {
            slog::debug!(log, "No data for threshold model test {model_test:?}");
            return Ok(None);
        }

        match model_test {
            ModelTest::Static => Ok(Some(Self::new_static(
                datum,
                lower_boundary,
                upper_boundary,
            ))),
            ModelTest::Percentage => {
                Self::new_percentage(log, datum, data, lower_boundary, upper_boundary)
            },
            ModelTest::ZScore => Self::new_normal(
                log,
                datum,
                data,
                NormalTestKind::Z,
                lower_boundary,
                upper_boundary,
            ),
            ModelTest::TTest => Self::new_normal(
                log,
                datum,
                data,
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "sample size as f64 is fine for stats"
                )]
                NormalTestKind::T {
                    sample_size: data.len() as f64,
                },
                lower_boundary,
                upper_boundary,
            ),
            ModelTest::LogNormal => {
                Self::new_log_normal(log, datum, data, lower_boundary, upper_boundary)
            },
            ModelTest::Iqr => {
                Self::new_iqr(log, datum, data, false, lower_boundary, upper_boundary)
            },
            ModelTest::DeltaIqr => {
                Self::new_iqr(log, datum, data, true, lower_boundary, upper_boundary)
            },
            ModelTest::Changepoint => Err(BoundaryError::LineTest(model_test)),
        }
    }

    fn new_static(
        datum: f64,
        lower_boundary: Option<Boundary>,
        upper_boundary: Option<Boundary>,
    ) -> Self {
        let limits = MetricsLimits::new_static(lower_boundary, upper_boundary);
        let outlier = limits.outlier(datum);

        Self { limits, outlier }
    }

    fn new_percentage(
        log: &Logger,
        datum: f64,
        data: &[f64],
        lower_boundary: Option<Boundary>,
        upper_boundary: Option<Boundary>,
    ) -> Result<Option<Self>, BoundaryError> {
        let lower_boundary = lower_boundary
            .map(TryInto::try_into)
            .transpose()
            .map_err(BoundaryError::Valid)?;
        let upper_boundary = upper_boundary
            .map(TryInto::try_into)
            .transpose()
            .map_err(BoundaryError::Valid)?;

        // Get the mean of the historical data.
        let Some(Mean { mean }) = Mean::new(data) else {
            return Ok(None);
        };

        let limits = MetricsLimits::new_percentage(log, mean, lower_boundary, upper_boundary);
        let outlier = limits.outlier(datum);

        Ok(Some(Self { limits, outlier }))
    }

    fn new_normal(
        log: &Logger,
        datum: f64,
        data: &[f64],
        test_kind: NormalTestKind,
        lower_boundary: Option<Boundary>,
        upper_boundary: Option<Boundary>,
    ) -> Result<Option<Self>, BoundaryError> {
        let lower_boundary = lower_boundary
            .map(TryInto::try_into)
            .transpose()
            .map_err(BoundaryError::Valid)?;
        let upper_boundary = upper_boundary
            .map(TryInto::try_into)
            .transpose()
            .map_err(BoundaryError::Valid)?;

        // Get the mean and standard deviation of the historical data.
        let Some(mean) = Mean::new(data) else {
            return Ok(None);
        };
        if mean.zero_spread(data) {
            return Ok(Some(Self::new_zero_spread(
                log,
                datum,
                data,
                mean.mean,
                lower_boundary.is_some(),
                upper_boundary.is_some(),
            )));
        }
        let Some(std_dev) = mean.std_deviation(data) else {
            return Ok(None);
        };
        let Mean { mean } = mean;

        let limits = MetricsLimits::new_normal(
            log,
            mean,
            std_dev,
            test_kind,
            lower_boundary,
            upper_boundary,
        )?;
        let outlier = limits.outlier(datum);

        Ok(Some(Self { limits, outlier }))
    }

    fn new_log_normal(
        log: &Logger,
        datum: f64,
        data: &[f64],
        lower_boundary: Option<Boundary>,
        upper_boundary: Option<Boundary>,
    ) -> Result<Option<Self>, BoundaryError> {
        let lower_boundary = lower_boundary
            .map(TryInto::try_into)
            .transpose()
            .map_err(BoundaryError::Valid)?;
        let upper_boundary = upper_boundary
            .map(TryInto::try_into)
            .transpose()
            .map_err(BoundaryError::Valid)?;

        // Zero spread is judged in the units of the data: the logarithm of data near one is near
        // zero, where no relative spread is small enough.
        if let Some(location) = Ln::location(data)
            && let Some(mean) = Mean::new(data)
            && mean.zero_spread(data)
        {
            return Ok(Some(Self::new_zero_spread(
                log,
                datum,
                data,
                location.exp(),
                lower_boundary.is_some(),
                upper_boundary.is_some(),
            )));
        }
        let Some(ln) = Ln::new(data) else {
            return Ok(None);
        };

        let limits = MetricsLimits::new_log_normal(log, ln, lower_boundary, upper_boundary)?;
        let outlier = limits.outlier(datum);

        Ok(Some(Self { limits, outlier }))
    }

    /// A history with zero spread has no spread to scale its limits by, so they are its least
    /// and greatest values, and any change past them is an outlier.
    fn new_zero_spread(
        log: &Logger,
        datum: f64,
        data: &[f64],
        baseline: f64,
        lower: bool,
        upper: bool,
    ) -> Self {
        let limits = MetricsLimits::new_zero_spread(log, baseline, data, lower, upper);
        let outlier = limits.outlier(datum);
        Self { limits, outlier }
    }

    fn new_iqr(
        log: &Logger,
        datum: f64,
        data: &[f64],
        delta: bool,
        lower_boundary: Option<Boundary>,
        upper_boundary: Option<Boundary>,
    ) -> Result<Option<Self>, BoundaryError> {
        let lower_boundary = lower_boundary
            .map(TryInto::try_into)
            .transpose()
            .map_err(BoundaryError::Valid)?;
        let upper_boundary = upper_boundary
            .map(TryInto::try_into)
            .transpose()
            .map_err(BoundaryError::Valid)?;

        let Some(quartiles) = Quartiles::new(data) else {
            return Ok(None);
        };
        let delta_quartiles = if delta {
            if let Some(delta_quartiles) = Quartiles::new_delta(data) {
                Some(delta_quartiles)
            } else {
                return Ok(None);
            }
        } else {
            None
        };

        let limits = MetricsLimits::new_iqr(
            log,
            quartiles,
            delta_quartiles,
            lower_boundary,
            upper_boundary,
        );
        let outlier = limits.outlier(datum);

        Ok(Some(Self { limits, outlier }))
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{Boundary, ModelTest, project::boundary::BoundaryLimit};
    use hegel::{TestCase, generators as gs};
    use slog::{Discard, Logger, o};

    use super::MetricsBoundary;
    use crate::{MetricsData, ln::Ln, mean::mean};

    const STATISTICAL: [ModelTest; 3] = [ModelTest::ZScore, ModelTest::TTest, ModelTest::LogNormal];

    /// A history of one value, each copy nudged up by at most `steps` representable values, so
    /// its spread is zero or within rounding of zero.
    fn constant_history(value: f64, steps: &[u8]) -> Vec<f64> {
        steps
            .iter()
            .map(|&step| (0..step).fold(value, |value, _| value.next_up()))
            .collect()
    }

    /// Any probability boundary, up to the largest, which a large report's correction reaches.
    fn probability() -> gs::FloatGenerator<f64> {
        gs::floats::<f64>()
            .min_value(0.5)
            .max_value(f64::from(Boundary::MAX_STATISTICAL))
    }

    fn outlier(
        test: ModelTest,
        data: &MetricsData,
        sides: (Option<Boundary>, Option<Boundary>),
        datum: f64,
    ) -> MetricsBoundary {
        let log = Logger::root(Discard, o!());
        MetricsBoundary::new(&log, datum, data, test, None, sides.0, sides.1).unwrap()
    }

    // A history that never varied has no spread to scale limits by, so its limits are the least
    // and the greatest of its values: a datum that repeats the history passes, and any change
    // past it alerts on that side, whether the values are exactly equal or equal up to rounding.
    #[hegel::test]
    #[hegel::explicit_test_case(test = 0usize, value = 0.1, steps = vec![0u8; 3], lower = Some(0.977), upper = Some(0.977), change = 1.0, negative = false)]
    #[hegel::explicit_test_case(test = 1usize, value = 0.1, steps = vec![0u8; 100_000], lower = None::<f64>, upper = Some(0.9), change = 1e-12, negative = false)]
    #[hegel::explicit_test_case(test = 2usize, value = 0.1, steps = vec![0u8; 3], lower = Some(0.6), upper = None::<f64>, change = 0.5, negative = false)]
    #[hegel::explicit_test_case(test = 0usize, value = 1.0, steps = vec![0u8, 1, 0, 2], lower = Some(0.977), upper = Some(0.977), change = 9.0, negative = false)]
    #[hegel::explicit_test_case(test = 2usize, value = 1.0, steps = vec![0u8, 1, 0, 2], lower = Some(0.977), upper = Some(0.977), change = 9.0, negative = false)]
    #[hegel::explicit_test_case(test = 1usize, value = 5.0, steps = vec![0u8; 2], lower = Some(0.5), upper = Some(0.5), change = 9.0, negative = true)]
    #[hegel::explicit_test_case(test = 0usize, value = 0.1, steps = vec![0u8; 3], lower = Some(f64::from(Boundary::MAX_STATISTICAL)), upper = Some(f64::from(Boundary::MAX_STATISTICAL)), change = 1.0, negative = true)]
    #[hegel::explicit_test_case(test = 0usize, value = 1e6, steps = vec![0u8, 1, 2, 3], lower = Some(0.9), upper = Some(0.9), change = 1e-9, negative = true)]
    #[hegel::explicit_test_case(test = 2usize, value = 1e6, steps = vec![3u8, 0, 1, 2], lower = Some(0.9), upper = Some(0.9), change = 1e-9, negative = false)]
    #[hegel::explicit_test_case(test = 0usize, value = 0.0, steps = vec![0u8; 3], lower = Some(0.977), upper = Some(0.977), change = 1.0, negative = false)]
    #[hegel::explicit_test_case(test = 1usize, value = 0.0, steps = vec![0u8; 2], lower = Some(0.977), upper = Some(0.977), change = 1.0, negative = true)]
    fn property_a_constant_history_limits_at_its_least_and_greatest(tc: TestCase) {
        let test = tc.draw(gs::integers::<usize>().max_value(2));
        let value = tc.draw(gs::floats::<f64>().min_value(1e-300).max_value(1e300));
        let steps: Vec<u8> = tc.draw(
            gs::vecs(gs::integers::<u8>().max_value(3))
                .min_size(2)
                .max_size(1000),
        );
        let lower = tc.draw(gs::optional(probability()));
        let upper = tc.draw(gs::optional(probability()));
        let change = tc.draw(gs::floats::<f64>().min_value(1e-12).max_value(10.0));
        let negative = tc.draw(gs::booleans());
        let test = STATISTICAL[test];
        // A log normal history is positive, and the others may be of either sign.
        let value = if negative && test != ModelTest::LogNormal {
            -value
        } else {
            value
        };
        let history = constant_history(value, &steps);
        let data = MetricsData {
            data: history.clone(),
        };
        let boundary = |limit: f64| Boundary::try_from(limit).unwrap();
        let sides = (lower.map(boundary), upper.map(boundary));
        let min = history.iter().copied().fold(f64::INFINITY, f64::min);
        let max = history.iter().copied().fold(f64::NEG_INFINITY, f64::max);

        let at = |datum: f64| outlier(test, &data, sides, datum);
        let repeated = at(history[0]);
        assert_eq!(repeated.outlier, None, "{test:?} {history:?}");
        let limits = repeated.limits;
        assert_eq!(
            limits.lower.as_ref().map(|limit| limit.value),
            lower.map(|_| min),
            "{test:?} {history:?}"
        );
        assert_eq!(
            limits.upper.as_ref().map(|limit| limit.value),
            upper.map(|_| max),
            "{test:?} {history:?}"
        );
        // The baseline is the mean, or for log normal the geometric mean, held within the
        // history, so a repeat reads as on it even when the mean rounds past every value.
        if lower.is_some() || upper.is_some() {
            let center = if test == ModelTest::LogNormal {
                Ln::location(&history).unwrap().exp()
            } else {
                mean(&history).unwrap()
            };
            assert_eq!(
                limits.baseline,
                Some(center.clamp(min, max)),
                "{test:?} {history:?}"
            );
        }
        for &datum in &history {
            assert_eq!(
                limits.outlier(datum),
                None,
                "{test:?} {datum} in {history:?}"
            );
        }
        if lower.is_none() && upper.is_none() {
            return;
        }
        // The smallest change past either end alerts on that side, and so does any larger one.
        let size = if value == 0.0 { 1.0 } else { value.abs() };
        for below in [min.next_down(), min - size * change] {
            let expected = lower.map(|_| BoundaryLimit::Lower);
            assert_eq!(
                at(below).outlier,
                expected,
                "{test:?} {below} below {history:?}"
            );
        }
        for above in [max.next_up(), max + size * change] {
            let expected = upper.map(|_| BoundaryLimit::Upper);
            assert_eq!(
                at(above).outlier,
                expected,
                "{test:?} {above} above {history:?}"
            );
        }
    }

    // A history with any spread is no constant one: its limits at the 0.5 percentile are at its
    // center, between its least and its greatest, and a history of one point has none.
    #[hegel::test]
    #[hegel::explicit_test_case(test = 0usize, value = 1.0, spread = 0.5, single = false)]
    #[hegel::explicit_test_case(test = 2usize, value = 100.0, spread = 1e-6, single = false)]
    #[hegel::explicit_test_case(test = 2usize, value = 1e9, spread = 1e-11, single = false)]
    #[hegel::explicit_test_case(test = 2usize, value = 1e12, spread = 1e-11, single = false)]
    #[hegel::explicit_test_case(test = 1usize, value = 0.1, spread = 0.0, single = true)]
    fn property_a_history_with_spread_limits_at_its_center(tc: TestCase) {
        let test = tc.draw(gs::integers::<usize>().max_value(2));
        let value = tc.draw(gs::floats::<f64>().min_value(1e-3).max_value(1e12));
        // One value off by `spread` of three has a relative spread of `spread / sqrt(3)`, so the
        // least here is still past the one part in a trillion that counts as constant.
        let spread = tc.draw(gs::floats::<f64>().min_value(2e-12).max_value(1.0));
        let single = tc.draw(gs::booleans());
        let test = STATISTICAL[test];
        let history = if single {
            vec![value]
        } else {
            vec![value, value * (1.0 + spread), value]
        };
        let data = MetricsData {
            data: history.clone(),
        };
        let median = Some(Boundary::try_from(0.5).unwrap());
        let limits = outlier(test, &data, (median, median), value).limits;
        if single {
            assert!(
                limits.lower.is_none() && limits.upper.is_none(),
                "{history:?}"
            );
            return;
        }
        let (min, max) = (value, value * (1.0 + spread));
        for limit in [limits.lower.unwrap().value, limits.upper.unwrap().value] {
            assert!(min < limit && limit < max, "{test:?} {history:?}: {limit}");
        }
    }

    // Finite data and valid boundaries never make the boundary an error, which would refuse the
    // whole report, even when the data are so small that their variance underflows.
    #[hegel::test]
    #[hegel::explicit_test_case(test = 0usize, data = vec![1e-170, 2e-170], lower = Some(0.9), upper = Some(0.9), datum = 0.0)]
    #[hegel::explicit_test_case(test = 1usize, data = vec![1e-170, 2e-170], lower = Some(0.9), upper = Some(0.9), datum = 0.0)]
    #[hegel::explicit_test_case(test = 1usize, data = vec![1e-323, 1.5e-323, 1e-323], lower = Some(0.9), upper = None::<f64>, datum = 1.0)]
    #[hegel::explicit_test_case(test = 1usize, data = vec![-1.0, -2.0], lower = Some(f64::from(Boundary::MAX_STATISTICAL)), upper = Some(f64::from(Boundary::MAX_STATISTICAL)), datum = -1.0)]
    #[hegel::explicit_test_case(test = 2usize, data = vec![1e-170, 2e-170], lower = None::<f64>, upper = Some(0.9), datum = 1.0)]
    fn property_finite_data_never_make_a_boundary_error(tc: TestCase) {
        let test = tc.draw(gs::integers::<usize>().max_value(2));
        let data: Vec<f64> = tc
            .draw(gs::vecs(gs::floats::<f64>().allow_nan(false).allow_infinity(false)).max_size(8));
        let lower = tc.draw(gs::optional(probability()));
        let upper = tc.draw(gs::optional(probability()));
        let datum = tc.draw(gs::floats::<f64>().allow_nan(false).allow_infinity(false));
        let boundary = |limit: f64| Boundary::try_from(limit).unwrap();
        let log = Logger::root(Discard, o!());
        let result = MetricsBoundary::new(
            &log,
            datum,
            &MetricsData { data: data.clone() },
            STATISTICAL[test],
            None,
            lower.map(boundary),
            upper.map(boundary),
        );
        if let Err(error) = result {
            panic!("{:?} {data:?}: {error}", STATISTICAL[test]);
        }
    }
}
