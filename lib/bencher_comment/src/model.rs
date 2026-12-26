//! The model of the renderer: it renders the whole of the full view, then looks at its length.

use std::collections::BTreeSet;

use bencher_json::{
    JsonAlert, MetricName, ThresholdUuid,
    project::{
        boundary::BoundaryLimit,
        report::{JsonReportIteration, JsonReportMeasure, JsonReportMetric, JsonReportResult},
    },
};

use crate::{
    BoundaryLimits, Measure, ReportComment, Resource, boundary_cell, column::ColumnGroup,
    delta_cell, html_alerts_heading, html_warnings_total, metrics_label, percent_of, result_cell,
};

pub(crate) fn html_with_tag(
    comment: &ReportComment,
    require_threshold: bool,
    tag: &str,
    max_length: usize,
) -> String {
    let html = html_inner(comment, require_threshold, tag, false);
    if html.len() > max_length {
        html_inner(comment, require_threshold, tag, true)
    } else {
        html
    }
}

fn html_inner(
    comment: &ReportComment,
    require_threshold: bool,
    tag: &str,
    truncated: bool,
) -> String {
    let mut html = String::new();
    let html_mut = &mut html;
    comment.html_header(html_mut);
    comment.html_report_table(html_mut);
    html_benchmarks(comment, html_mut, require_threshold, truncated);
    comment.html_footer(html_mut);
    comment.html_github_link(html_mut);
    html_mut.push_str(tag);
    html
}

fn html_benchmarks(
    comment: &ReportComment,
    html: &mut String,
    require_threshold: bool,
    truncated: bool,
) {
    comment.html_no_benchmarks(html, truncated);
    html_no_threshold(comment, html, require_threshold, truncated);
    html_watched(comment, html, require_threshold, truncated);
    html_alerts(comment, html, truncated);
    html_benchmark_details(comment, html, require_threshold, truncated);
    if truncated {
        html_warnings_total(html, comment.warnings_total());
    } else {
        comment.html_warnings(html);
    }
}

pub(crate) fn html_no_threshold(
    comment: &ReportComment,
    html: &mut String,
    require_threshold: bool,
    truncated: bool,
) {
    if comment.benchmark_count == 0 || comment.missing_threshold.is_empty() || require_threshold {
        return;
    }

    html.push_str("<blockquote>");
    html.push_str("<h3>⚠️ WARNING: No Threshold found!</h3>");
    html.push_str("<p>Without a Threshold, no Alerts will ever be generated.</p>");

    if !truncated {
        html.push_str("<ul>");
        for Measure {
            name, slug, units, ..
        } in &comment.missing_threshold
        {
            let url = comment.resource_url(Resource::Measure(slug.clone()));
            html.push_str(&format!("<li><a href=\"{url}\">{name} ({units})</a></li>"));
        }
        html.push_str("</ul>");

        html.push_str(&format!(
            "<p><a href=\"{url}\">Click here to create a new Threshold</a><br />",
            url = comment.resource_url(Resource::Report(comment.json_report.uuid)),
        ));
        html.push_str(&format!("For more information, see <a href=\"https://bencher.dev/docs/concepts/thresholds/{utm}\">the Threshold documentation</a>.<br />", utm = comment.utm_query()));
        html.push_str(&format!("To only post results if a Threshold exists, set <a href=\"https://bencher.dev/docs/reference/cli/run/{utm}#--ci-only-thresholds\">the <code lang=\"rust\">--ci-only-thresholds</code> flag</a>.</p>", utm = comment.utm_query()));
    }

    html.push_str("</blockquote>");
}

pub(crate) fn html_watched(
    comment: &ReportComment,
    html: &mut String,
    require_threshold: bool,
    truncated: bool,
) {
    if comment.watched.is_empty() || require_threshold {
        return;
    }

    let watched = if truncated {
        "results in this Report".to_owned()
    } else {
        comment
            .watched
            .iter()
            .map(
                |Measure {
                     name, slug, units, ..
                 }| {
                    let url = comment.resource_url(Resource::Measure(slug.clone()));
                    format!("<a href=\"{url}\">{name} ({units})</a>")
                },
            )
            .collect::<Vec<_>>()
            .join(", ")
    };
    html.push_str(&format!(
        "<blockquote><p>📈 <a href=\"https://bencher.dev/docs/concepts/changepoints/{utm}\">Changepoint detection</a> watches {watched}. It runs after the Report, and new changepoints arrive in the project's <a href=\"{url}\">Changepoints</a>.</p></blockquote>",
        utm = comment.utm_query(),
        url = comment.resource_url(Resource::Changepoints),
    ));
}

