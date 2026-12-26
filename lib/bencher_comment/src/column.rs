use std::collections::{BTreeMap, BTreeSet};

use bencher_json::{
    MetricName,
    project::report::{JsonReportIteration, JsonReportMeasure, JsonReportMetric, JsonReportResult},
};

use crate::{BoundaryLimits, Measure};

/// Each measure's default metrics, computed once over the whole report: the metrics a
/// threshold checked, else the ones a changepoint model watches, else the first by preference,
/// in the order their column groups take.
pub(crate) struct DefaultMetrics(BTreeMap<Measure, Vec<MetricName>>);

/// The column group of one default metric in one iteration's table.
pub(crate) struct ColumnGroup<'r> {
    pub measure: &'r Measure,
    pub metric: &'r MetricName,
    pub limits: BoundaryLimits,
}

impl DefaultMetrics {
    pub(crate) fn new(results: &[JsonReportIteration]) -> Self {
        let mut names = BTreeMap::<Measure, [BTreeSet<&MetricName>; 3]>::new();
        for result in results.iter().flatten() {
            for report_measure in &result.measures {
                let [checked, watched, all] = names
                    .entry(Measure::from(report_measure.measure.clone()))
                    .or_default();
                for report_metric in &report_measure.metrics {
                    all.insert(&report_metric.name);
                    if !report_metric.boundaries.is_empty() {
                        checked.insert(&report_metric.name);
                    }
                    if !report_metric.changepoint_thresholds.is_empty() {
                        watched.insert(&report_metric.name);
                    }
                }
            }
        }
        Self(
            names
                .into_iter()
                .map(|(measure, [checked, watched, all])| {
                    let mut metrics: Vec<&MetricName> = if !checked.is_empty() {
                        checked.into_iter().collect()
                    } else if !watched.is_empty() {
                        watched.into_iter().collect()
                    } else {
                        all.into_iter()
                            .min_by_key(|&name| metric_preference(name))
                            .into_iter()
                            .collect()
                    };
                    metrics.sort_by_key(|&name| metric_preference(name));
                    (measure, metrics.into_iter().cloned().collect())
                })
                .collect(),
        )
    }

    pub(crate) fn get(&self, measure: &Measure) -> &[MetricName] {
        self.0.get(measure).map_or_default(Vec::as_slice)
    }

    /// The groups of an iteration's table: each default metric that a result of the iteration
    /// holds, and with `require_threshold` only those a threshold checked in the iteration.
    pub(crate) fn column_groups(
        &self,
        iteration: &JsonReportIteration,
        require_threshold: bool,
    ) -> Vec<ColumnGroup<'_>> {
        let mut groups = BTreeMap::<_, (BoundaryLimits, bool)>::new();
        for report_measure in iteration.iter().flat_map(|result| &result.measures) {
            let measure = Measure::from(report_measure.measure.clone());
            let Some((measure, metrics)) = self.0.get_key_value(&measure) else {
                continue;
            };
            for report_metric in &report_measure.metrics {
                let Some(metric) = metrics.iter().find(|name| **name == report_metric.name) else {
                    continue;
                };
                let metric_limits = BoundaryLimits::of(report_metric);
                let metric_checked = !report_metric.boundaries.is_empty();
                groups
                    .entry((measure, metric_preference(metric)))
                    .and_modify(|(limits, checked)| {
                        *limits = *limits | metric_limits;
                        *checked |= metric_checked;
                    })
                    .or_insert((metric_limits, metric_checked));
            }
        }
        groups
            .into_iter()
            .filter(|(_, (_, checked))| *checked || !require_threshold)
            .map(|((measure, (_, metric)), (limits, _))| ColumnGroup {
                measure,
                metric,
                limits,
            })
            .collect()
    }
}

/// The measure and the metric of a result that each column group draws, if the result holds them.
/// The groups are in the order that [`DefaultMetrics::column_groups`] gives them.
pub(crate) fn cells<'r>(
    result: &'r JsonReportResult,
    groups: &[ColumnGroup<'_>],
) -> Vec<Option<(&'r JsonReportMeasure, &'r JsonReportMetric)>> {
    let mut cells = vec![None; groups.len()];
    for report_measure in &result.measures {
        let measure = Measure::from(report_measure.measure.clone());
        for report_metric in &report_measure.metrics {
            let cell = groups
                .binary_search_by(|group| {
                    (group.measure, metric_preference(group.metric))
                        .cmp(&(&measure, metric_preference(&report_metric.name)))
                })
                .ok()
                .and_then(|place| cells.get_mut(place));
            if let Some(cell) = cell {
                *cell = Some((report_measure, report_metric));
            }
        }
    }
    cells
}

/// The order of a measure's metrics wherever a report shows only the first: `value`, `median`,
/// `mean`, and `window_mean`, then name order, with every interval bound last.
pub fn metric_preference(name: &MetricName) -> (u8, &MetricName) {
    let rank = match name.as_ref() {
        "value" => 0,
        "median" => 1,
        "mean" => 2,
        "window_mean" => 3,
        name => {
            if is_interval(name) {
                5
            } else {
                4
            }
        },
    };
    (rank, name)
}

