use bencher_json::{BenchmarkName, JsonNewMetric, project::report::JsonAverage};

use nom::{
    IResult, Parser as _,
    bytes::complete::tag,
    character::complete::{anychar, space1},
    combinator::{eof, map, map_res},
    multi::many_till,
};

use crate::{
    Adaptable, Settings,
    adapters::util::{
        NomError, latency_as_nanos, nom_error, parse_benchmark_name_chars, parse_u64, parse_units,
    },
    results::adapter_results::AdapterResults,
};

pub struct AdapterJsTime;

impl Adaptable for AdapterJsTime {
    fn parse(input: &str, settings: Settings) -> Option<AdapterResults> {
        if let Some(JsonAverage::Mean | JsonAverage::Median) = settings.average {
            return None;
        }

        let mut benchmark_metrics = Vec::new();

        for line in input.lines() {
            if line.contains("timer")
                && let Ok((remainder, benchmark_metric)) = parse_time(line)
                && remainder.is_empty()
            {
                benchmark_metrics.push(benchmark_metric);
            }
        }

        AdapterResults::new_latency(benchmark_metrics)
    }
}

fn parse_time(input: &str) -> IResult<&str, (BenchmarkName, JsonNewMetric)> {
    map_res(
        many_till(anychar, parse_time_time),
        |(name_chars, json_metric)| -> Result<(BenchmarkName, JsonNewMetric), NomError> {
            if name_chars.is_empty() {
                return Err(nom_error(String::new()));
            }
            let benchmark_name = parse_benchmark_name_chars(&name_chars)?;
            Ok((benchmark_name, json_metric))
        },
    )
    .parse(input)
}

fn parse_time_time(input: &str) -> IResult<&str, JsonNewMetric> {
    map(
        (
            (tag(":"), space1),
            parse_u64,
            parse_units,
            (
                space1,
                tag("-"),
                space1,
                tag("timer"),
                space1,
                tag("ended"),
                eof,
            ),
        ),
        |(_, duration, units, _)| {
            let value = latency_as_nanos(duration, units);
            JsonNewMetric {
                value,
                lower_value: None,
                upper_value: None,
            }
        },
    )
    .parse(input)
}

#[cfg(test)]
pub(crate) mod test_js_time {
    use bencher_json::BmfVersion;
    use bencher_json::project::report::JsonAverage;
    use pretty_assertions::assert_eq;

    use crate::{
        AdapterResults, Settings,
        adapters::test_util::{convert_file_path, opt_convert_file_path, validate_latency},
    };

    use super::AdapterJsTime;

    fn convert_js_time(suffix: &str) -> AdapterResults {
        let file_path = format!("./tool_output/js/time/{suffix}.txt");
        convert_file_path::<AdapterJsTime>(&file_path)
    }

    #[test]
    fn adapter_js_time_average() {
        let file_path = "./tool_output/js/time/four.txt";
        assert_eq!(
            None,
            opt_convert_file_path::<AdapterJsTime>(
                file_path,
                Settings::new(Some(JsonAverage::Mean), BmfVersion::default())
            )
        );

        assert_eq!(
            None,
            opt_convert_file_path::<AdapterJsTime>(
                file_path,
                Settings::new(Some(JsonAverage::Median), BmfVersion::default())
            )
        );
    }

    #[test]
    fn adapter_js_time() {
        let results = convert_js_time("four");
        validate_adapter_js_time(&results);
    }

    pub fn validate_adapter_js_time(results: &AdapterResults) {
        assert_eq!(results.inner.len(), 4);

        let metrics = results.get("default").unwrap();
        validate_latency(metrics, 7_617_000_000.0, None, None);

        let metrics = results.get("benchmark_1").unwrap();
        validate_latency(metrics, 12_714_000_000.0, None, None);

        let metrics = results.get("benchmark 2").unwrap();
        validate_latency(metrics, 9_034_000_000.0, None, None);

        let metrics = results
            .get("benchmark 3: The Third - timer/timerEnd")
            .unwrap();
        validate_latency(metrics, 8_827_000_000.0, None, None);
    }
}
