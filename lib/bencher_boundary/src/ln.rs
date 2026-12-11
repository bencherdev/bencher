use crate::mean::{mean, variance};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ln {
    pub location: f64,
    pub scale: f64,
}

impl Ln {
    pub fn new(data: &[f64]) -> Option<Self> {
        // https://towardsdatascience.com/log-normal-distribution-a-simple-explanation-7605864fb67c
        let ln_data = ln_data(data);
        let location = mean(&ln_data)?;
        // Zero spread is judged in the units of the data, so only logarithms that are exactly
        // equal, or whose variance is exactly zero, have no scale.
        let (first, rest) = ln_data.split_first()?;
        if rest.iter().all(|value| value - first == 0.0) {
            return None;
        }
        let scale = variance(location, &ln_data)
            .filter(|&variance| variance > 0.0)?
            .sqrt();
        scale.is_finite().then_some(Self { location, scale })
    }

    /// The mean of the logarithm of the data, the logarithm of their geometric mean.
    pub fn location(data: &[f64]) -> Option<f64> {
        mean(&ln_data(data))
    }
}

fn ln_data(data: &[f64]) -> Vec<f64> {
    data.iter().copied().map(f64::ln).collect()
}

#[cfg(test)]
mod tests {
    use std::f64::consts::LN_2;

    use hegel::{TestCase, generators as gs};

    use super::Ln;

    fn close(actual: f64, expected: f64) -> bool {
        (actual - expected).abs() <= 1e-9 * expected.abs().max(1.0)
    }

    #[hegel::test]
    #[hegel::explicit_test_case(exponents = Vec::<i32>::new())]
    #[hegel::explicit_test_case(exponents = vec![0])]
    #[hegel::explicit_test_case(exponents = vec![0, 1])]
    #[hegel::explicit_test_case(exponents = vec![3, 2, 1, 0])]
    #[hegel::explicit_test_case(exponents = vec![-3, -3, -3])]
    fn property_ln_of_powers_of_two_is_ln_2_times_their_exponents(tc: TestCase) {
        let exponents: Vec<i32> =
            tc.draw(gs::vecs(gs::integers::<i32>().min_value(-60).max_value(60)).max_size(32));
        let data = exponents.iter().map(|&k| 2f64.powi(k)).collect::<Vec<_>>();
        let ln = Ln::new(&data);
        let Some((first, rest)) = exponents.split_first() else {
            assert_eq!(ln, None);
            return;
        };
        if rest.is_empty() {
            assert_eq!(ln, None, "{data:?}");
            return;
        }
        if rest.iter().all(|k| k == first) {
            assert_eq!(ln, None, "{data:?}");
            return;
        }
        // The mean and the sample standard deviation of the exponents, exactly.
        let n = f64::from(i32::try_from(exponents.len()).unwrap());
        let sum = f64::from(exponents.iter().sum::<i32>());
        let squares = f64::from(exponents.iter().map(|k| k * k).sum::<i32>());
        let mean = sum / n;
        let std_dev = ((squares - sum * mean) / (n - 1.0)).sqrt();
        let Ln { location, scale } = ln.unwrap();
        assert!(close(location, mean * LN_2), "{data:?}: {location}");
        assert!(close(scale, std_dev * LN_2), "{data:?}: {scale}");
    }

    #[hegel::test]
    #[hegel::explicit_test_case(data = vec![1, 2, 3, 4, 5], bad = Some((0usize, 0)))]
    #[hegel::explicit_test_case(data = vec![1, 2, 3, 4, 5], bad = Some((5usize, -1)))]
    #[hegel::explicit_test_case(data = vec![1, 2, 3], bad = None::<(usize, i32)>)]
    fn property_ln_needs_every_datum_positive(tc: TestCase) {
        let data: Vec<i32> =
            tc.draw(gs::vecs(gs::integers::<i32>().min_value(1).max_value(1 << 20)).max_size(32));
        let bad = tc.draw(gs::optional(gs::tuples!(
            gs::integers::<usize>().max_value(32),
            gs::integers::<i32>().min_value(-(1 << 20)).max_value(0),
        )));
        let mut data = data.iter().copied().map(f64::from).collect::<Vec<_>>();
        if let Some((at, datum)) = bad {
            data.insert(at.min(data.len()), f64::from(datum));
            assert_eq!(Ln::new(&data), None, "{data:?}");
            return;
        }
        let min = data.iter().copied().fold(f64::INFINITY, f64::min);
        let max = data.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if data.len() < 2 {
            assert_eq!(Ln::new(&data), None, "{data:?}");
        } else if min < max {
            // The baseline is the geometric mean, which lies between the least and the greatest.
            let Ln { location, scale } = Ln::new(&data).unwrap();
            assert!(
                min.ln() <= location + 1e-12 && location <= max.ln() + 1e-12,
                "{data:?}: {location}"
            );
            assert!(scale > 0.0, "{data:?}: {scale}");
        }
    }
}