/// A name with a `_ci` part, with or without a level: `typical_ci_lower`, `mean_ci95_upper`.
fn is_interval(name: &str) -> bool {
    name.split('_').skip(1).any(|part| {
        part.strip_prefix("ci")
            .is_some_and(|level| level.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use bencher_json::{
        DateTime, JsonReport, MeasureSlug, Scale,
        project::{
            Visibility,
            boundary::BoundaryLimit,
            report::{Adapter, JsonReportMeasure},
        },
    };
    use hegel::{TestCase, generators as gs};
    use serde_json::{Value, json};

    use crate::{
        ReportComment,
        tests::{json_report, report_comment_for},
    };

    const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
    const BENCHMARK: &str = "66666666-6666-6666-6666-666666666666";
    const VARIANT_A: &str = "77777777-7777-7777-7777-77777777777a";
    const VARIANT_B: &str = "77777777-7777-7777-7777-77777777777b";
    const VARIANT_C: &str = "77777777-7777-7777-7777-77777777777c";
    const THRESHOLD_1: &str = "10000000-0000-0000-0000-000000000000";
    const THRESHOLD_2: &str = "20000000-0000-0000-0000-000000000000";
    const THRESHOLD_3: &str = "30000000-0000-0000-0000-000000000000";
    const ALERT: &str = "ffffffff-ffff-ffff-ffff-ffffffffffff";
    const CONSOLE: &str = "https://bencher.example.com/console/projects/my-project";
    /// A self-hosted server's API, through its console.
    const BAR: &str = "https://bencher.example.com/api/v0/bar";

    fn date() -> Value {
        serde_json::to_value(DateTime::TEST).unwrap()
    }

    fn measure(slug: &str) -> Value {
        let (n, name) = match slug {
            "allocated" => (1, "Allocated"),
            "cpu-time" => (2, "CPU Time"),
            "cycles" => (3, "Cycles"),
            "instructions" => (4, "Instructions"),
            "latency" => (5, "Latency"),
            "memory" => (6, "Memory"),
            "throughput" => (7, "Throughput"),
            _ => panic!("no measure {slug}"),
        };
        json!({
            "uuid": format!("8888888{n}-8888-8888-8888-888888888888"),
            "project": PROJECT,
            "name": name,
            "slug": slug,
            "units": "nanoseconds (ns)",
            "created": date(),
            "modified": date(),
            "archived": null,
        })
    }

    fn benchmark() -> Value {
        json!({
            "uuid": BENCHMARK,
            "project": PROJECT,
            "name": "bench",
            "slug": "bench",
            "created": date(),
            "modified": date(),
            "archived": null,
        })
    }

    /// A threshold as a boundary carries it: `metric` is absent for `value`.
    fn threshold(uuid: &str, test: &str, metric: &str) -> Value {
        let mut threshold = json!({
            "uuid": uuid,
            "project": PROJECT,
            "model": {
                "uuid": "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee",
                "test": test,
                "min_sample_size": null,
                "max_sample_size": null,
                "window": null,
                "lower_boundary": null,
                "upper_boundary": 0.99,
                "created": date(),
                "replaced": null,
            },
            "created": date(),
        });
        if metric != "value" {
            threshold["metric"] = metric.into();
        }
        threshold
    }

    fn boundary(
        threshold_uuid: &str,
        test: &str,
        metric: &str,
        [baseline, lower_limit, upper_limit]: [Option<f64>; 3],
    ) -> Value {
        json!({
            "threshold": threshold(threshold_uuid, test, metric),
            "boundary": {
                "baseline": baseline,
                "lower_limit": lower_limit,
                "upper_limit": upper_limit,
            },
        })
    }

    fn metric(name: &str, value: f64, boundaries: &[Value]) -> Value {
        json!({
            "uuid": "99999999-9999-9999-9999-999999999999",
            "name": name,
            "value": value,
            "boundaries": boundaries,
        })
    }

    /// A version 1 measure: no deprecated fields, so the table reads only `metrics`.
    fn report_measure(slug: &str, metrics: &[Value]) -> Value {
        json!({
            "measure": measure(slug),
            "metrics": metrics,
            "threshold": null,
            "boundary": null,
        })
    }

    fn result(iteration: u32, variant: &str, parameters: &Value, measures: &[Value]) -> Value {
        json!({
            "iteration": iteration,
            "benchmark": benchmark(),
            "variant": { "uuid": variant, "parameters": parameters },
            "measures": measures,
        })
    }

    /// A report of `results`, one array of results per iteration.
    fn report(results: Value) -> JsonReport {
        let mut report = json_report(Visibility::Public);
        report.results = Some(serde_json::from_value(results).unwrap());
        report
    }

    struct Alert<'a> {
        iteration: u32,
        variant: &'a str,
        parameters: Value,
        measure: &'a str,
        metric: &'a str,
        threshold: &'a str,
        value: f64,
        upper_limit: f64,
    }

    impl Alert<'_> {
        /// The report with this alert added, past its upper limit.
        fn on(&self, mut report: JsonReport) -> JsonReport {
            let mut threshold = json!({
                "uuid": self.threshold,
                "project": PROJECT,
                "branch": serde_json::to_value(&report.branch).unwrap(),
                "testbed": serde_json::to_value(&report.testbed).unwrap(),
                "measure": measure(self.measure),
                "model": null,
                "created": date(),
                "modified": date(),
            });
            if self.metric != "value" {
                threshold["metric"] = self.metric.into();
            }
            let alert = json!({
                "uuid": ALERT,
                "report": "00000000-0000-0000-0000-000000000000",
                "iteration": self.iteration,
                "benchmark": benchmark(),
                "variant": {
                    "uuid": self.variant,
                    "benchmark": BENCHMARK,
                    "parameters": self.parameters,
                    "created": date(),
                    "modified": date(),
                    "archived": null,
                },
                "value": self.value,
                "threshold": threshold,
                "boundary": {
                    "baseline": 1.0,
                    "lower_limit": null,
                    "upper_limit": self.upper_limit,
                },
                "limit": "upper",
                "status": "active",
                "created": date(),
                "modified": date(),
            });
            let mut alerts = report.alerts.take().unwrap_or_default();
            alerts.push(serde_json::from_value(alert).unwrap());
            report.alerts = Some(alerts);
            report
        }
    }

    /// A report of up to three iterations of up to three variants, each with any of three measures
    /// and any of their metrics, watched by up to two changepoint models. Any of the measures are
    /// checked by up to two thresholds that may have raised an alert, and each measure has the
    /// default scale of its units or steps of its own.
    #[hegel::composite]
    pub(crate) fn small_report(tc: &TestCase) -> JsonReport {
        let limit = || gs::optional(gs::sampled_from(vec![-2000.0, 0.0, 0.5, 90.0, 3e6]));
        let checked = tc.draw_named(
            "checked",
            gs::subsequences(vec!["cpu-time", "latency", "throughput"]),
        );
        let mut alerts = Vec::new();
        let mut results = Vec::new();
        for iteration in 0..tc.draw_named("iterations", gs::integers::<u32>().max_value(3)) {
            let mut iteration_results = Vec::new();
            for variant in tc.draw_named(
                "variants",
                gs::subsequences(vec![VARIANT_A, VARIANT_B, VARIANT_C]),
            ) {
                let parameters = if variant == VARIANT_A {
                    json!({})
                } else {
                    json!({ "size": variant.len(), "<kind>": variant })
                };
                let mut measures = Vec::new();
                for (m, slug) in tc.draw_named(
                    "measures",
                    gs::subsequences(vec![(1, "cpu-time"), (2, "latency"), (3, "throughput")]),
                ) {
                    let mut metrics = Vec::new();
                    for (n, name) in tc.draw_named(
                        "metrics",
                        gs::subsequences(vec![(1, "median"), (2, "p99"), (3, "value")]),
                    ) {
                        let value = tc.draw_named(
                            "value",
                            gs::sampled_from(vec![-3.0, 0.0, 1.0, 95.5, 2_500.0, 4e9]),
                        );
                        let mut boundaries = Vec::new();
                        let tests = if checked.contains(&slug) {
                            vec![(1, "t_test"), (2, "static")]
                        } else {
                            Vec::new()
                        };
                        for (t, test) in tc.draw_named("thresholds", gs::subsequences(tests)) {
                            let threshold = format!("{m}{n}{t}00000-0000-0000-0000-000000000000");
                            let limits = [
                                tc.draw_named("baseline", limit()),
                                tc.draw_named("lower_limit", limit()),
                                tc.draw_named("upper_limit", limit()),
                            ];
                            boundaries.push(boundary(&threshold, test, name, limits));
                            if tc.draw_named("alert", gs::booleans()) {
                                alerts.push((
                                    iteration,
                                    variant,
                                    parameters.clone(),
                                    slug,
                                    name,
                                    threshold,
                                    value,
                                ));
                            }
                        }
                        let mut metric = metric(name, value, &boundaries);
                        metric["changepoint_thresholds"] = tc
                            .draw_named(
                                "changepoint_thresholds",
                                gs::subsequences(vec![THRESHOLD_1, THRESHOLD_2]),
                            )
                            .into();
                        metrics.push(metric);
                    }
                    let mut report_measure = report_measure(slug, &metrics);
                    report_measure["measure"]["better"] = match slug {
                        "latency" => "lower".into(),
                        "throughput" => "higher".into(),
                        _ => Value::Null,
                    };
                    measures.push(report_measure);
                }
                iteration_results.push(result(iteration, variant, &parameters, &measures));
            }
            results.push(iteration_results);
        }
        let mut report = report(json!(results));
        report.adapter = tc.draw_named(
            "adapter",
            gs::sampled_from(vec![Adapter::Magic, Adapter::Json, Adapter::RustCriterion]),
        );
        let mut report = alerts.into_iter().fold(
            report,
            |report, (iteration, variant, parameters, measure, metric, threshold, value)| {
                Alert {
                    iteration,
                    variant,
                    parameters,
                    measure,
                    metric,
                    threshold: &threshold,
                    value,
                    upper_limit: value,
                }
                .on(report)
            },
        );
        for slug in ["cpu-time", "latency", "throughput"] {
            let scale = tc.draw_named(
                "scale",
                gs::sampled_from(vec![
                    Value::Null,
                    json!([]),
                    json!([{ "factor": 0.5, "units": "halves (h/2)" }]),
                    json!([{ "factor": 2, "units": "pairs" }, { "factor": 2000, "units": "Kpairs" }]),
                ]),
            );
            let scale = serde_json::from_value::<Option<Scale>>(scale).unwrap();
            let slug = slug.parse::<MeasureSlug>().unwrap();
            for report_measure in measures_mut(&mut report) {
                if report_measure.measure.slug == slug {
                    report_measure.measure.scale.clone_from(&scale);
                }
            }
            for alert in report.alerts.iter_mut().flatten() {
                if alert.threshold.measure.slug == slug {
                    alert.threshold.measure.scale.clone_from(&scale);
                }
            }
        }
        report
    }

    /// The `n`th of many measures, with one metric.
    fn nth_measure(n: usize, metric: &Value) -> Value {
        let mut report_measure = report_measure("latency", std::slice::from_ref(metric));
        report_measure["measure"]["name"] = format!("Measure {n}").into();
        report_measure["measure"]["slug"] = format!("measure-{n}").into();
        report_measure
    }

    /// `size` results that share one measure, and one more result of `size` other measures.
    pub(crate) fn sparse_report(size: usize) -> ReportComment {
        let checked = metric("value", 1.0, &checked(THRESHOLD_1, "value"));
        let shared = result(0, VARIANT_A, &json!({}), &[nth_measure(0, &checked)]);
        let wide = (1..=size)
            .map(|n| nth_measure(n, &checked))
            .collect::<Vec<_>>();
        let mut results = vec![shared; size];
        results.push(result(0, VARIANT_B, &json!({}), &wide));
        report_comment_for(report(json!([results])))
    }

    /// Reports whose full view is well over the maximum length, each by what makes it long.
    pub(crate) fn long_reports() -> Vec<(&'static str, ReportComment)> {
        let unchecked = metric("value", 1.0, &[]);
        let watched = watched("value", 1.0, THRESHOLD_1);
        let checked = metric("value", 1.0, &checked(THRESHOLD_1, "value"));
        let measures = |count, metric: &Value| {
            let measures = (0..count)
                .map(|n| nth_measure(n, metric))
                .collect::<Vec<_>>();
            report(json!([[result(0, VARIANT_A, &json!({}), &measures)]]))
        };
        let small = |iteration| {
            result(
                iteration,
                VARIANT_A,
                &json!({}),
                &[nth_measure(0, &checked)],
            )
        };
        let without_threshold = result(0, VARIANT_A, &json!({}), &[nth_measure(0, &unchecked)]);
        let mut alerts = report(json!([[small(0)]]));
        for _ in 0..200 {
            alerts = Alert {
                iteration: 0,
                variant: VARIANT_B,
                parameters: json!({}),
                measure: "latency",
                metric: "value",
                threshold: THRESHOLD_2,
                value: 2.0,
                upper_limit: 1.0,
            }
            .on(alerts);
        }
        let checks = vec![boundary(THRESHOLD_1, "t_test", "value", [None; 3]); 2_000];
        let one_metric = report_measure("latency", &[metric("value", 1.0, &checks)]);
        vec![
            ("alerts", report_comment_for(alerts)),
            (
                "measures without a threshold",
                report_comment_for(measures(1_000, &unchecked)),
            ),
            (
                "measures a changepoint model watches",
                report_comment_for(measures(1_000, &watched)),
            ),
            ("columns", report_comment_for(measures(1_000, &checked))),
            (
                "cells of a row",
                report_comment_for(measures(150, &checked)),
            ),
            (
                "rows",
                report_comment_for(report(json!([vec![small(0); 1_000]]))),
            ),
            (
                "rows without a threshold",
                report_comment_for(report(json!([vec![without_threshold; 1_000]]))),
            ),
            (
                "sub-rows",
                report_comment_for(report(json!([[result(
                    0,
                    VARIANT_A,
                    &json!({}),
                    &[one_metric]
                )]]))),
            ),
            (
                "iterations",
                report_comment_for(report(json!(
                    (0..1_000).map(|n| [small(n)]).collect::<Vec<_>>()
                ))),
            ),
            ("empty cells", sparse_report(256)),
        ]
    }

    /// Everything after the alerts table: the benchmark tables.
    fn benchmark_tables(html: &str) -> &str {
        html.split_once("Click to view all benchmark results")
            .unwrap_or_else(|| panic!("no benchmark table: {html}"))
            .1
    }

    fn head(table: &str) -> &str {
        let (_, head) = table.split_once("<thead>").unwrap();
        head.split_once("</thead>").unwrap().0
    }

    fn body_rows(table: &str) -> Vec<&str> {
        let (_, body) = table.split_once("<tbody>").unwrap();
        let (body, _) = body.split_once("</tbody>").unwrap();
        body.split("<tr>").skip(1).collect()
    }

    /// Each result line of the run output, up to its link.
    fn result_lines(human: &str) -> Vec<&str> {
        human
            .lines()
            .filter_map(|line| line.split_once("): http"))
            .map(|(line, _)| line)
            .collect()
    }

    /// A metric that no threshold checked and the changepoint model of `threshold` watches.
    fn watched(name: &str, value: f64, threshold: &str) -> Value {
        let mut metric = metric(name, value, &[]);
        metric["changepoint_thresholds"] = json!([threshold]);
        metric
    }

    const NO_THRESHOLD: &str = "WARNING: No Threshold found!";
    const LATENCY_LINK: &str = r#"<a href="https://bencher.example.com/console/projects/my-project/measures/latency">Latency (nanoseconds (ns))</a>"#;
    const MEMORY_LINK: &str = r#"<a href="https://bencher.example.com/console/projects/my-project/measures/memory">Memory (nanoseconds (ns))</a>"#;

    /// The line for the measures that only a changepoint model watches.
    fn watched_line(measures: &str) -> String {
        format!(
            r#"<blockquote><p>📈 <a href="https://bencher.dev/docs/concepts/changepoints/">Changepoint detection</a> watches {measures}. It runs after the Report, and new changepoints arrive in the project's <a href="{CONSOLE}/alerts/changepoints">Changepoints</a>.</p></blockquote>"#
        )
    }

    fn view_threshold(threshold: &str) -> String {
        format!(
            r#"🚷 <a href="{CONSOLE}/thresholds/{threshold}">view threshold (changepoint model)</a>"#
        )
    }

    /// The list of the measures that the warning names.
    fn missing(html: &str) -> &str {
        let (_, warning) = html.split_once(NO_THRESHOLD).unwrap();
        warning.split_once("</ul>").unwrap().0
    }

    // Kills a warning for a measure that a changepoint model watches, a line for a measure a
    // threshold checks too, a warning lost for a measure neither slot covers, and a cell that names
    // the wrong one of the three.
    #[test]
    fn each_threshold_setup_has_its_own_notice() {
        let html = |latency: Value| {
            report_comment_for(report(json!([[result(
                0,
                VARIANT_A,
                &json!({}),
                &[report_measure("latency", &[latency])]
            )]])))
            .html(false, None)
        };

        let changepoint = html(watched("value", 1.0, THRESHOLD_1));
        assert!(!changepoint.contains(NO_THRESHOLD), "{changepoint}");
        assert!(
            changepoint.contains(&watched_line(LATENCY_LINK)),
            "{changepoint}"
        );
        assert!(
            changepoint.contains(&view_threshold(THRESHOLD_1)),
            "{changepoint}"
        );
        assert!(!changepoint.contains("NO THRESHOLD"), "{changepoint}");

        let percentage = html(metric("value", 1.0, &checked(THRESHOLD_1, "value")));
        let mut both = metric("value", 1.0, &checked(THRESHOLD_1, "value"));
        both["changepoint_thresholds"] = json!([THRESHOLD_1]);
        let both = html(both);
        assert_eq!(both, percentage, "a check says enough");
        assert!(!both.contains(NO_THRESHOLD), "{both}");
        assert!(!both.contains("Changepoint detection"), "{both}");

        let none = html(metric("value", 1.0, &[]));
        assert!(missing(&none).contains(LATENCY_LINK), "{none}");
        assert!(!none.contains("Changepoint detection"), "{none}");
        assert!(none.contains("⚠️ NO THRESHOLD"), "{none}");
    }

    // Kills a warning or a line decided for the whole report instead of for each measure, a measure
    // named in both, and one watched on a single variant that reads as watched on both.
    #[test]
    fn a_mix_of_measures_and_variants_is_told_apart() {
        let results = |latency_b: Value| {
            report(json!([[
                result(
                    0,
                    VARIANT_A,
                    &json!({ "size": 1 }),
                    &[
                        report_measure("latency", &[watched("value", 1.0, THRESHOLD_1)]),
                        report_measure("memory", &[metric("value", 1.0, &[])]),
                        report_measure(
                            "throughput",
                            &[metric("value", 1.0, &checked(THRESHOLD_2, "value"))]
                        ),
                    ]
                ),
                result(
                    0,
                    VARIANT_B,
                    &json!({ "size": 2 }),
                    &[report_measure("latency", &[latency_b])]
                ),
            ]]))
        };
        let measures = report_comment_for(results(watched("value", 2.0, THRESHOLD_1)));
        let html = measures.html(false, None);
        assert!(missing(&html).contains(MEMORY_LINK), "{html}");
        assert!(!missing(&html).contains("Latency"), "{html}");
        assert!(!missing(&html).contains("Throughput"), "{html}");
        assert!(html.contains(&watched_line(LATENCY_LINK)), "{html}");

        let variants = report_comment_for(results(metric("value", 2.0, &[])));
        let html = variants.html(false, None);
        assert!(missing(&html).contains(LATENCY_LINK), "{html}");
        assert!(missing(&html).contains(MEMORY_LINK), "{html}");
        assert!(!html.contains("Changepoint detection"), "{html}");
        let rows = body_rows(benchmark_tables(&html));
        assert!(rows[0].contains(&view_threshold(THRESHOLD_1)), "{html}");
        assert!(!rows[1].contains(&view_threshold(THRESHOLD_1)), "{html}");
        assert!(rows[1].contains("⚠️ NO THRESHOLD"), "{html}");
    }

    // Kills watched measures out of name order.
    #[test]
    fn watched_measures_are_named_in_order() {
        let html = report_comment_for(report(json!([[result(
            0,
            VARIANT_A,
            &json!({}),
            &[
                report_measure("memory", &[watched("value", 1.0, THRESHOLD_2)]),
                report_measure("latency", &[watched("value", 1.0, THRESHOLD_1)]),
            ]
        )]])))
        .html(false, None);
        assert!(
            html.contains(&watched_line(&format!("{LATENCY_LINK}, {MEMORY_LINK}"))),
            "{html}"
        );
    }

    // Kills a table that draws the unwatched `value` of a measure whose `p99` is watched, or that
    // draws a watched metric in place of a checked one.
    #[test]
    fn a_watched_metric_is_drawn_before_the_preferred_one() {
        let html = |metrics: &[Value]| {
            report_comment_for(report(json!([[result(
                0,
                VARIANT_A,
                &json!({}),
                &[report_measure("latency", metrics)]
            )]])))
            .html(false, None)
        };
        let watched_p99 = watched("p99", 2.0, THRESHOLD_1);
        let unchecked = html(&[watched_p99.clone(), metric("value", 1.0, &[])]);
        let table = benchmark_tables(&unchecked);
        assert!(head(table).contains(">Latency: p99</a></th>"), "{table}");
        assert!(!head(table).contains(">Latency</a></th>"), "{table}");
        assert!(table.contains(&view_threshold(THRESHOLD_1)), "{table}");
        assert!(!table.contains("NO THRESHOLD"), "{table}");

        let checked = html(&[
            watched_p99,
            metric("value", 1.0, &checked(THRESHOLD_2, "value")),
        ]);
        let table = benchmark_tables(&checked);
        assert!(head(table).contains(">Latency</a></th>"), "{table}");
        assert!(!head(table).contains(">Latency: p99</a></th>"), "{table}");
    }

    // Kills a truncated comment that drops the line or keeps its measures, a line that ignores
    // `--ci-only-thresholds`, and a changepoint model that counts as a check of the report.
    #[test]
    fn the_watched_line_truncates_and_follows_only_thresholds() {
        let comment = report_comment_for(report(json!([[result(
            0,
            VARIANT_A,
            &json!({}),
            &[report_measure(
                "latency",
                &[watched("value", 1.0, THRESHOLD_1)]
            )]
        )]])));
        let truncated = comment.html_with_max_length(false, None, 0);
        assert!(
            truncated.contains(&watched_line("results in this Report")),
            "{truncated}"
        );
        assert!(!truncated.contains(NO_THRESHOLD), "{truncated}");
        assert!(!comment.has_threshold());
        let only_thresholds = comment.html(true, None);
        assert!(
            !only_thresholds.contains("Changepoint detection"),
            "{only_thresholds}"
        );
    }

    fn checked(uuid: &str, metric: &str) -> Vec<Value> {
        vec![boundary(uuid, "t_test", metric, [None, None, None])]
    }

    const MEMORY_GROUPS: [&str; 4] = [
        ">Memory</a></th>",
        ">Memory: median</a></th>",
        ">Memory: mean</a></th>",
        ">Memory: p99</a></th>",
    ];

    /// Measures checked on no metric, on some, and on `value` among others, over two
    /// iterations that check different metrics of `memory`.
    fn default_metrics_comment() -> ReportComment {
        report_comment_for(report(json!([
            [result(
                0,
                VARIANT_A,
                &json!({}),
                &[
                    report_measure(
                        "allocated",
                        &[metric("max", 1.0, &[]), metric("min", 2.0, &[])]
                    ),
                    report_measure(
                        "cpu-time",
                        &[metric("mean", 1.0, &[]), metric("window_mean", 2.0, &[])]
                    ),
                    report_measure(
                        "cycles",
                        &[
                            metric("lower_value", 1.0, &[]),
                            metric("upper_value", 3.0, &[]),
                            metric("value", 2.0, &[]),
                        ]
                    ),
                    report_measure(
                        "instructions",
                        &[
                            metric("median", 5.0, &checked(THRESHOLD_1, "median")),
                            metric("value", 4.0, &[]),
                        ]
                    ),
                    report_measure(
                        "latency",
                        &[
                            metric("mean", 1.0, &[]),
                            metric("median", 2.0, &[]),
                            metric("std_dev", 3.0, &[]),
                        ]
                    ),
                    report_measure(
                        "memory",
                        &[
                            metric("lower_value", 1.0, &[]),
                            metric("mean", 2.0, &[]),
                            metric("median", 3.0, &checked(THRESHOLD_2, "median")),
                            metric("p99", 4.0, &[]),
                            metric("value", 5.0, &checked(THRESHOLD_3, "value")),
                        ]
                    ),
                    report_measure(
                        "throughput",
                        &[
                            metric("window_max", 1.0, &[]),
                            metric("window_mean", 2.0, &[]),
                            metric("window_min", 3.0, &[]),
                        ]
                    ),
                ]
            )],
            [result(
                1,
                VARIANT_A,
                &json!({}),
                &[report_measure(
                    "memory",
                    &[
                        metric(
                            "mean",
                            2.0,
                            &checked("40000000-0000-0000-0000-000000000000", "mean")
                        ),
                        metric("median", 3.0, &[]),
                        metric(
                            "p99",
                            4.0,
                            &checked("50000000-0000-0000-0000-000000000000", "p99")
                        ),
                        metric("value", 5.0, &[]),
                    ]
                ),]
            )],
        ])))
    }

    // Kills default metrics that ignore the thresholds, take them from one iteration, or add
    // an unchecked `value`; a fallback out of the `value`, `median`, `mean`, `window_mean`, then
    // name order, which lands on `lower_value` for a version 0 measure, on `window_max` for a
    // windowed rate, or on `window_mean` beside a run's `mean`; and checked metrics in name order.
    #[test]
    fn default_metrics_are_the_checked_ones_else_one_by_preference() {
        let comment = default_metrics_comment();

        let human = comment.human();
        assert_eq!(
            result_lines(&human),
            [
                "- bench (Allocated: max",
                "- bench (CPU Time: mean",
                "- bench (Cycles",
                "- bench (Instructions: median",
                "- bench (Latency: median",
                "- bench (Memory: value, median, mean, p99",
                "- bench (Throughput: window_mean",
                "- bench (Memory: value, median, mean, p99",
            ],
            "{human}"
        );

        // The first iteration's table draws the metrics only the second one checked.
        let html = comment.html(false, None);
        let (first, _) = benchmark_tables(&html).split_once("</table>").unwrap();
        let found = MEMORY_GROUPS.map(|group| {
            first
                .find(group)
                .unwrap_or_else(|| panic!("{group}: {first}"))
        });
        assert!(found.is_sorted(), "{first}");
        for group in [
            ">Allocated: max</a>",
            ">CPU Time: mean</a>",
            ">Cycles</a>",
            ">Throughput: window_mean</a>",
        ] {
            assert!(first.contains(group), "{group}: {first}");
        }
    }

    // Kills a `--ci-only-thresholds` table that draws a default metric its own iteration did
    // not check.
    #[test]
    fn only_thresholds_draws_what_each_iteration_checked() {
        let groups = MEMORY_GROUPS;
        let html = default_metrics_comment().html(true, None);
        let (first, second) = benchmark_tables(&html).split_once("</table>").unwrap();
        assert_eq!(first.matches("</a></th>").count(), 3, "{first}");
        for group in [">Instructions: median</a>", groups[0], groups[1]] {
            assert!(first.contains(group), "{group}: {first}");
        }
        assert_eq!(second.matches("</a></th>").count(), 2, "{second}");
        for group in [groups[2], groups[3]] {
            assert!(second.contains(group), "{group}: {second}");
        }
    }

    // Kills a column group per measure rather than per checked metric, groups in name order
    // rather than `value`, `median`, `mean`, then name, one unit scale per measure, a group for
    // an unchecked metric beside checked ones, a header that names no metric, and a result
    // that lacks a group's metric drawing anything in that group or skipping its lower
    // boundary cell.
    #[test]
    fn each_checked_metric_is_a_column_group_with_its_own_scale() {
        let limits = |uuid, test, metric, baseline| {
            vec![boundary(
                uuid,
                test,
                metric,
                [Some(baseline), None, Some(3000.0)],
            )]
        };
        let report = report(json!([[
            result(
                0,
                VARIANT_A,
                &json!({}),
                &[report_measure(
                    "latency",
                    &[
                        metric(
                            "mean",
                            2500.0,
                            &limits(THRESHOLD_1, "t_test", "mean", 2000.0)
                        ),
                        metric(
                            "median",
                            2400.0,
                            &limits(THRESHOLD_2, "z_score", "median", 2000.0)
                        ),
                        metric("p99", 4000.0, &[]),
                        metric(
                            "std_dev",
                            120.0,
                            &[boundary(
                                THRESHOLD_3,
                                "static",
                                "std_dev",
                                [Some(100.0), Some(50.0), Some(200.0)]
                            )],
                        ),
                    ]
                )]
            ),
            result(
                0,
                VARIANT_B,
                &json!({}),
                &[report_measure(
                    "latency",
                    &[
                        metric(
                            "mean",
                            2600.0,
                            &limits(THRESHOLD_1, "t_test", "mean", 2000.0)
                        ),
                        metric(
                            "median",
                            2500.0,
                            &limits(THRESHOLD_2, "z_score", "median", 2000.0)
                        ),
                        metric("p99", 4100.0, &[]),
                    ]
                )]
            ),
        ]]));
        let html = report_comment_for(report).html(false, None);
        let table = benchmark_tables(&html);

        let micros = "<th>Result<br />microseconds (µs)</th><th>Change</th><th>Δ</th><th>Upper Boundary<br />microseconds (µs)<br />(Limit %)</th>";
        let nanos = "<th>Result<br />nanoseconds (ns)</th><th>Change</th><th>Δ</th><th>Lower Boundary<br />nanoseconds (ns)<br />(Limit %)</th><th>Upper Boundary<br />nanoseconds (ns)<br />(Limit %)</th>";
        let latency = format!("{CONSOLE}/measures/latency");
        assert_eq!(
            head(table),
            format!(
                r#"<tr><th>Benchmark</th><th><a href="{latency}">Latency: median</a></th>{micros}<th><a href="{latency}">Latency: mean</a></th>{micros}<th><a href="{latency}">Latency: std_dev</a></th>{nanos}</tr>"#
            )
        );

        let rows = body_rows(table);
        assert_eq!(rows.len(), 2, "{table}");
        assert!(
            rows[0].contains(&format!(r#"<td align="right"><code>2.40 µs</code></td><td><img src="{BAR}?v=1&c=20&u=50" width="120" height="20" alt="Δ +20.00%, upper limit +50.00%" /></td><td align="right"><details><summary><code>+20.00%</code></summary>Baseline: <code>2.00 µs</code></details></td><td align="right"><code>3.00 µs</code><br /><code>(80.00%)</code></td>"#)),
            "{}",
            rows[0]
        );
        assert!(
            rows[0].ends_with(&format!(r#"<td align="right"><code>120.00 ns</code></td><td><img src="{BAR}?v=1&c=20&l=-50&u=100" width="120" height="20" alt="Δ +20.00%, lower limit -50.00%, upper limit +100.00%" /></td><td align="right"><details><summary><code>+20.00%</code></summary>Baseline: <code>100.00 ns</code></details></td><td align="right"><code>50.00 ns</code><br /><code>(41.67%)</code></td><td align="right"><code>200.00 ns</code><br /><code>(60.00%)</code></td></tr>"#)),
            "{}",
            rows[0]
        );
        assert!(
            rows[1].ends_with(
                r#"<td align="right"><code>3.00 µs</code><br /><code>(86.67%)</code></td><td></td><td></td><td></td><td></td><td></td><td></td></tr>"#
            ),
            "{}",
            rows[1]
        );
    }

    // Kills a row without its variant's parameters, parameters in other than the console's
    // `key=value` form (a bare string, `""` for an empty one, JavaScript's number spelling),
    // pairs out of key order or sharing one `<code>`, parameters that reach the HTML unescaped,
    // and a parameters line on a variant that has none.
    #[test]
    fn each_variant_is_a_row_named_by_its_parameters() {
        let latency = || [report_measure("latency", &[metric("value", 1.0, &[])])];
        let report = report(json!([[
            result(
                0,
                VARIANT_A,
                &json!({"order": "random", "length": 1024}),
                &latency()
            ),
            result(0, VARIANT_B, &json!({"tag": "a<b&c"}), &latency()),
            result(0, VARIANT_C, &json!({}), &latency()),
            result(
                0,
                "77777777-7777-7777-7777-77777777777d",
                &json!({"warm": true, "empty": "", "big": 1e21}),
                &latency()
            ),
        ]]));
        let html = report_comment_for(report).html(false, None);
        let rows = body_rows(benchmark_tables(&html));
        let bench = format!(r#"<td><a href="{CONSOLE}/benchmarks/bench">bench</a>"#);
        assert_eq!(rows.len(), 4, "{html}");
        for (row, parameters) in rows.iter().zip([
            "<br /><code>length=1024</code> <code>order=random</code></td>",
            "<br /><code>tag=a&lt;b&amp;c</code></td>",
            "</td>",
            "<br /><code>big=1e+21</code> <code>empty=&quot;&quot;</code> <code>warm=true</code></td>",
        ]) {
            assert!(
                row.starts_with(&format!("{bench}{parameters}<td>📈")),
                "{row}"
            );
        }
    }

    /// Two variants, each with CPU Time checked by one threshold and `Latency: median` checked
    /// by two on the first variant and one on the second, and an alert from the second
    /// threshold on the first variant.
    fn two_thresholds_report() -> JsonReport {
        let cpu_time = |value| {
            report_measure(
                "cpu-time",
                &[metric(
                    "value",
                    value,
                    &[boundary(
                        THRESHOLD_1,
                        "t_test",
                        "value",
                        [Some(80.0), None, Some(120.0)],
                    )],
                )],
            )
        };
        let static_median = boundary(
            THRESHOLD_2,
            "static",
            "median",
            [Some(40.0), Some(30.0), Some(60.0)],
        );
        let percentage_median = boundary(
            THRESHOLD_3,
            "percentage",
            "median",
            [Some(45.0), None, Some(55.0)],
        );
        let report = report(json!([[
            result(
                0,
                VARIANT_A,
                &json!({"size": 64}),
                &[
                    cpu_time(100.0),
                    report_measure(
                        "latency",
                        &[metric(
                            "median",
                            58.0,
                            &[static_median.clone(), percentage_median],
                        )]
                    ),
                ]
            ),
            result(
                0,
                VARIANT_B,
                &json!({}),
                &[
                    cpu_time(90.0),
                    report_measure("latency", &[metric("median", 45.0, &[static_median])]),
                ]
            ),
        ]]));
        Alert {
            iteration: 0,
            variant: VARIANT_A,
            parameters: json!({"size": 64}),
            measure: "latency",
            metric: "median",
            threshold: THRESHOLD_3,
            value: 58.0,
            upper_limit: 55.0,
        }
        .on(report)
    }

    // Kills one threshold per cell, a sub-row count taken from the first group rather than the
    // busiest, a benchmark cell that does not span its sub-rows or repeats in one, a later
    // sub-row that repeats a group with fewer thresholds, a sub-row without its threshold's
    // test, a test on a variant with one threshold per group, and an alert drawn on another
    // threshold's sub-row.
    #[test]
    fn two_thresholds_on_one_metric_give_the_variant_a_sub_row_each() {
        let html = report_comment_for(two_thresholds_report()).html(false, None);
        let table = benchmark_tables(&html);
        let rows = body_rows(table);
        assert_eq!(rows.len(), 3, "{table}");
        let threshold = |uuid: &str, label: &str| {
            format!(r#"<a href="{CONSOLE}/thresholds/{uuid}">view threshold{label}</a>"#)
        };

        let bench = format!(r#"<a href="{CONSOLE}/benchmarks/bench">bench</a>"#);
        assert!(
            rows[0].starts_with(&format!(
                r#"<td rowspan="2">{bench}<br /><code>size=64</code></td><td>📈"#
            )),
            "{}",
            rows[0]
        );
        assert!(
            rows[0].contains(&threshold(THRESHOLD_1, " (t_test)")),
            "{}",
            rows[0]
        );
        assert!(
            rows[0].contains(&threshold(THRESHOLD_2, " (static)")),
            "{}",
            rows[0]
        );
        assert!(
            rows[0].ends_with(&format!(r#"<td align="right"><code>58.00 ns</code></td><td><img src="{BAR}?v=1&c=45&l=-25&u=50" width="120" height="20" alt="Δ +45.00%, lower limit -25.00%, upper limit +50.00%" /></td><td align="right"><details><summary><code>+45.00%</code></summary>Baseline: <code>40.00 ns</code></details></td><td align="right"><code>30.00 ns</code><br /><code>(51.72%)</code></td><td align="right"><code>60.00 ns</code><br /><code>(96.67%)</code></td></tr>"#)),
            "{}",
            rows[0]
        );
        assert!(!rows[0].contains("<b>"), "{}", rows[0]);

        assert!(
            rows[1].starts_with("<td></td><td></td><td></td><td></td><td></td><td>📈"),
            "the second sub-row has no benchmark cell and an empty CPU Time group: {}",
            rows[1]
        );
        assert!(
            rows[1].contains(&threshold(THRESHOLD_3, " (percentage)")),
            "{}",
            rows[1]
        );
        assert!(
            rows[1].contains(&format!(r#"<a href="{CONSOLE}/alerts/{ALERT}">"#)),
            "{}",
            rows[1]
        );
        assert!(
            rows[1].ends_with(&format!(r#"<td align="right"><b><code>58.00 ns</code></b></td><td><img src="{BAR}?v=1&c=29&u=22&a=1" width="120" height="20" alt="Δ +28.89%, upper limit +22.22%" /></td><td align="right"><b><details><summary><code>+28.89%</code></summary>Baseline: <code>45.00 ns</code></details></b></td><td></td><td align="right"><b><code>55.00 ns</code><br /><code>(105.45%)</code></b></td></tr>"#)),
            "{}",
            rows[1]
        );

        assert!(
            rows[2].starts_with(&format!("<td>{bench}</td><td>📈")),
            "{}",
            rows[2]
        );
        assert_eq!(
            rows[2].matches(">view threshold</a>").count(),
            2,
            "{}",
            rows[2]
        );
        assert_eq!(table.matches("/alerts/").count(), 1, "{table}");
    }

    // Kills an alert matched by benchmark and threshold alone, which draws it on every
    // iteration and every variant the threshold checked.
    #[test]
    fn an_alert_lands_on_its_own_iteration_and_variant() {
        // A `value` row its bare threshold checked, with the deprecated fields the API fills for
        // it, so a table that reads either shape draws the group and only the match differs.
        let latency = |value: f64| {
            let check = boundary(
                THRESHOLD_1,
                "t_test",
                "value",
                [Some(10.0), None, Some(20.0)],
            );
            json!({
                "measure": measure("latency"),
                "metrics": [metric("value", value, std::slice::from_ref(&check))],
                "metric": {
                    "uuid": "99999999-9999-9999-9999-999999999999",
                    "value": value,
                    "lower_value": null,
                    "upper_value": null,
                },
                "threshold": check["threshold"],
                "boundary": check["boundary"],
            })
        };
        let iteration = |n: u32| {
            json!([
                result(n, VARIANT_A, &json!({"size": 1}), &[latency(11.0)]),
                result(n, VARIANT_B, &json!({"size": 2}), &[latency(30.0)]),
            ])
        };
        let report = Alert {
            iteration: 1,
            variant: VARIANT_B,
            parameters: json!({"size": 2}),
            measure: "latency",
            metric: "value",
            threshold: THRESHOLD_1,
            value: 30.0,
            upper_limit: 20.0,
        }
        .on(report(json!([iteration(0), iteration(1)])));
        let html = report_comment_for(report).html(false, None);
        let tables = benchmark_tables(&html)
            .split("<table>")
            .skip(1)
            .collect::<Vec<_>>();
        assert_eq!(tables.len(), 2, "{html}");
        assert!(!tables[0].contains("/alerts/"), "{}", tables[0]);
        let rows = body_rows(tables[1]);
        assert!(!rows[0].contains("/alerts/"), "{}", rows[0]);
        assert_eq!(rows[1].matches("/alerts/").count(), 1, "{}", rows[1]);
        assert!(
            rows[1].contains("<b><code>30.00 ns</code></b>"),
            "{}",
            rows[1]
        );
    }

    // Kills an alerts table or alert line that names neither the metric nor the variant, so two
    // alerts on one benchmark read the same, and one that names `value`.
    #[test]
    fn alerts_name_their_metric_and_variant() {
        let report = report(json!([[result(
            0,
            VARIANT_A,
            &json!({"size": 64}),
            &[
                report_measure("cpu-time", &[metric("value", 50.0, &[])]),
                report_measure("latency", &[metric("median", 50.0, &[])]),
            ]
        )]]));
        let alert = |measure, metric, threshold| Alert {
            iteration: 0,
            variant: VARIANT_A,
            parameters: json!({"size": 64}),
            measure,
            metric,
            threshold,
            value: 50.0,
            upper_limit: 20.0,
        };
        let report = alert("latency", "median", THRESHOLD_1).on(report);
        let report = alert("cpu-time", "value", THRESHOLD_2).on(report);
        let comment = report_comment_for(report);

        let html = comment.html(false, None);
        let (alerts, _) = html
            .split_once("Click to view all benchmark results")
            .unwrap();
        let bench = format!(
            r#"<td><a href="{CONSOLE}/benchmarks/bench">bench</a><br /><code>size=64</code></td>"#
        );
        for (measure, name) in [("latency", "Latency: median"), ("cpu-time", "CPU Time")] {
            let cells = format!(
                r#"{bench}<td><a href="{CONSOLE}/measures/{measure}">{name}<br />nanoseconds (ns)</a></td>"#
            );
            assert!(alerts.contains(&cells), "{cells}: {alerts}");
        }

        let human = comment.human();
        let (_, lines) = human.split_once("View alerts:").unwrap();
        assert_eq!(
            result_lines(lines),
            [
                "- bench size=64 (Latency: median",
                "- bench size=64 (CPU Time",
            ],
            "{human}"
        );
    }

    // Kills a `--ci-only-thresholds` table that needs a limit, which posts an empty table on
    // a threshold's first runs at either version, and a gate that reads otherwise than the table.
    #[test]
    fn only_thresholds_draws_a_threshold_before_its_limits() {
        for (metric_name, header) in [("median", "Latency: median"), ("value", "Latency")] {
            let report = report(json!([[result(
                0,
                VARIANT_A,
                &json!({}),
                &[
                    report_measure("cpu-time", &[metric("mean", 7.0, &[])]),
                    report_measure(
                        "latency",
                        &[metric(
                            metric_name,
                            12.0,
                            &checked(THRESHOLD_1, metric_name),
                        )]
                    ),
                ]
            )]]));
            let comment = report_comment_for(report);
            assert!(comment.has_threshold(), "{metric_name}");
            let html = comment.html(true, None);
            let table = benchmark_tables(&html);
            assert_eq!(
                head(table),
                format!(
                    r#"<tr><th>Benchmark</th><th><a href="{CONSOLE}/measures/latency">{header}</a></th><th>nanoseconds (ns)</th></tr>"#
                ),
                "{html}"
            );
            let threshold =
                format!(r#"<a href="{CONSOLE}/thresholds/{THRESHOLD_1}">view threshold</a>"#);
            assert!(
                body_rows(table)[0].ends_with(&format!(
                    r#"{threshold}</td><td align="right"><code>12.00 ns</code></td></tr>"#
                )),
                "{table}"
            );
        }
    }

    // Kills a run output line without its variant or its default metrics, one that names
    // `value`, and pairs out of key order or joined by other than a space.
    #[test]
    fn run_output_names_the_variant_and_the_default_metrics() {
        let report = report(json!([[
            result(
                0,
                VARIANT_A,
                &json!({"size": 64, "mode": "fast"}),
                &[
                    report_measure("cpu-time", &[metric("value", 1.0, &[])]),
                    report_measure(
                        "latency",
                        &[
                            metric("mean", 2.0, &checked(THRESHOLD_1, "mean")),
                            metric("median", 3.0, &checked(THRESHOLD_2, "median")),
                            metric("std_dev", 1.0, &[]),
                        ]
                    ),
                ]
            ),
            result(
                0,
                VARIANT_B,
                &json!({}),
                &[report_measure(
                    "latency",
                    &[metric("mean", 2.0, &[]), metric("median", 3.0, &[]),]
                )]
            ),
        ]]));
        let human = report_comment_for(report).human();
        assert_eq!(
            result_lines(&human),
            [
                "- bench mode=fast size=64 (CPU Time",
                "- bench mode=fast size=64 (Latency: median, mean",
                "- bench (Latency: median, mean",
            ],
            "{human}"
        );
    }

    // Kills an interval name that wins the default over a bare statistic (criterion's
    // `--verbose` names, where `mean_ci_lower` comes first by name), a rule that misses an
    // interval with a level, one that takes any `ci` in a name or a leading `ci` for an interval,
    // a measure of interval names alone that loses its default, and checked interval names drawn
    // first.
    #[test]
    fn an_interval_name_never_wins_the_default_over_a_bare_statistic() {
        let metrics = |names: &[&str]| -> Vec<Value> {
            names.iter().map(|name| metric(name, 1.0, &[])).collect()
        };
        let report = report(json!([[result(
            0,
            VARIANT_A,
            &json!({}),
            &[
                report_measure(
                    "latency",
                    &metrics(&[
                        "mean_ci_lower",
                        "mean_ci_upper",
                        "median_ci_lower",
                        "median_ci_upper",
                        "slope_ci_lower",
                        "slope_ci_upper",
                        "std_dev_ci_lower",
                        "std_dev_ci_upper",
                        "typical",
                        "typical_ci_lower",
                        "typical_ci_upper",
                    ])
                ),
                report_measure("throughput", &metrics(&["mean_ci95_upper", "p99"])),
                report_measure("cycles", &metrics(&["mean_ci99_9_margin", "zeta"])),
                report_measure("memory", &metrics(&["b_cinema", "c"])),
                report_measure(
                    "allocated",
                    &metrics(&["typical_ci_upper", "typical_ci_lower"])
                ),
                report_measure(
                    "instructions",
                    &[
                        metric(
                            "typical_ci_upper",
                            2.0,
                            &checked(THRESHOLD_1, "typical_ci_upper")
                        ),
                        metric("typical", 1.0, &checked(THRESHOLD_2, "typical")),
                    ]
                ),
                report_measure("cpu-time", &metrics(&["ci95_upper", "d"])),
            ]
        )]]));
        let human = report_comment_for(report).human();
        assert_eq!(
            result_lines(&human),
            [
                "- bench (Latency: typical",
                "- bench (Throughput: p99",
                "- bench (Cycles: zeta",
                "- bench (Memory: b_cinema",
                "- bench (Allocated: typical_ci_lower",
                "- bench (Instructions: typical, typical_ci_upper",
                "- bench (CPU Time: ci95_upper",
            ],
            "{human}"
        );
    }

    /// One latency result checked by one threshold, `[baseline, lower limit, upper limit]`.
    fn one_result(value: f64, limits: [Option<f64>; 3]) -> JsonReport {
        report(json!([[result(
            0,
            VARIANT_A,
            &json!({}),
            &[report_measure(
                "latency",
                &[metric(
                    "value",
                    value,
                    &[boundary(THRESHOLD_1, "t_test", "value", limits)]
                )]
            )]
        )]]))
    }

    /// The units a column of one value and its limits prints in, then the value and each limit.
    fn column_in(units: &str, value: f64, lower: Option<f64>, upper: Option<f64>) -> String {
        let mut report = one_result(value, [None, lower, upper]);
        for report_measure in measures_mut(&mut report) {
            report_measure.measure.units = units.parse().unwrap();
        }
        printed_column(report)
    }

    /// Every measure of the report's results.
    fn measures_mut(report: &mut JsonReport) -> impl Iterator<Item = &mut JsonReportMeasure> {
        report
            .results
            .iter_mut()
            .flatten()
            .flatten()
            .flat_map(|result| &mut result.measures)
    }

    /// The units in the header of the report's one column, then each row's result and limits.
    fn printed_column(report: JsonReport) -> String {
        let html = report_comment_for(report).html(false, None);
        let table = benchmark_tables(&html);
        let header = head(table).split("<th>").nth(3).unwrap();
        let (header, _) = header.split_once("</th>").unwrap();
        let cells = body_rows(table)
            .into_iter()
            .flat_map(|row| row.split("<code>").skip(1))
            .map(|cell| cell.split_once("</code>").unwrap().0)
            .filter(|cell| !cell.starts_with('('));
        std::iter::once(header.trim_start_matches("Result<br />"))
            .chain(cells)
            .collect::<Vec<_>>()
            .join(" | ")
    }

    // Kills a scale that changes how a comment prints times or bytes, but for a column of seconds
    // that is wholly under 1.
    #[test]
    fn times_and_bytes_print_as_they_did_before_scales() {
        for line in include_str!("column.tsv").lines() {
            let cells = line.split('\t').collect::<Vec<_>>();
            let [units, value, lower, upper, printed] = cells[..] else {
                panic!("not a column: {line}")
            };
            assert_eq!(
                column_in(
                    units,
                    value.parse().unwrap(),
                    lower.parse().ok(),
                    upper.parse().ok()
                ),
                printed,
                "{line}"
            );
        }
    }

    // Kills a comment that prints in the default of the units where the measure has steps of its
    // own or none, that prints a measure of an older server in none, or that names the units of
    // its alerts table by another rule than those of its results.
    #[test]
    fn values_print_in_the_steps_of_their_measure() {
        let bytes = json!([
            { "factor": 8, "units": "bytes / second (B/s)" },
            { "factor": 8000, "units": "kilobytes / second (KB/s)" },
        ]);
        for (units, scale, value, printed) in [
            (
                "bytes / second (B/s)",
                None,
                5_242_880_000.0,
                "gigabytes / second (GB/s) | 5.24 GB/s | 10.49 GB/s",
            ),
            (
                "bytes / second (B/s)",
                Some(json!([])),
                5_242_880_000.0,
                "bytes / second (B/s) x 1e9 | 5.24 B/s x 1e9 | 10.49 B/s x 1e9",
            ),
            (
                "bits / second (b/s)",
                Some(bytes.clone()),
                80_000.0,
                "kilobytes / second (KB/s) | 10.00 KB/s | 20.00 KB/s",
            ),
            (
                "bits / second (b/s)",
                Some(bytes),
                4.0,
                "bits / second (b/s) | 4.00 b/s | 8.00 b/s",
            ),
            (
                "seconds (s)",
                None,
                0.003,
                "milliseconds (ms) | 3.00 ms | 6.00 ms",
            ),
            (
                "ops/sec",
                Some(json!([{ "factor": 1000, "units": "Kops/sec" }])),
                2_500.0,
                "Kops/sec | 2.50 Kops/sec | 5.00 Kops/sec",
            ),
            (
                "ops/sec",
                None,
                2_500.0,
                "ops/sec x 1e3 | 2.50 x 1e3 | 5.00 x 1e3",
            ),
        ] {
            let mut report = Alert {
                iteration: 0,
                variant: VARIANT_A,
                parameters: json!({}),
                measure: "latency",
                metric: "value",
                threshold: THRESHOLD_2,
                value,
                upper_limit: value * 2.0,
            }
            .on(one_result(value, [None, None, Some(value * 2.0)]));
            let scale = scale.map(|scale| serde_json::from_value::<Scale>(scale).unwrap());
            for report_measure in measures_mut(&mut report) {
                report_measure.measure.units = units.parse().unwrap();
                report_measure.measure.scale.clone_from(&scale);
            }
            for alert in report.alerts.iter_mut().flatten() {
                alert.threshold.measure.units = units.parse().unwrap();
                alert.threshold.measure.scale.clone_from(&scale);
            }
            assert_alert_prints(report.clone(), printed);
            assert_eq!(printed_column(report), printed);
        }
    }

    /// The alerts table names the units, then holds the value and the limit in bold.
    fn assert_alert_prints(report: JsonReport, printed: &str) {
        let html = report_comment_for(report).html(false, None);
        let (alerts, _) = html
            .split_once("Click to view all benchmark results")
            .unwrap();
        let mut texts = printed.split(" | ");
        let header = texts.next().unwrap();
        assert!(
            alerts.contains(&format!("<br />{header}</a>")),
            "{header}: {alerts}"
        );
        for text in texts {
            assert!(
                alerts.contains(&format!("<b>{text}<br />")),
                "{text}: {alerts}"
            );
        }
    }

    // Kills a column that takes its step from one of its rows alone.
    #[test]
    fn every_row_of_a_column_prints_in_one_step() {
        for (values, printed) in [
            ([0.003, 100.0], "seconds (s) | 0.00 s | 100.00 s"),
            ([100.0, 0.003], "seconds (s) | 100.00 s | 0.00 s"),
            ([0.000_05, 0.003], "milliseconds (ms) | 0.05 ms | 3.00 ms"),
            ([0.003, 0.000_05], "milliseconds (ms) | 3.00 ms | 0.05 ms"),
        ] {
            let rows = [VARIANT_A, VARIANT_B]
                .into_iter()
                .zip(values)
                .map(|(variant, value)| {
                    result(
                        0,
                        variant,
                        &json!({}),
                        &[report_measure("latency", &[metric("value", value, &[])])],
                    )
                })
                .collect::<Vec<_>>();
            let mut report = report(json!([rows]));
            for report_measure in measures_mut(&mut report) {
                report_measure.measure.units = "seconds (s)".parse().unwrap();
            }
            assert_eq!(printed_column(report), printed);
        }
    }

    // Kills an alert that takes its step from its value alone, or that leaves out the limit of
    // either side.
    #[test]
    fn an_alert_prints_in_one_step_with_its_limit() {
        for (value, side, limit, printed) in [
            (
                0.5,
                BoundaryLimit::Lower,
                100.0,
                "seconds (s) | 0.50 s | 100.00 s",
            ),
            (
                100.0,
                BoundaryLimit::Upper,
                0.5,
                "seconds (s) | 100.00 s | 0.50 s",
            ),
        ] {
            let mut report = Alert {
                iteration: 0,
                variant: VARIANT_A,
                parameters: json!({}),
                measure: "latency",
                metric: "value",
                threshold: THRESHOLD_1,
                value,
                upper_limit: limit,
            }
            .on(one_result(value, [None; 3]));
            for alert in report.alerts.iter_mut().flatten() {
                alert.threshold.measure.units = "seconds (s)".parse().unwrap();
                alert.limit = side;
                if side == BoundaryLimit::Lower {
                    alert.boundary.lower_limit = alert.boundary.upper_limit.take();
                }
            }
            assert_alert_prints(report, printed);
        }
    }

    // Kills a comment that leaves a measure's direction out of its bar, an alt text that does not
    // say whether the change is better or worse, and one that names a side for no change.
    #[test]
    fn a_measure_with_a_direction_colors_its_bar_and_names_its_side() {
        use bencher_json::MeasureBetter::{Higher, Lower};

        for (better, key, rise, fall) in [
            (Lower, 'l', " worse", " better"),
            (Higher, 'h', " better", " worse"),
        ] {
            for (value, c, delta, side) in [
                (102.0, "2", "+2.00%", rise),
                (98.0, "-2", "-2.00%", fall),
                (100.0, "0", "0.00%", ""),
            ] {
                let mut report = one_result(value, [Some(100.0), None, Some(105.0)]);
                for result in report.results.iter_mut().flatten().flatten() {
                    for report_measure in &mut result.measures {
                        report_measure.measure.better = Some(better);
                    }
                }
                let html = report_comment_for(report).html(false, None);
                let row = body_rows(benchmark_tables(&html))[0];
                let img = format!(
                    r#"<td><img src="{BAR}?v=1&c={c}&u=5&d={key}" width="120" height="20" alt="Δ {delta}{side}, upper limit +5.00%" /></td>"#
                );
                assert!(row.contains(&img), "{img}: {row}");
            }
        }
    }

    // Kills a bar whose threshold has no limit yet that draws a tick or drops its cell, and an
    // alt text that leaves out that there is no limit.
    #[test]
    fn a_baseline_without_a_limit_draws_a_bar_without_one() {
        let html =
            report_comment_for(one_result(102.0, [Some(100.0), None, None])).html(false, None);
        let table = benchmark_tables(&html);
        assert!(
            head(table)
                .ends_with("<th>Result<br />nanoseconds (ns)</th><th>Change</th><th>Δ</th></tr>"),
            "{table}"
        );
        assert!(
            body_rows(table)[0].ends_with(&format!(
                r#"<td><img src="{BAR}?v=1&c=2" width="120" height="20" alt="Δ +2.00%, no limit" /></td><td align="right"><details><summary><code>+2.00%</code></summary>Baseline: <code>100.00 ns</code></details></td></tr>"#
            )),
            "{table}"
        );
    }

    // Kills a Δ and an alt text that divide by the signed baseline, which give a rise from a
    // negative baseline the sign of a drop while its bar points the way it rose.
    #[test]
    fn a_rise_from_a_negative_baseline_is_a_rise_in_every_cell() {
        let html = report_comment_for(one_result(-90.0, [Some(-100.0), None, Some(-80.0)]))
            .html(false, None);
        let row = body_rows(benchmark_tables(&html))[0];
        assert!(
            row.contains(&format!(
                r#"<td><img src="{BAR}?v=1&c=10&u=20" width="120" height="20" alt="Δ +10.00%, upper limit +20.00%" /></td>"#
            )),
            "{row}"
        );
        assert!(
            row.contains("<details><summary><code>+10.00%</code></summary>"),
            "{row}"
        );
    }

    // Kills a limit cell that divides one negative value by another, which reads a value within
    // its limit as past it, and one that reads a positive series other than as before.
    #[test]
    fn a_limit_cell_reads_a_negative_series_the_way_the_delta_does() {
        for (value, limits, lower, upper) in [
            (
                -90.0,
                [Some(-100.0), Some(-95.0), Some(-80.0)],
                "94.44",
                "87.50",
            ),
            (
                -96.0,
                [Some(-100.0), Some(-95.0), Some(-97.0)],
                "101.04",
                "101.03",
            ),
            (
                102.0,
                [Some(100.0), Some(95.0), Some(105.0)],
                "93.14",
                "97.14",
            ),
        ] {
            let html = report_comment_for(one_result(value, limits)).html(false, None);
            let row = body_rows(benchmark_tables(&html))[0];
            for percent in [lower, upper] {
                assert!(
                    row.contains(&format!("<code>({percent}%)</code>")),
                    "{percent}: {row}"
                );
            }
        }
    }

    // Kills a bar that compares the value with its limit again, which draws within the limit a
    // value the alert found past it by less than a percent can tell.
    #[test]
    fn an_alert_within_float_precision_of_its_limit_draws_its_bar_red() {
        let value = 22.990_000_000_000_002;
        let report = Alert {
            iteration: 0,
            variant: VARIANT_A,
            parameters: json!({}),
            measure: "latency",
            metric: "value",
            threshold: THRESHOLD_1,
            value,
            upper_limit: 22.99,
        }
        .on(one_result(value, [Some(10.0), None, Some(22.99)]));
        let html = report_comment_for(report).html(false, None);
        let row = body_rows(benchmark_tables(&html))[0];
        assert!(
            row.contains(&format!(r#"<img src="{BAR}?v=1&c=140&u=130&a=1""#)),
            "{row}"
        );
    }

    // Kills a self-hosted comment whose bars call another server, and a Bencher Cloud comment
    // whose bars go through its console.
    #[cfg(feature = "plus")]
    #[test]
    fn each_bar_comes_from_the_server_s_own_api() {
        for (console, api) in [
            ("https://bencher.dev", "https://api.bencher.dev"),
            ("https://dev.bencher.dev", "https://dev.api.bencher.dev"),
            (
                "https://bencher.example.com",
                "https://bencher.example.com/api",
            ),
        ] {
            let html = ReportComment::new(
                console.parse().unwrap(),
                one_result(98.0, [Some(100.0), Some(95.0), None]),
                crate::SubAdapter {
                    build_time: false,
                    file_size: false,
                },
                "cli".to_owned(),
            )
            .html(false, None);
            let img = format!(
                r#"<img src="{api}/v0/bar?v=1&c=-2&l=-5" width="120" height="20" alt="Δ -2.00%, lower limit -5.00%" />"#
            );
            assert!(html.contains(&img), "{img}: {html}");
        }
    }

    // Kills a length budget that leaves the longer result cells out, which posts a comment over
    // the platform's limit, and a truncated comment that keeps its bars.
    #[test]
    fn the_length_budget_counts_the_bar_cells() {
        let comment = report_comment_for(two_thresholds_report());
        let full = comment.html(false, None);
        assert!(full.contains(BAR), "{full}");
        assert_eq!(comment.html_with_max_length(false, None, full.len()), full);
        let truncated = comment.html_with_max_length(false, None, full.len() - 1);
        assert!(truncated.contains(crate::TRUNCATED_NOTICE), "{truncated}");
        assert!(!truncated.contains(BAR), "{truncated}");
    }
}
