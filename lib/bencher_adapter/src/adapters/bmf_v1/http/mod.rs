pub mod artillery;
pub mod autocannon;
pub mod bombardier;
pub mod fortio;
pub mod gatling;
pub mod hey;
pub mod jmeter;
pub mod k6;
pub mod k6_json;
pub mod k6_json_summary;
pub mod locust;
pub mod locust_csv;
pub mod locust_json;
pub mod oha;
pub mod oha_json;
pub mod oha_text;
pub mod vegeta;
pub mod vegeta_json;
pub mod vegeta_text;
pub mod wrk;

#[cfg(test)]
mod test_http {
    use bencher_json::project::{
        measure::built_in::{
            BuiltInMeasure as _,
            default::{Latency, Throughput},
            http::{FailedRequests, Responses1xx, Responses2xx, Responses3xx, Responses5xx},
        },
        report::Adapter,
    };
    use pretty_assertions::assert_eq;

    use crate::{
        adapters::bmf_v1::test_util::{
            assert_ignores_average, assert_units, convert_v1, value, variants,
        },
        results::adapter_results::{AdapterResults, Skipped},
    };

    /// The fixture through `leaf` at version 1, its nameless benchmark named for its harness.
    fn named(leaf: Adapter, suffix: &str) -> AdapterResults {
        let mut results = convert_v1(leaf, &format!("http/{suffix}"));
        results.name_nameless(None);
        results
    }

    /// The nameless benchmark's metric, named for its harness, is the expected value to within
    /// floating point rounding.
    fn assert_metric(
        results: &AdapterResults,
        suffix: &str,
        harness: &str,
        (measure, metric): (&str, &str),
        expected: f64,
    ) {
        let actual = value(results, harness, "{}", measure, metric)
            .unwrap_or_else(|| panic!("{suffix}: no {measure} {metric}"));
        assert!(
            (actual - expected).abs() <= expected.abs() * 1e-9,
            "{suffix}: {measure} {metric}: {actual} != {expected}"
        );
    }

    /// Kills a leaf that reads the average setting.
    #[test]
    fn adapter_http_leaves_ignore_average() {
        for (leaf, suffix) in [
            (Adapter::HttpAutocannon, "autocannon/mixed_timeout.json"),
            (Adapter::HttpBombardier, "bombardier/bombardier_mixed.json"),
            (Adapter::HttpFortio, "fortio/mixed_timeout.json"),
            (Adapter::HttpGatling, "gatling/maven_spread.txt"),
            (Adapter::HttpHey, "hey/mixed_timeout.txt"),
            (Adapter::HttpJmeter, "jmeter/multi.statistics.json"),
            (Adapter::HttpK6Json, "k6/machine_readable_summary.json"),
            (Adapter::HttpK6JsonSummary, "k6/export_summary.json"),
            (Adapter::HttpK6JsonSummary, "k6/data_summary.json"),
            (Adapter::HttpWrk, "wrk/wrk2_slow_u_latency.txt"),
        ] {
            assert_ignores_average(leaf, &format!("http/{suffix}"));
        }
    }

    /// Kills a leaf that names the benchmark itself, which a prefix would then go in front of,
    /// one that records another leaf, and a skip counted for a `null` statistic, a histogram, the
    /// `metrics` copy, the error set, a value that is not a number, a key the leaf does not read,
    /// or a row the leaf does not store.
    #[test]
    fn adapter_http_is_one_nameless_benchmark() {
        for (leaf, harness, suffixes) in [
            (
                Adapter::HttpOhaJson,
                "oha",
                ["oha/fast.json", "oha/drop.json", "oha/mixed_1_8_0.json"],
            ),
            (
                Adapter::HttpOhaText,
                "oha",
                [
                    "oha/fast.txt",
                    "oha/drop.txt",
                    "oha/mixed_timeout_breakdown.txt",
                ],
            ),
            (
                Adapter::HttpVegetaJson,
                "vegeta",
                ["vegeta/fast.json", "vegeta/drop.json", "vegeta/mixed.json"],
            ),
            (
                Adapter::HttpVegetaText,
                "vegeta",
                ["vegeta/fast.txt", "vegeta/drop.txt", "vegeta/mixed.txt"],
            ),
        ] {
            for suffix in suffixes {
                let results = convert_v1(leaf, &format!("http/{suffix}"));
                assert_eq!(results.resolved_adapter, Some(leaf), "{suffix}");
                assert!(results.inner.is_empty(), "{suffix}");
                assert_eq!(
                    results.nameless.as_ref().map(|nameless| nameless.harness),
                    Some(harness),
                    "{suffix}"
                );
                assert_eq!(results.skipped, Skipped::default(), "{suffix}");
            }
        }
    }

    /// Kills a 1xx code counted in the 3xx class, a 3xx code counted in the 1xx class, and the
    /// two classes swapped.
    #[test]
    fn adapter_http_informational_and_redirect_classes() {
        for (leaf, harness, suffix) in [
            (Adapter::HttpOhaJson, "oha", "oha/codes_1xx_3xx.json"),
            (Adapter::HttpOhaText, "oha", "oha/codes_1xx_3xx.txt"),
            (Adapter::HttpVegetaJson, "vegeta", "vegeta/codes.json"),
            (Adapter::HttpVegetaText, "vegeta", "vegeta/codes.txt"),
        ] {
            let results = named(leaf, suffix);
            for (measure, expected) in [
                ("responses-101", 10.0),
                ("responses-200", 10.0),
                ("responses-302", 10.0),
                ("responses-304", 10.0),
                (Responses1xx::SLUG_STR, 10.0),
                (Responses2xx::SLUG_STR, 10.0),
                (Responses3xx::SLUG_STR, 20.0),
            ] {
                assert_metric(&results, suffix, harness, (measure, "value"), expected);
            }
        }
    }

