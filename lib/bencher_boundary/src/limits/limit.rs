use bencher_json::{Boundary, IqrBoundary, PercentageBoundary};

use crate::quartiles::Quartiles;

#[derive(Debug, PartialEq)]
pub struct MetricsLimit {
    pub value: f64,
}

impl MetricsLimit {
    pub fn percentage_lower(mean: f64, boundary: PercentageBoundary) -> Self {
        Self {
            value: mean - Self::percentage(mean, boundary),
        }
    }

    pub fn percentage_upper(mean: f64, boundary: PercentageBoundary) -> Self {
        Self {
            value: mean + Self::percentage(mean, boundary),
        }
    }

    fn percentage(mean: f64, boundary: PercentageBoundary) -> f64 {
        mean.abs() * f64::from(boundary)
    }

    // Flip the absolute limit to the other side of the mean, creating the actual boundary limit.
    pub fn inverse_cdf_lower(mean: f64, abs_limit: f64) -> Self {
        Self {
            value: mean * 2.0 - abs_limit,
        }
    }

    pub fn inverse_cdf_upper(abs_limit: f64) -> Self {
        Self { value: abs_limit }
    }

    pub fn iqr_lower(quartiles: Quartiles, boundary: IqrBoundary) -> Self {
        Self {
            value: quartiles.q2 - quartiles.iqr(boundary),
        }
    }

    pub fn iqr_upper(quartiles: Quartiles, boundary: IqrBoundary) -> Self {
        Self {
            value: quartiles.q2 + quartiles.iqr(boundary),
        }
    }

    pub fn delta_iqr_lower(
        quartiles: Quartiles,
        delta_quartiles: Quartiles,
        boundary: IqrBoundary,
    ) -> Self {
        Self {
            value: quartiles.q2 - Self::delta(quartiles.q2, delta_quartiles, boundary),
        }
    }

    pub fn delta_iqr_upper(
        quartiles: Quartiles,
        delta_quartiles: Quartiles,
        boundary: IqrBoundary,
    ) -> Self {
        Self {
            value: quartiles.q2 + Self::delta(quartiles.q2, delta_quartiles, boundary),
        }
    }

    fn delta(median: f64, delta_quartiles: Quartiles, boundary: IqrBoundary) -> f64 {
        median.abs() * delta_quartiles.iqr(boundary)
    }
}

impl From<MetricsLimit> for f64 {
    fn from(limit: MetricsLimit) -> Self {
        limit.value
    }
}

impl From<Boundary> for MetricsLimit {
    fn from(boundary: Boundary) -> Self {
        Self {
            value: boundary.into(),
        }
    }
}