fn html_alerts(comment: &ReportComment, html: &mut String, truncated: bool) {
    if comment.alerts().is_empty() {
        return;
    }
    html_alerts_heading(html, comment.alerts().len());

    if !truncated {
        html_alerts_table(comment, html);
    }
}

fn html_alerts_table(comment: &ReportComment, html: &mut String) {
    let columns = comment.alert_columns();
    html.push_str("<table>");
    html.push_str("<thead>");
    html.push_str("<tr>");
    columns.html_header_cells(html);
    html.push_str("</tr>");
    html.push_str("</thead>");
    html.push_str("<tbody>");
    for alert in comment.alerts() {
        html.push_str("<tr>");
        comment.html_alert_cells(html, alert, columns);
        html.push_str("</tr>");
    }
    html.push_str("</tbody>");
    html.push_str("</table>");
}

fn html_benchmark_details(
    comment: &ReportComment,
    html: &mut String,
    require_threshold: bool,
    truncated: bool,
) {
    if comment.benchmark_count == 0 || truncated {
        return;
    }

    html.push_str("<details><summary>Click to view all benchmark results</summary>");
    html.push_str("<br />");
    html_iteration_tables(comment, html, require_threshold);
    html.push_str("</details>");
}

pub(crate) fn html_iteration_tables(
    comment: &ReportComment,
    html: &mut String,
    require_threshold: bool,
) {
    for iteration in comment.results() {
        html_iteration_table(comment, html, iteration, require_threshold);
    }
}

fn html_iteration_table(
    comment: &ReportComment,
    html: &mut String,
    iteration: &JsonReportIteration,
    require_threshold: bool,
) {
    let measures = comment
        .results()
        .iter()
        .flatten()
        .flat_map(|result| &result.measures)
        .map(|report_measure| Measure::from(report_measure.measure.clone()))
        .collect::<BTreeSet<_>>();
    let groups = column_groups(comment, &measures, iteration, require_threshold);

    html.push_str("<table>");
    html_iteration_table_header(comment, html, &groups);
    html_iteration_table_body(comment, html, iteration, &groups);
    html.push_str("</table>");
}

