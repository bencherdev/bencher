use bencher_json::{BenchmarkName, JsonNewMetric, project::report::JsonAverage};
use nom::{
    IResult, Parser,
    bytes::complete::tag,
    character::complete::space1,
    combinator::{eof, map, map_res},
    sequence::delimited,
};
use ordered_float::OrderedFloat;

use crate::{
    Adaptable, Settings,
    adapters::util::{
        NomError, latency_as_nanos, nom_error, parse_benchmark_name, parse_f64, parse_units,
        parse_until_spaced,
    },
    results::adapter_results::AdapterResults,
};

pub struct AdapterRustCriterion;

impl Adaptable for AdapterRustCriterion {
    fn parse(input: &str, settings: Settings) -> Option<AdapterResults> {
        match settings.average {
            Some(JsonAverage::Mean) | None => {},
            Some(JsonAverage::Median) => return None,
        }

        let mut benchmark_metrics = Vec::new();

        let mut prior_line = None;
        for line in input.lines() {
            if line.contains("time:")
                && let Ok((remainder, benchmark_metric)) = parse_criterion(prior_line, line)
                && remainder.is_empty()
            {
                benchmark_metrics.push(benchmark_metric);
            }

            prior_line = Some(line);
        }

        AdapterResults::new_latency(benchmark_metrics)
    }
}

fn parse_criterion<'i>(
    prior_line: Option<&str>,
    input: &'i str,
) -> IResult<&'i str, (BenchmarkName, JsonNewMetric)> {
    parse_criterion_time(prior_line, input, parse_criterion_duration).map(
        |(remainder, (benchmark_name, (lower_value, value, upper_value)))| {
            (
                remainder,
                (
                    benchmark_name,
                    JsonNewMetric {
                        value,
                        lower_value: Some(lower_value),
                        upper_value: Some(upper_value),
                    },
                ),
            )
        },
    )
}

/// A criterion `time:` line, whose benchmark name is on the line itself or,
/// when too long to fit, on the line before it.
pub(crate) fn parse_criterion_time<'i, O, P>(
    prior_line: Option<&str>,
    input: &'i str,
    element: P,
) -> IResult<&'i str, (BenchmarkName, (O, O, O))>
where
    P: Parser<&'i str, Output = O, Error = nom::error::Error<&'i str>> + Clone,
{
    map_res(
        parse_until_spaced(map(
            (
                (space1, tag("time:"), space1),
                parse_criterion_interval(element),
                eof,
            ),
            |(_, interval, _)| interval,
        )),
        |(name, interval)| -> Result<(BenchmarkName, (O, O, O)), NomError> {
            let name = if name.is_empty() {
                prior_line.ok_or_else(|| nom_error(String::new()))?
            } else {
                name
            };
            let benchmark_name = parse_benchmark_name(name)?;
            Ok((benchmark_name, interval))
        },
    )
    .parse(input)
}

/// A criterion interval, `[lower estimate upper]`.
pub(crate) fn parse_criterion_interval<'i, O, P>(
    element: P,
) -> impl Parser<&'i str, Output = (O, O, O), Error = nom::error::Error<&'i str>>
where
    P: Parser<&'i str, Output = O, Error = nom::error::Error<&'i str>> + Clone,
{
    map(
        delimited(
            tag("["),
            (element.clone(), space1, element.clone(), space1, element),
            tag("]"),
        ),
        |(lower, _, estimate, _, upper)| (lower, estimate, upper),
    )
}

fn parse_criterion_duration(input: &str) -> IResult<&str, OrderedFloat<f64>> {
    map((parse_f64, space1, parse_units), |(duration, _, units)| {
        latency_as_nanos(duration, units)
    })
    .parse(input)
}

#[cfg(test)]
pub(crate) mod test_rust_criterion {
    use bencher_json::BmfVersion;
    use bencher_json::{JsonNewMetric, project::report::JsonAverage};
    use pretty_assertions::assert_eq;

    use crate::{
        Adaptable as _, AdapterResults, Settings,
        adapters::test_util::{convert_file_path, opt_convert_file_path, validate_latency},
    };

    use super::{AdapterRustCriterion, parse_criterion};

    fn convert_rust_criterion(suffix: &str) -> AdapterResults {
        let file_path = format!("./tool_output/rust/criterion/{suffix}.txt");
        convert_file_path::<AdapterRustCriterion>(&file_path)
    }

