use bencher_json::{BenchmarkName, JsonNewMetric, project::report::JsonAverage};
use nom::{
    IResult, Parser as _,
    bytes::complete::tag,
    character::complete::space1,
    combinator::{eof, map, map_res},
    sequence::delimited,
};

use crate::{
    Adaptable, Settings,
    adapters::util::{
        NomError, Units, latency_as_nanos, parse_benchmark_name, parse_f64, parse_until_spaced,
    },
    results::adapter_results::AdapterResults,
};

pub struct AdapterRubyBenchmark;

impl Adaptable for AdapterRubyBenchmark {
    fn parse(input: &str, settings: Settings) -> Option<AdapterResults> {
        if let Some(JsonAverage::Mean | JsonAverage::Median) = settings.average {
            return None;
        }

        let mut benchmark_metrics = Vec::new();

        let mut header = false;
        for line in input.lines() {
            if !header {
                header = parse_header(line).is_ok();
                continue;
            }

            if let Ok((remainder, benchmark_metric)) = parse_ruby(line)
                && remainder.is_empty()
            {
                benchmark_metrics.push(benchmark_metric);
                continue;
            }

            header = false;
        }

        AdapterResults::new_latency(benchmark_metrics)
    }
}

fn parse_header(input: &str) -> IResult<&str, ()> {
    map(
        (
            space1,
            tag("user"),
            space1,
            tag("system"),
            space1,
            tag("total"),
            space1,
            tag("real"),
            eof,
        ),
        |_| (),
    )
    .parse(input)
}

fn parse_ruby(input: &str) -> IResult<&str, (BenchmarkName, JsonNewMetric)> {
    map_res(
        parse_until_spaced(parse_ruby_benchmark),
        |(name, json_metric)| -> Result<(BenchmarkName, JsonNewMetric), NomError> {
            let benchmark_name = parse_benchmark_name(name)?;
            Ok((benchmark_name, json_metric))
        },
    )
    .parse(input)
}

fn parse_ruby_benchmark(input: &str) -> IResult<&str, JsonNewMetric> {
    map_res(
        (
            space1,
            parse_f64,
            space1,
            parse_f64,
            space1,
            parse_f64,
            space1,
            delimited(tag("("), (space1, parse_f64), tag(")")),
            eof,
        ),
        |(_, _user, _, _system, _, _total, _, (_, real), _)| -> Result<JsonNewMetric, NomError> {
            let units = Units::Sec;
            let value = latency_as_nanos(real, units);
            Ok(JsonNewMetric {
                value,
                lower_value: None,
                upper_value: None,
            })
        },
    )
    .parse(input)
}

#[cfg(test)]
pub(crate) mod test_ruby_benchmark {
    use bencher_json::BmfVersion;
    use bencher_json::project::report::JsonAverage;
    use pretty_assertions::assert_eq;

    use crate::{
        Adaptable as _, AdapterResults, Settings,
        adapters::test_util::{convert_file_path, opt_convert_file_path, validate_latency},
    };

    use super::AdapterRubyBenchmark;

    fn convert_ruby_benchmark(suffix: &str) -> AdapterResults {
        let file_path = format!("./tool_output/ruby/benchmark/{suffix}.txt");
        convert_file_path::<AdapterRubyBenchmark>(&file_path)
    }

    #[test]
    fn adapter_ruby_average() {
        let file_path = "./tool_output/ruby/benchmark/two.txt";
        assert_eq!(
            None,
            opt_convert_file_path::<AdapterRubyBenchmark>(
                file_path,
                Settings::new(Some(JsonAverage::Mean), BmfVersion::default())
            )
        );

        assert_eq!(
            None,
            opt_convert_file_path::<AdapterRubyBenchmark>(
                file_path,
                Settings::new(Some(JsonAverage::Median), BmfVersion::default())
            )
        );
    }

    /// Kills a name cut at its first run of blanks, or with a run of them shortened.
    #[test]
    fn adapter_ruby_benchmark_name_with_runs_of_blanks() {
        let results = AdapterRubyBenchmark::parse(
            "       user     system      total        real\na  b \t 1.5   c   0.1   0.0   0.1 (  0.2)\n",
            Settings::default(),
        )
        .unwrap();
        assert_eq!(results.inner.len(), 1);
        let metrics = results.get("a  b \t 1.5   c").unwrap();
        validate_latency(metrics, 200_000_000.0, None, None);
    }

    #[test]
    fn adapter_ruby_benchmark_two() {
        let results = convert_ruby_benchmark("two");
        assert_eq!(results.inner.len(), 2);

        let metrics = results.get("sort!").unwrap();
        validate_latency(metrics, 1_460_465_000.0, None, None);

        let metrics = results.get("sort").unwrap();
        validate_latency(metrics, 1_448_327_000.0, None, None);
    }

    #[test]
    fn adapter_ruby_benchmark_five() {
        let results = convert_ruby_benchmark("five");
        validate_adapter_ruby_benchmark(&results);
    }

    pub fn validate_adapter_ruby_benchmark(results: &AdapterResults) {
        assert_eq!(results.inner.len(), 5);

        let metrics = results.get("for:").unwrap();
        validate_latency(metrics, 952_039_000.0, None, None);

        let metrics = results.get("times:").unwrap();
        validate_latency(metrics, 984_938_000.0, None, None);

        let metrics = results.get("upto:").unwrap();
        validate_latency(metrics, 946_787_000.0, None, None);

        let metrics = results.get(">total:").unwrap();
        validate_latency(metrics, 2_883_764_000.0, None, None);

        let metrics = results.get(">avg:").unwrap();
        validate_latency(metrics, 961_255_000.0, None, None);
    }
}