fn html_iteration_table_header(
    comment: &ReportComment,
    html: &mut String,
    groups: &[ColumnGroup<'_>],
) {
    html.push_str("<thead>");
    html.push_str("<tr>");
    html.push_str("<th>Benchmark</th>");
    for ColumnGroup {
        measure,
        metric,
        limits,
    } in groups
    {
        let units = measure.units(limits.extent);
        let units = units.scale_units();

        html.push_str(&format!(
            "<th><a href=\"{url}\">{label}</a></th>",
            url = comment.resource_url(Resource::Measure(measure.slug.clone())),
            label = metrics_label(&measure.name, std::slice::from_ref(*metric)),
        ));

        html.push_str("<th>");
        if limits.has_limit() || limits.baseline {
            html.push_str("Result<br />");
        }
        html.push_str(units);
        html.push_str("</th>");
        if limits.baseline {
            html.push_str("<th>Change</th><th>Δ</th>");
        }

        if limits.lower {
            html.push_str(&format!(
                "<th>Lower Boundary<br />{units}<br />(Limit %)</th>"
            ));
        }

        if limits.upper {
            html.push_str(&format!(
                "<th>Upper Boundary<br />{units}<br />(Limit %)</th>"
            ));
        }
    }
    html.push_str("</tr>");
    html.push_str("</thead>");
}

fn html_iteration_table_body(
    comment: &ReportComment,
    html: &mut String,
    iteration: &JsonReportIteration,
    groups: &[ColumnGroup<'_>],
) {
    html.push_str("<tbody>");
    for result in iteration {
        let cells = groups
            .iter()
            .map(|group| report_metric(result, group.measure, group.metric))
            .collect::<Vec<_>>();
        let sub_rows = cells
            .iter()
            .flatten()
            .map(|(_, report_metric)| report_metric.boundaries.len())
            .max()
            .unwrap_or_default()
            .max(1);
        for sub_row in 0..sub_rows {
            html.push_str("<tr>");
            if sub_row == 0 {
                comment.html_iteration_table_benchmark_cell(html, result, sub_rows);
            }
            for (group, cell) in groups.iter().zip(cells.iter().copied()) {
                if let Some(cell) = cell
                    .filter(|(_, report_metric)| sub_row < report_metric.boundaries.len().max(1))
                {
                    html_iteration_table_cells(
                        comment,
                        html,
                        result,
                        group,
                        cell,
                        sub_row,
                        sub_rows > 1,
                    );
                } else {
                    group.limits.html_empty_cells(html);
                }
            }
            html.push_str("</tr>");
        }
    }
    html.push_str("</tbody>");
}

fn html_iteration_table_cells(
    comment: &ReportComment,
    html: &mut String,
    result: &JsonReportResult,
    group: &ColumnGroup<'_>,
    (report_measure, report_metric): (&JsonReportMeasure, &JsonReportMetric),
    sub_row: usize,
    named: bool,
) {
    let check = report_metric.boundaries.get(sub_row);
    let units = group.measure.units(group.limits.extent);
    let (factor, units_symbol) = (units.scale_factor(), units.scale_units_symbol());
    let alert = check.and_then(|check| find_alert(comment, result, check.threshold.uuid));
    let boundary = check.map(|check| check.boundary);

    let value = report_metric.value;
    let baseline = boundary.and_then(|b| b.baseline);

    comment.html_iteration_table_view_cell(
        html,
        result,
        (report_measure, report_metric),
        check,
        alert,
        named,
    );
    result_cell(html, value, factor, units_symbol, alert.is_some());
    if group.limits.baseline {
        comment.html_change_cell(
            html,
            value,
            boundary,
            alert.is_some(),
            report_measure.measure.better,
        );
        delta_cell(html, value, baseline, factor, units_symbol, alert.is_some());
    }
    if group.limits.lower {
        let lower_limit = boundary.and_then(|b| b.lower_limit);
        boundary_cell(
            html,
            lower_limit.map(|limit| (limit, percent_of(limit, value))),
            factor,
            units_symbol,
            alert.is_some_and(|a| a.limit == BoundaryLimit::Lower),
        );
    }
    if group.limits.upper {
        let upper_limit = boundary.and_then(|b| b.upper_limit);
        boundary_cell(
            html,
            upper_limit.map(|limit| (limit, percent_of(value, limit))),
            factor,
            units_symbol,
            alert.is_some_and(|a| a.limit == BoundaryLimit::Upper),
        );
    }
}

fn find_alert<'c>(
    comment: &'c ReportComment,
    result: &JsonReportResult,
    threshold: ThresholdUuid,
) -> Option<&'c JsonAlert> {
    comment.alerts().iter().find(|alert| {
        alert.iteration == result.iteration
            && alert.variant.uuid == result.variant.uuid
            && alert.threshold.uuid == threshold
    })
}

fn column_groups<'c>(
    comment: &'c ReportComment,
    measures: &'c BTreeSet<Measure>,
    iteration: &JsonReportIteration,
    require_threshold: bool,
) -> Vec<ColumnGroup<'c>> {
    measures
        .iter()
        .flat_map(|measure| {
            comment
                .default_metrics
                .get(measure)
                .iter()
                .map(move |metric| (measure, metric))
        })
        .filter_map(|(measure, metric)| {
            let mut limits: Option<BoundaryLimits> = None;
            let mut checked = false;
            for (_, report_metric) in iteration
                .iter()
                .filter_map(|result| report_metric(result, measure, metric))
            {
                checked |= !report_metric.boundaries.is_empty();
                let metric_limits = BoundaryLimits::of(report_metric);
                limits = Some(limits.map_or(metric_limits, |limits| limits | metric_limits));
            }
            let limits = limits?;
            (checked || !require_threshold).then_some(ColumnGroup {
                measure,
                metric,
                limits,
            })
        })
        .collect()
}

fn report_metric<'r>(
    result: &'r JsonReportResult,
    measure: &Measure,
    metric: &MetricName,
) -> Option<(&'r JsonReportMeasure, &'r JsonReportMetric)> {
    let report_measure = result
        .measures
        .iter()
        .find(|report_measure| report_measure.measure.slug == measure.slug)?;
    let report_metric = report_measure
        .metrics
        .iter()
        .find(|report_metric| report_metric.name == *metric)?;
    Some((report_measure, report_metric))
}