    #[test]
    fn parse_criterion_line() {
        for (index, (expected, input)) in [
            (
                Ok((
                    "",
                    (
                        "criterion_benchmark".parse().unwrap(),
                        JsonNewMetric {
                            value: 280.0.into(),
                            lower_value: Some(222.2.into()),
                            upper_value: Some(333.33.into()),
                        },
                    ),
                )),
                "criterion_benchmark                    time:   [222.2 ns 280.0 ns 333.33 ns]",
            ),
            (
                Ok((
                    "",
                    (
                        "criterion_benchmark".parse().unwrap(),
                        JsonNewMetric {
                            value: 5.280.into(),
                            lower_value: Some(0.222.into()),
                            upper_value: Some(0.33333.into()),
                        },
                    ),
                )),
                "criterion_benchmark                    time:   [222.0 ps 5,280.0 ps 333.33 ps]",
            ),
            (
                Ok((
                    "",
                    (
                        "criterion_benchmark".parse().unwrap(),
                        JsonNewMetric {
                            value: 18_019.0.into(),
                            lower_value: Some(16_652.0.into()),
                            upper_value: Some(19_562.0.into()),
                        },
                    ),
                )),
                "criterion_benchmark                    time:   [16.652 µs 18.019 µs 19.562 µs]",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(expected, parse_criterion(None, input), "#{index}: {input}");
        }
    }

    /// Kills a name cut at its first run of blanks, or with a run of them shortened, and the name
    /// on the line before not used for a line that starts with its time.
    #[test]
    fn parse_criterion_name_with_runs_of_blanks() {
        let time = "time:   [1.0 ns 2.0 ns 3.0 ns]";
        for (prior_line, line, expected) in [
            (
                None,
                format!("a  b \t time:   c   {time}"),
                "a  b \t time:   c",
            ),
            (Some("d  e"), format!("    {time}"), "d  e"),
        ] {
            let (remainder, (name, _)) = parse_criterion(prior_line, &line).unwrap();
            assert_eq!((remainder, name.as_ref()), ("", expected), "{line}");
        }
    }

    #[test]
    fn adapter_rust_criterion_average() {
        let file_path = "./tool_output/rust/criterion/many.txt";
        let results = opt_convert_file_path::<AdapterRustCriterion>(
            file_path,
            Settings::new(Some(JsonAverage::Mean), BmfVersion::default()),
        )
        .unwrap();
        validate_adapter_rust_criterion(&results);

        assert_eq!(
            None,
            opt_convert_file_path::<AdapterRustCriterion>(
                file_path,
                Settings::new(Some(JsonAverage::Median), BmfVersion::default())
            )
        );
    }

    #[test]
    fn adapter_rust_criterion() {
        let results = convert_rust_criterion("many");
        validate_adapter_rust_criterion(&results);
    }

    pub fn validate_adapter_rust_criterion(results: &AdapterResults) {
        assert_eq!(results.inner.len(), 5);

        let metrics = results.get("file").unwrap();
        validate_latency(
            metrics,
            0.323_899_999_999_999_97,
            Some(0.32062),
            Some(0.32755),
        );

        let metrics = results.get("rolling_file").unwrap();
        validate_latency(
            metrics,
            0.429_660_000_000_000_04,
            Some(0.38179),
            Some(0.48328),
        );

        let metrics = results.get("tracing_file").unwrap();
        validate_latency(metrics, 18019.0, Some(16652.0), Some(19562.0));

        let metrics = results.get("tracing_rolling_file").unwrap();
        validate_latency(metrics, 20930.0, Some(18195.0), Some(24240.0));

        let metrics = results.get("benchmark: name with spaces").unwrap();
        validate_latency(metrics, 20.930, Some(18.195), Some(24.240));
    }

    #[test]
    fn adapter_rust_criterion_failed() {
        let contents = std::fs::read_to_string("./tool_output/rust/criterion/failed.txt").unwrap();
        let results = AdapterRustCriterion::parse(&contents, Settings::default()).unwrap();
        assert_eq!(results.inner.len(), 4);
    }

    #[test]
    fn adapter_rust_criterion_dogfood() {
        let results = convert_rust_criterion("dogfood");
        assert_eq!(results.inner.len(), 4);

        let metrics = results.get("Adapter::Magic (JSON)").unwrap();
        validate_latency(
            metrics,
            3_463.200_000_000_000_3,
            Some(3_462.299_999_999_999_7),
            Some(3_464.100_000_000_000_3),
        );

        let metrics = results.get("Adapter::Json").unwrap();
        validate_latency(metrics, 3479.6, Some(3_479.299_999_999_999_7), Some(3480.0));

        let metrics = results.get("Adapter::Magic (Rust)").unwrap();
        validate_latency(metrics, 14726.0, Some(14721.0), Some(14730.0));

        let metrics = results.get("Adapter::Rust").unwrap();
        validate_latency(metrics, 14884.0, Some(14881.0), Some(14887.0));
    }
}