    /// Kills a status code IANA does not assign dropped or given a built-in, one past 599 put in
    /// a class, and a class that leaves out a code IANA does not assign.
    #[test]
    fn adapter_http_status_codes_iana_does_not_assign() {
        for (leaf, harness, suffix, successful) in [
            (Adapter::HttpOhaJson, "oha", "oha/codes_599_999.json", 20.0),
            (Adapter::HttpOhaText, "oha", "oha/codes_599_999.txt", 20.0),
            (
                Adapter::HttpVegetaJson,
                "vegeta",
                "vegeta/unassigned.json",
                10.0,
            ),
            (
                Adapter::HttpVegetaText,
                "vegeta",
                "vegeta/unassigned.txt",
                10.0,
            ),
        ] {
            let results = named(leaf, suffix);
            for (measure, expected) in [
                ("responses-599", 10.0),
                ("responses-999", 10.0),
                (Responses2xx::SLUG_STR, successful),
                (Responses5xx::SLUG_STR, 10.0),
            ] {
                assert_metric(&results, suffix, harness, (measure, "value"), expected);
            }
            assert_units(
                &results,
                &[
                    ("responses-599", "responses"),
                    ("responses-999", "responses"),
                ],
            );
        }
    }

    /// Kills a variant built for a half of the success breakdown with no response, which oha
    /// prints as `null` in its JSON and as `NaN` in its text when every response is 2xx.
    #[test]
    fn adapter_http_oha_breakdown_with_no_other_responses() {
        for (leaf, suffix) in [
            (Adapter::HttpOhaJson, "oha/fast_breakdown.json"),
            (Adapter::HttpOhaText, "oha/fast_breakdown.txt"),
        ] {
            let results = named(leaf, suffix);
            assert_eq!(variants(&results), 3, "{suffix}");
            assert_eq!(results.skipped, Skipped::default(), "{suffix}");
            assert!(
                value(
                    &results,
                    "oha",
                    r#"{"@responses":"successful"}"#,
                    Latency::SLUG_STR,
                    "median"
                )
                .is_some(),
                "{suffix}"
            );
        }
    }

    /// Kills no 0 for the requests with no response, which Vegeta records only once one fails.
    #[test]
    fn adapter_http_vegeta_no_failure_is_0() {
        for (leaf, suffix) in [
            (Adapter::HttpVegetaJson, "vegeta/fast.json"),
            (Adapter::HttpVegetaText, "vegeta/fast.txt"),
        ] {
            assert_metric(
                &named(leaf, suffix),
                suffix,
                "vegeta",
                (FailedRequests::SLUG_STR, "value"),
                0.0,
            );
        }
    }

    /// Kills the counts Vegeta writes in place of the rates of an attack whose requests all
    /// started at one instant, an attack time of `0s`, read as rates.
    #[test]
    fn adapter_http_vegeta_one_instant_has_no_rate() {
        for (leaf, suffix) in [
            (Adapter::HttpVegetaJson, "vegeta/one_request.json"),
            (Adapter::HttpVegetaText, "vegeta/one_request.txt"),
        ] {
            let results = named(leaf, suffix);
            assert_eq!(variants(&results), 3, "{suffix}");
            assert_eq!(
                value(&results, "vegeta", "{}", Throughput::SLUG_STR, "mean"),
                None,
                "{suffix}"
            );
            assert_metric(
                &results,
                suffix,
                "vegeta",
                (Latency::SLUG_STR, "max"),
                815_629.0,
            );
        }
    }

    /// Kills a second summary written over the first, merged into it, or dropped uncounted.
    #[test]
    fn adapter_http_second_summary_is_skipped_and_counted() {
        for (leaf, harness, suffix) in [
            (Adapter::HttpOhaText, "oha", "oha/concat.txt"),
            (Adapter::HttpHey, "hey", "hey/concat.txt"),
        ] {
            let results = named(leaf, suffix);
            assert_eq!(results.skipped.benchmarks, 1, "{suffix}");
            assert_metric(&results, suffix, harness, ("responses-200", "value"), 500.0);
            assert_eq!(
                value(&results, harness, "{}", "responses-500", "value"),
                None,
                "{suffix}"
            );
        }
    }

    /// Kills a name or a URL past the benchmark name limit read, cut, or skipped uncounted.
    #[test]
    fn adapter_http_long_name_is_skipped_and_counted() {
        for (leaf, suffix) in [
            (Adapter::HttpAutocannon, "autocannon/long_urls.json"),
            (Adapter::HttpBombardier, "bombardier/long_url.json"),
        ] {
            let results = convert_v1(leaf, &format!("http/{suffix}"));
            assert!(results.inner.is_empty(), "{suffix}");
            assert_eq!(
                results.skipped,
                Skipped {
                    benchmarks: 1,
                    ..Skipped::default()
                },
                "{suffix}"
            );
        }
    }
}
