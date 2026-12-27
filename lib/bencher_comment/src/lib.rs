#![expect(clippy::format_push_string, reason = "todo")]

use std::{collections::BTreeSet, fmt, ops::BitOr};

use bencher_json::{
    AlertUuid, BenchmarkSlug, BmfVersion, BranchSlug, DateTime, Extent, JsonAlert, JsonBenchmark,
    JsonMeasure, JsonPerfQuery, JsonReport, MeasureBetter, MeasureSlug, MetricName, ModelTest,
    ParameterSet, ProjectSlug, ReportUuid, ResourceName, Scale, TestbedSlug, ThresholdUuid, Units,
    project::{
        GitHubLinkStatus,
        alert::AlertStatus,
        boundary::{BoundaryLimit, JsonBoundary},
        report::{
            JsonReportBoundary, JsonReportIteration, JsonReportMeasure, JsonReportMetric,
            JsonReportResult, JsonReportWarning, MAX_CHECK_RESULTS, MAX_REPORT_COMPARISONS,
            ReportWarningAction, ReportWarningResource,
        },
    },
};
use chrono::TimeDelta;
use ordered_float::OrderedFloat;
use url::Url;

mod bar;
mod check;
mod check_run;
mod column;
mod group;
#[cfg(test)]
mod model;
mod tag;

use bar::{BAR_HEIGHT, BAR_WIDTH};
use column::{ColumnGroup, DefaultMetrics};
use group::escape;

pub use bar::{BAR_VERSION, Bar, better_from_key};
pub use check::SectionCheck;
pub use check_run::{
    BENCHER_REPORT, IN_PROGRESS_SUMMARY, MAX_LENGTH, branded_summary, check_run_id, check_run_name,
    truncate_id,
};
pub use column::metric_preference;
pub use group::{GroupComment, Section};
pub use tag::{CommentTag, group_tag};

const DEFAULT_REPORT_HISTORY: TimeDelta = TimeDelta::weeks(4);

/// The most bytes of HTML for a caller that gives no maximum length.
const MAX_HTML_LENGTH: usize = 1 << 26;

const EMPTY_CELL: &str = "<td></td>";
/// What the profile that Bencher takes is of, as its link says.
const WHOLE_RUN: &str = "Whole run";
/// The section of the console's report page that draws the profile.
#[cfg(feature = "plus")]
const PROFILE_FRAGMENT: &str = "profile";
const TRUNCATED_NOTICE: &str = "<blockquote><h3>⚠️ WARNING: Truncated view!</h3><p>The full continuous benchmarking report exceeds the maximum length allowed on this platform.</p></blockquote>";

/// The branded report title markup.
/// Shared with the `bencher` CLI GitHub Check summaries,
/// so the in-progress and completed states cannot drift apart.
pub const BENCHER_REPORT_TITLE: &str = r#"<img src="https://bencher.dev/favicon.svg" width="24" height="24" alt="🐰" /> Bencher Report"#;

pub struct ReportComment {
    console_url: Url,
    /// The API that draws each result's bar.
    api_url: Url,
    project_slug: ProjectSlug,
    public_links: bool,
    multiple_iterations: bool,
    benchmark_count: usize,
    missing_threshold: BTreeSet<Measure>,
    /// The measures that only a changepoint model watches.
    watched: BTreeSet<Measure>,
    default_metrics: DefaultMetrics,
    json_report: JsonReport,
    sub_adapter: SubAdapter,
    source: String,
    pending: bool,
    github_api: GitHubApi,
    unread_warnings: u32,
}

pub struct SubAdapter {
    pub build_time: bool,
    pub file_size: bool,
}

impl ReportComment {
    pub fn new(
        console_url: Url,
        json_report: JsonReport,
        sub_adapter: SubAdapter,
        source: String,
    ) -> Self {
        let results = json_report.results.as_deref().unwrap_or_default();
        let missing_threshold = Measure::missing_threshold(results);
        let watched = Measure::watched(results, &missing_threshold);
        Self {
            api_url: api_url(&console_url),
            console_url,
            project_slug: json_report.project.slug.clone(),
            public_links: json_report.project.visibility.is_public(),
            multiple_iterations: results.len() > 1,
            benchmark_count: results.iter().map(Vec::len).sum(),
            missing_threshold,
            watched,
            default_metrics: DefaultMetrics::new(results),
            json_report,
            sub_adapter,
            source,
            pending: false,
            github_api: GitHubApi::default(),
            unread_warnings: 0,
        }
    }

    /// Pending is the caller's to say, since a job that finished without results leaves the same report.
    #[must_use]
    pub fn with_pending(mut self, pending: bool) -> Self {
        self.pending = pending;
        self
    }

    /// The comment asks to link the project to GitHub
    /// only when it is posted through github.com's API.
    #[must_use]
    pub fn with_github_api(mut self, github_api: GitHubApi) -> Self {
        self.github_api = github_api;
        self
    }

    /// The count of the warnings the report held that this build could not read, which only
    /// the run output shows.
    #[must_use]
    pub fn with_unread_warnings(mut self, unread_warnings: u32) -> Self {
        self.unread_warnings = unread_warnings;
        self
    }

    fn results(&self) -> &[JsonReportIteration] {
        self.json_report.results.as_deref().unwrap_or_default()
    }

    fn alerts(&self) -> &[JsonAlert] {
        self.json_report.alerts.as_deref().unwrap_or_default()
    }

    fn warnings(&self) -> &[JsonReportWarning] {
        self.json_report.warnings.as_deref().unwrap_or_default()
    }

    pub fn human(&self) -> String {
        let mut text = String::new();
        self.human_report_link(&mut text);
        self.human_no_benchmarks(&mut text);
        self.human_results_list(&mut text);
        self.human_warnings(&mut text);
        self.human_alerts_list(&mut text);
        self.human_unclaimed(&mut text);
        self.human_github_link(&mut text);
        text
    }

    fn human_report_link(&self, text: &mut String) {
        let url = self.resource_url_human(Resource::Report(self.json_report.uuid));
        text.push_str(&format!("View report: {url}"));
    }

    fn human_no_benchmarks(&self, text: &mut String) {
        if self.benchmark_count == 0 {
            if self.pending {
                text.push_str("\n\nResults pending until the remote job finishes.");
            } else {
                text.push_str("\n\nWARNING: No benchmarks found!");
            }
        }
    }

    fn human_results_list(&self, text: &mut String) {
        if self.benchmark_count == 0 {
            return;
        }
        text.push_str("\n\nView results:");
        for (i, iteration) in self.results().iter().enumerate() {
            if self.multiple_iterations
                && let Some(result) = iteration.first()
            {
                if i != 0 {
                    text.push('\n');
                }
                text.push_str(&format!("\nIteration {}:", result.iteration));
            }

            for result in iteration {
                for report_measure in &result.measures {
                    let measure = Measure::from(report_measure.measure.clone());
                    text.push_str(&format!(
                        "\n- {benchmark}{parameters} ({measure}): {console_url}",
                        benchmark = result.benchmark.name,
                        parameters = human_parameters(&result.variant.parameters),
                        measure = metrics_label(&measure.name, self.default_metrics.get(&measure)),
                        console_url = self.perf_url(&result.benchmark, &report_measure.measure)
                    ));
                }
            }
        }
    }

    fn human_warnings(&self, text: &mut String) {
        if self.warnings().is_empty() && self.unread_warnings == 0 {
            return;
        }

        text.push_str("\n\nWarnings:");
        for warning in self.warnings() {
            text.push_str(&format!(
                "\n- {resources} {action}",
                resources = counted(warning.count, resource_noun(warning.resource)),
                action = action_verb(warning.action),
            ));
            let needs_metric = self
                .needs_threshold_metric(warning)
                .then(|| "name the metric to check with --threshold-metric".to_owned());
            let past_limit = self.may_be_past_comparisons(warning).then(|| {
                format!(
                    "all checks of a report compare at most {} results",
                    most_comparisons()
                )
            });
            let hints: Vec<_> = needs_metric.into_iter().chain(past_limit).collect();
            if !hints.is_empty() {
                text.push_str(&format!(": {}", hints.join(", and ")));
            }
        }
        if let Some(unread) = self.unread_warnings_line() {
            text.push('\n');
            text.push_str(&unread);
        }
    }

    /// The run output's line for the warnings this build could not read, if the report held any.
    pub fn unread_warnings_line(&self) -> Option<String> {
        (self.unread_warnings > 0).then(|| {
            format!(
                "- {}: upgrade the CLI to read them",
                counted(self.unread_warnings, "more warning"),
            )
        })
    }

    fn human_alerts_list(&self, text: &mut String) {
        if self.alerts().is_empty() {
            return;
        }

        text.push_str("\n\nView alerts:");
        for alert in self.alerts() {
            text.push_str(&format!(
                "\n- {benchmark_name}{parameters} ({measure_name}){iter}: {console_url}",
                benchmark_name = alert.benchmark.name,
                parameters = human_parameters(&alert.variant.parameters),
                measure_name = metrics_label(&alert.threshold.measure.name, &[alert_metric(alert)]),
                iter = if self.multiple_iterations {
                    format!(" (Iteration {iteration})", iteration = alert.iteration)
                } else {
                    String::new()
                },
                console_url = self.alert_perf_url(alert)
            ));
        }
    }

    fn human_unclaimed(&self, text: &mut String) {
        if self.json_report.project.claimed.is_some() {
            return;
        }

        let mut url = self.console_url.clone();
        url.set_path("/auth/signup");
        url.query_pairs_mut()
            .append_pair("claim", &self.json_report.project.organization.to_string());

        text.push_str(&format!("\n\nClaim this project: {url}"));
    }

    fn human_github_link(&self, text: &mut String) {
        if let Some(github_link) = self.github_link() {
            text.push_str(&format!(
                "\n\n{label}: {url}",
                label = github_link.label(),
                url = self.resource_url_human(Resource::Connections),
            ));
        }
    }

    pub fn json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.json_report)
    }

    pub fn html(&self, require_threshold: bool, id: Option<&str>) -> String {
        self.html_with_max_length(require_threshold, id, MAX_HTML_LENGTH)
    }

    pub fn html_with_max_length(
        &self,
        require_threshold: bool,
        id: Option<&str>,
        max_length: usize,
    ) -> String {
        self.html_with_tag(require_threshold, &self.bencher_tag(id), max_length)
    }

    fn html_with_tag(&self, require_threshold: bool, tag: &str, max_length: usize) -> String {
        let html = self.html_inner(require_threshold, tag, false, max_length);
        if html.len() > max_length {
            self.html_inner(require_threshold, tag, true, max_length)
        } else {
            html
        }
    }

    /// The full HTML stops at the first item past `max_length`, so HTML that is longer than
    /// `max_length` is not whole.
    fn html_inner(
        &self,
        require_threshold: bool,
        tag: &str,
        truncated: bool,
        max_length: usize,
    ) -> String {
        let mut html = String::new();
        let html_mut = &mut html;
        self.html_header(html_mut);
        self.html_report_table(html_mut);
        self.html_benchmarks(html_mut, require_threshold, truncated, max_length);
        self.html_footer(html_mut);
        self.html_github_link(html_mut);
        // DO NOT MOVE: The Bencher tag must be the last thing in the HTML for updates to work
        html_mut.push_str(tag);
        html
    }

    fn html_header(&self, html: &mut String) {
        html.push_str(&format!(
            r#"<h2><a href="{url}">{BENCHER_REPORT_TITLE}</a></h2>"#,
            url = self.report_url(),
        ));
    }

    fn html_report_table(&self, html: &mut String) {
        html.push_str("<table>");
        for (row, name, url) in [
            (
                "Project",
                self.json_report.project.name.to_string(),
                self.resource_url(Resource::Project),
            ),
            (
                "Branch",
                self.json_report.branch.name.to_string(),
                self.resource_url(Resource::Branch(self.json_report.branch.slug.clone())),
            ),
            (
                "Testbed",
                self.json_report.testbed.name.to_string(),
                self.resource_url(Resource::Testbed(self.json_report.testbed.slug.clone())),
            ),
        ] {
            html_link_row(html, row, &name, &url);
        }
        if let Some(url) = self.profile_url() {
            html_link_row(html, "Profile", WHOLE_RUN, &url);
        }
        html.push_str("</table>");
    }

    fn report_url(&self) -> Url {
        self.resource_url(Resource::Report(self.json_report.uuid))
    }

    /// The report's profile in the console, if Bencher took one.
    #[cfg_attr(
        not(feature = "plus"),
        expect(clippy::unused_self, reason = "self used only with plus feature")
    )]
    fn profile_url(&self) -> Option<Url> {
        #[cfg(feature = "plus")]
        {
            self.json_report.profile.as_ref()?;
            let mut url = self.report_url();
            url.set_fragment(Some(PROFILE_FRAGMENT));
            Some(url)
        }
        #[cfg(not(feature = "plus"))]
        None
    }

    fn html_benchmarks(
        &self,
        html: &mut String,
        require_threshold: bool,
        truncated: bool,
        max_length: usize,
    ) {
        self.html_no_benchmarks(html, truncated);
        self.html_no_threshold(html, require_threshold, truncated, max_length);
        self.html_watched(html, require_threshold, truncated, max_length);
        self.html_alerts(html, truncated, max_length);
        self.html_benchmark_details(html, require_threshold, truncated, max_length);
        if truncated {
            html_warnings_total(html, self.warnings_total());
        } else {
            self.html_warnings(html);
        }
    }

    fn html_no_benchmarks(&self, html: &mut String, truncated: bool) {
        if self.benchmark_count == 0 {
            if self.pending {
                html.push_str(
                    "<blockquote><h3>Results pending until the remote job finishes.</h3></blockquote>",
                );
            } else {
                html.push_str("<blockquote><h3>⚠️ WARNING: No benchmarks found!</h3></blockquote>");
            }
        } else if truncated {
            html.push_str(TRUNCATED_NOTICE);
        }
    }

    fn html_no_threshold(
        &self,
        html: &mut String,
        require_threshold: bool,
        truncated: bool,
        max_length: usize,
    ) {
        if self.benchmark_count == 0 || self.missing_threshold.is_empty() || require_threshold {
            return;
        }

        html.push_str("<blockquote>");
        html.push_str("<h3>⚠️ WARNING: No Threshold found!</h3>");
        html.push_str("<p>Without a Threshold, no Alerts will ever be generated.</p>");

        if !truncated {
            html.push_str("<ul>");
            for Measure {
                name, slug, units, ..
            } in &self.missing_threshold
            {
                if html.len() > max_length {
                    return;
                }
                let url = self.resource_url(Resource::Measure(slug.clone()));
                html.push_str(&format!("<li><a href=\"{url}\">{name} ({units})</a></li>"));
            }
            html.push_str("</ul>");

            html.push_str(&format!(
                "<p><a href=\"{url}\">Click here to create a new Threshold</a><br />",
                url = self.resource_url(Resource::Report(self.json_report.uuid)),
            ));
            html.push_str(&format!("For more information, see <a href=\"https://bencher.dev/docs/concepts/thresholds/{utm}\">the Threshold documentation</a>.<br />", utm = self.utm_query()));
            html.push_str(&format!("To only post results if a Threshold exists, set <a href=\"https://bencher.dev/docs/reference/cli/run/{utm}#--ci-only-thresholds\">the <code lang=\"rust\">--ci-only-thresholds</code> flag</a>.</p>", utm = self.utm_query()));
        }

        html.push_str("</blockquote>");
    }

    /// Where the changepoints of the measures that only a changepoint model watches will be, since
    /// their scan runs after the report.
    fn html_watched(
        &self,
        html: &mut String,
        require_threshold: bool,
        truncated: bool,
        max_length: usize,
    ) {
        if self.watched.is_empty() || require_threshold {
            return;
        }

        html.push_str(&format!(
            "<blockquote><p>📈 <a href=\"https://bencher.dev/docs/concepts/changepoints/{utm}\">Changepoint detection</a> watches ",
            utm = self.utm_query(),
        ));
        if truncated {
            html.push_str("results in this Report");
        } else {
            let mut separator = "";
            for Measure {
                name, slug, units, ..
            } in &self.watched
            {
                if html.len() > max_length {
                    return;
                }
                let url = self.resource_url(Resource::Measure(slug.clone()));
                html.push_str(&format!(
                    "{separator}<a href=\"{url}\">{name} ({units})</a>"
                ));
                separator = ", ";
            }
        }
        html.push_str(&format!(
            ". It runs after the Report, and new changepoints arrive in the project's <a href=\"{url}\">Changepoints</a>.</p></blockquote>",
            url = self.resource_url(Resource::Changepoints),
        ));
    }

    fn html_alerts(&self, html: &mut String, truncated: bool, max_length: usize) {
        if self.alerts().is_empty() {
            return;
        }
        html_alerts_heading(html, self.alerts().len());

        if !truncated {
            self.html_alerts_table(html, max_length);
        }
    }

    fn html_alerts_table(&self, html: &mut String, max_length: usize) {
        let columns = self.alert_columns();
        html.push_str("<table>");
        html.push_str("<thead>");
        html.push_str("<tr>");
        columns.html_header_cells(html);
        html.push_str("</tr>");
        html.push_str("</thead>");
        html.push_str("<tbody>");
        for alert in self.alerts() {
            if html.len() > max_length {
                return;
            }
            html.push_str("<tr>");
            self.html_alert_cells(html, alert, columns);
            html.push_str("</tr>");
        }
        html.push_str("</tbody>");
        html.push_str("</table>");
    }

    fn alert_columns(&self) -> AlertColumns {
        AlertColumns {
            iteration: self.multiple_iterations,
            lower: self.has_boundary_alert(BoundaryLimit::Lower),
            upper: self.has_boundary_alert(BoundaryLimit::Upper),
        }
    }

    fn html_alert_cells(&self, html: &mut String, alert: &JsonAlert, columns: AlertColumns) {
        let units = Measure::from(alert.threshold.measure.clone()).units(extent(
            alert.value,
            [alert.boundary.lower_limit, alert.boundary.upper_limit],
        ));
        let (factor, units_symbol) = (units.scale_factor(), units.scale_units_symbol());

        if columns.iteration {
            html.push_str(&format!("<td>{}</td>", alert.iteration));
        }
        html.push_str(&format!(
            "<td><a href=\"{url}\">{benchmark}</a>{parameters}</td>",
            url = self.resource_url(Resource::Benchmark(alert.benchmark.slug.clone())),
            benchmark = alert.benchmark.name,
            parameters = html_parameters(&alert.variant.parameters),
        ));
        html.push_str(&format!(
            "<td><a href=\"{url}\">{measure}<br />{units}</a></td>",
            url = self.resource_url(Resource::Measure(alert.threshold.measure.slug.clone())),
            measure = metrics_label(&alert.threshold.measure.name, &[alert_metric(alert)]),
            units = units.scale_units(),
        ));
        self.html_alerts_table_view_cell(html, alert);
        value_cell(
            html,
            alert.value,
            alert.boundary.baseline,
            factor,
            units_symbol,
            true,
        );
        if columns.lower {
            lower_limit_cell(
                html,
                alert.value,
                alert.boundary.lower_limit,
                factor,
                units_symbol,
                alert.limit == BoundaryLimit::Lower,
            );
        }
        if columns.upper {
            upper_limit_cell(
                html,
                alert.value,
                alert.boundary.upper_limit,
                factor,
                units_symbol,
                alert.limit == BoundaryLimit::Upper,
            );
        }
    }

    fn html_alerts_table_view_cell(&self, html: &mut String, alert: &JsonAlert) {
        html.push_str("<td>");
        html.push_str(&format!(
            "📈 <a href=\"{url}\">plot</a>",
            url = self.alert_perf_url(alert)
        ));
        html.push_str("<br />");
        html.push_str(&format!(
            "🚷 <a href=\"{url}\">threshold</a>",
            url = self.resource_url(Resource::Threshold(alert.threshold.uuid)),
        ));
        html.push_str("<br />");
        html.push_str(&format!(
            "🚨 <a href=\"{url}\">alert ({status})</a>",
            url = self.resource_url(Resource::Alert(alert.uuid)),
            status = alert_status(alert),
        ));
        html.push_str("</td>");
    }

    fn html_benchmark_details(
        &self,
        html: &mut String,
        require_threshold: bool,
        truncated: bool,
        max_length: usize,
    ) {
        if self.benchmark_count == 0 || truncated {
            return;
        }

        html.push_str("<details><summary>Click to view all benchmark results</summary>");
        html.push_str("<br />");
        self.html_iteration_tables(html, require_threshold, max_length);
        html.push_str("</details>");
    }

    fn html_iteration_tables(&self, html: &mut String, require_threshold: bool, max_length: usize) {
        for iteration in self.results() {
            if html.len() > max_length {
                return;
            }
            self.html_iteration_table(html, iteration, require_threshold, max_length);
        }
    }

    fn has_boundary_alert(&self, boundary_limit: BoundaryLimit) -> bool {
        self.alerts()
            .iter()
            .any(|alert| alert.limit == boundary_limit)
    }

    fn html_iteration_table(
        &self,
        html: &mut String,
        iteration: &JsonReportIteration,
        require_threshold: bool,
        max_length: usize,
    ) {
        let groups = self
            .default_metrics
            .column_groups(iteration, require_threshold);

        html.push_str("<table>");
        self.html_iteration_table_header(html, &groups, max_length);
        self.html_iteration_table_body(html, iteration, &groups, max_length);
        html.push_str("</table>");
    }

    fn html_iteration_table_header(
        &self,
        html: &mut String,
        groups: &[ColumnGroup<'_>],
        max_length: usize,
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
            if html.len() > max_length {
                return;
            }
            let units = measure.units(limits.extent);
            let units = units.scale_units();

            html.push_str(&format!(
                "<th><a href=\"{url}\">{label}</a></th>",
                url = self.resource_url(Resource::Measure(measure.slug.clone())),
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

    /// A row per variant, and a sub-row per threshold when two or more checked one metric.
    fn html_iteration_table_body(
        &self,
        html: &mut String,
        iteration: &JsonReportIteration,
        groups: &[ColumnGroup<'_>],
        max_length: usize,
    ) {
        html.push_str("<tbody>");
        for result in iteration {
            if html.len() > max_length {
                return;
            }
            let cells = column::cells(result, groups);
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
                    self.html_iteration_table_benchmark_cell(html, result, sub_rows);
                }
                for (group, cell) in groups.iter().zip(cells.iter().copied()) {
                    if html.len() > max_length {
                        return;
                    }
                    if let Some(cell) = cell.filter(|(_, report_metric)| {
                        sub_row < report_metric.boundaries.len().max(1)
                    }) {
                        self.html_iteration_table_cells(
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

    fn html_iteration_table_benchmark_cell(
        &self,
        html: &mut String,
        result: &JsonReportResult,
        sub_rows: usize,
    ) {
        if sub_rows > 1 {
            html.push_str(&format!("<td rowspan=\"{sub_rows}\">"));
        } else {
            html.push_str("<td>");
        }
        html.push_str(&format!(
            "<a href=\"{url}\">{name}</a>{parameters}</td>",
            url = self.resource_url(Resource::Benchmark(result.benchmark.slug.clone())),
            name = result.benchmark.name,
            parameters = html_parameters(&result.variant.parameters),
        ));
    }

    /// One column group's cells for the threshold of a sub-row, or for none.
    fn html_iteration_table_cells(
        &self,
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
        let alert = check.and_then(|check| self.find_alert(result, check.threshold.uuid));
        let boundary = check.map(|check| check.boundary);

        let value = report_metric.value;
        let baseline = boundary.and_then(|b| b.baseline);

        self.html_iteration_table_view_cell(
            html,
            result,
            (report_measure, report_metric),
            check,
            alert,
            named,
        );
        result_cell(html, value, factor, units_symbol, alert.is_some());
        if group.limits.baseline {
            self.html_change_cell(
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

    /// The change drawn as a bar against the limits, with the change, whether it is better or
    /// worse for a measure that says which direction is better, and the limits in its alt text
    /// for a reader who sees no image.
    fn html_change_cell(
        &self,
        html: &mut String,
        value: OrderedFloat<f64>,
        boundary: Option<JsonBoundary>,
        alert: bool,
        better: Option<MeasureBetter>,
    ) {
        let Some(JsonBoundary {
            baseline: Some(baseline),
            lower_limit,
            upper_limit,
        }) = boundary
        else {
            html.push_str(EMPTY_CELL);
            return;
        };
        let Some(bar) = Bar::of(value, baseline, lower_limit, upper_limit, alert) else {
            html.push_str(EMPTY_CELL);
            return;
        };
        let bar = bar.toward(better);
        let limits = [("lower", lower_limit), ("upper", upper_limit)]
            .into_iter()
            .filter_map(|(side, limit)| {
                limit.map(|limit| {
                    format!(
                        "{side} limit {percent}",
                        percent = signed_percent(percent_difference(limit, baseline))
                    )
                })
            })
            .collect::<Vec<_>>();
        let limits = if limits.is_empty() {
            "no limit".to_owned()
        } else {
            limits.join(", ")
        };
        let change = percent_difference(value, baseline);
        let side = better
            .and_then(|better| better_or_worse(change, better))
            .map_or_else(String::new, |side| format!(" {side}"));
        html.push_str(&format!(
            r#"<td><img src="{url}" width="{BAR_WIDTH}" height="{BAR_HEIGHT}" alt="Δ {change}{side}, {limits}" /></td>"#,
            url = bar.url(&self.api_url),
            change = signed_percent(change),
        ));
    }

    fn html_iteration_table_view_cell(
        &self,
        html: &mut String,
        result: &JsonReportResult,
        (report_measure, report_metric): (&JsonReportMeasure, &JsonReportMetric),
        check: Option<&JsonReportBoundary>,
        alert: Option<&JsonAlert>,
        named: bool,
    ) {
        html.push_str("<td>");
        html.push_str(&format!(
            "📈 <a href=\"{url}\">view plot</a>",
            url = self.perf_url(&result.benchmark, &report_measure.measure)
        ));
        html.push_str("<br />");
        if let Some(check) = check {
            html.push_str(&format!(
                "🚷 <a href=\"{url}\">view threshold{test}</a>",
                url = self.resource_url(Resource::Threshold(check.threshold.uuid)),
                test = if named {
                    format!(" ({})", model_test_name(check.threshold.model.test))
                } else {
                    String::new()
                },
            ));
        } else if let Some(threshold) = report_metric.changepoint_thresholds.first() {
            html.push_str(&format!(
                "🚷 <a href=\"{url}\">view threshold (changepoint model)</a>",
                url = self.resource_url(Resource::Threshold(*threshold)),
            ));
        } else {
            html.push_str("⚠️ NO THRESHOLD");
        }
        if let Some(alert) = alert {
            html.push_str("<br />");
            html.push_str(&format!(
                "🚨 <a href=\"{url}\">view alert ({status})</a>",
                url = self.resource_url(Resource::Alert(alert.uuid)),
                status = alert_status(alert),
            ));
        }
        html.push_str("</td>");
    }

    fn html_warnings(&self, html: &mut String) {
        if self.warnings().is_empty() {
            return;
        }

        html.push_str(&format!(
            "<details><summary>⚠️ Warnings ({total})</summary><br />",
            total = self.warnings_total(),
        ));
        html.push_str(
            "<table><thead><tr><th>Resource</th><th>Action</th><th>Count</th><th>Hint</th></tr></thead><tbody>",
        );
        for warning in self.warnings() {
            let needs_metric = self.needs_threshold_metric(warning).then(|| {
                format!(
                    "Use the <a href=\"https://bencher.dev/docs/reference/cli/run/{utm}#--threshold-metric\"><code>--threshold-metric</code></a> option to specify a Threshold's Metric",
                    utm = self.utm_query(),
                )
            });
            let past_limit = self.may_be_past_comparisons(warning).then(|| {
                format!(
                    "All checks of a Report compare at most {} results",
                    most_comparisons()
                )
            });
            let hints: Vec<_> = needs_metric.into_iter().chain(past_limit).collect();
            html.push_str(&format!(
                "<tr><td>{resource}</td><td>{action}</td><td>{count}</td><td>{hint}</td></tr>",
                resource = capitalized(resource_noun(warning.resource)),
                action = capitalized(action_verb(warning.action)),
                count = warning.count,
                hint = hints.join(". "),
            ));
        }
        html.push_str("</tbody></table></details>");
    }

    /// A skipped threshold's hint, only at BMF version 1, the one version where
    /// `--threshold-metric` is accepted.
    fn needs_threshold_metric(&self, warning: &JsonReportWarning) -> bool {
        self.json_report.bmf_version == Some(BmfVersion::V1) && is_skipped_threshold(warning)
    }

    /// Whether a threshold may be skipped because the report's checks compared as many results as
    /// they may, which takes many checks, since each compares at most [`MAX_CHECK_RESULTS`].
    fn may_be_past_comparisons(&self, warning: &JsonReportWarning) -> bool {
        let checks = || {
            self.json_report
                .results
                .iter()
                .flatten()
                .flatten()
                .flat_map(|result| &result.measures)
                .flat_map(|measure| &measure.metrics)
                .map(|metric| metric.boundaries.len())
                .sum::<usize>()
        };
        is_skipped_threshold(warning)
            && checks().saturating_mul(MAX_CHECK_RESULTS) >= MAX_REPORT_COMPARISONS
    }

    /// The sum of the warnings' counts.
    fn warnings_total(&self) -> u64 {
        self.warnings()
            .iter()
            .map(|warning| u64::from(warning.count))
            .sum()
    }

    fn html_footer(&self, html: &mut String) {
        html.push_str(&format!(
            r#"<a href="{url}">🐰 View full continuous benchmarking report in Bencher</a>"#,
            url = self.report_url(),
        ));
    }

    fn html_github_link(&self, html: &mut String) {
        if self.github_api == GitHubApi::GitHubCom
            && let Some(github_link) = self.github_link()
        {
            html.push_str(&format!(
                r#"<p><a href="{url}">🔗 {label}</a></p>"#,
                url = self.resource_url(Resource::Connections),
                label = github_link.label(),
            ));
        }
    }

    /// Only a claimed project has a Maintainer who could link it.
    fn github_link(&self) -> Option<GitHubLink> {
        let project = &self.json_report.project;
        match project.claimed.and(project.github_link)? {
            GitHubLinkStatus::Unlinked => Some(GitHubLink::Link),
            GitHubLinkStatus::Disconnected => Some(GitHubLink::Reconnect),
            GitHubLinkStatus::Connected => None,
        }
    }

    // The Bencher tag allows us to easily check whether a comment is a Bencher report when updating
    pub fn bencher_tag(&self, id: Option<&str>) -> String {
        tag::job_tag(&self.json_report.project.slug, &self.tag_id(id))
    }

    /// The ID in the Bencher tag: `id`, else the Branch, Testbed, and Adapter of the Report.
    pub fn tag_id(&self, id: Option<&str>) -> String {
        id.map_or_else(
            || {
                format!(
                    "{branch}/{testbed}/{adapter}{build_time}{file_size}",
                    branch = self.json_report.branch.slug,
                    testbed = self.json_report.testbed.slug,
                    adapter = self.json_report.adapter,
                    build_time = if self.sub_adapter.build_time {
                        "-build_time"
                    } else {
                        ""
                    },
                    file_size = if self.sub_adapter.file_size {
                        "-file_size"
                    } else {
                        ""
                    },
                )
            },
            str::to_owned,
        )
    }

    /// The name of the Project that the Report belongs to.
    /// Used by the `bencher` CLI to name the GitHub Check,
    /// so Reports for different Projects on the same commit do not collide.
    pub fn project_name(&self) -> &ResourceName {
        &self.json_report.project.name
    }

    pub fn project_slug(&self) -> &ProjectSlug {
        &self.json_report.project.slug
    }

    pub fn has_threshold(&self) -> bool {
        for iteration in self.results() {
            for result in iteration {
                for report_measure in &result.measures {
                    if is_checked(report_measure) {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn has_alert(&self) -> bool {
        !self.alerts().is_empty()
    }

    /// The threshold's alert on this iteration and variant. A threshold checks one metric of
    /// one measure, so its UUID names the metric.
    fn find_alert(
        &self,
        result: &JsonReportResult,
        threshold: ThresholdUuid,
    ) -> Option<&JsonAlert> {
        self.alerts().iter().find(|alert| {
            alert.iteration == result.iteration
                && alert.variant.uuid == result.variant.uuid
                && alert.threshold.uuid == threshold
        })
    }

    #[cfg_attr(
        not(feature = "plus"),
        expect(clippy::unused_self, reason = "self used only with plus feature")
    )]
    fn is_bencher_cloud(&self) -> bool {
        #[cfg(feature = "plus")]
        {
            bencher_json::is_bencher_cloud(&self.console_url)
        }
        #[cfg(not(feature = "plus"))]
        false
    }

    fn resource_url_human(&self, resource: Resource) -> Url {
        self.resource_url_inner(resource, false)
    }

    fn resource_url(&self, resource: Resource) -> Url {
        self.resource_url_inner(resource, true)
    }

    fn resource_url_inner(&self, resource: Resource, utm: bool) -> Url {
        let url = self.console_url.clone();
        let mut path = format!("/console/projects/{project}", project = self.project_slug);
        if let Some(suffix) = resource.into_suffix() {
            path.push_str(&format!("/{suffix}"));
        }
        let mut url = url.join(&path).unwrap_or(url);

        if utm && self.is_bencher_cloud() {
            url.query_pairs_mut()
                .append_pair("utm_medium", "referral")
                .append_pair("utm_source", &self.source)
                .append_pair("utm_content", "comment")
                .append_pair("utm_campaign", "pr+comments")
                .append_pair("utm_term", self.project_slug.as_ref());
        }

        url
    }

    fn utm_query(&self) -> String {
        if self.is_bencher_cloud() {
            format!(
                "?utm_medium=referral&utm_source={source}&utm_content=comment&utm_campaign=pr+comments&utm_term={project}",
                source = self.source,
                project = self.project_slug,
            )
        } else {
            String::new()
        }
    }

    /// The plot of the line that alerted.
    fn alert_perf_url(&self, alert: &JsonAlert) -> Url {
        let metric = alert_metric(alert);
        let parameters = &alert.variant.parameters;
        let parameters = (!parameters.is_empty()).then(|| vec![parameters.clone()]);
        self.plot_url(
            &alert.benchmark,
            &alert.threshold.measure,
            parameters,
            &[metric],
        )
    }

    /// The plot of every variant of the benchmark.
    fn perf_url(&self, benchmark: &JsonBenchmark, measure: &JsonMeasure) -> Url {
        self.plot_url(benchmark, measure, None, &[])
    }

    /// The public plot on a public project, or else Explore.
    fn plot_url(
        &self,
        benchmark: &JsonBenchmark,
        measure: &JsonMeasure,
        parameters: Option<Vec<ParameterSet>>,
        metrics: &[MetricName],
    ) -> Url {
        let report_start = self.json_report.start_time;
        let start_time = report_start
            .into_inner()
            .checked_sub_signed(DEFAULT_REPORT_HISTORY)
            .map_or(report_start, DateTime::from);
        let json_perf_query = JsonPerfQuery {
            branches: vec![self.json_report.branch.uuid],
            heads: vec![Some(self.json_report.branch.head.uuid)],
            testbeds: vec![self.json_report.testbed.uuid],
            #[cfg(feature = "plus")]
            specs: self
                .json_report
                .testbed
                .spec
                .as_ref()
                .map_or_default(|spec| vec![Some(spec.uuid)]),
            benchmarks: vec![benchmark.uuid],
            parameters,
            measures: vec![measure.uuid],
            start_time: Some(start_time),
            end_time: Some(self.json_report.end_time),
        };
        json_perf_query.to_console_url(
            &self.console_url,
            &self.project_slug,
            self.public_links,
            metrics,
            Some(self.json_report.uuid),
        )
    }
}

enum Resource {
    Project,
    Connections,
    Report(ReportUuid),
    Branch(BranchSlug),
    Testbed(TestbedSlug),
    Benchmark(BenchmarkSlug),
    Measure(MeasureSlug),
    Threshold(ThresholdUuid),
    Alert(AlertUuid),
    Changepoints,
}

impl Resource {
    fn into_suffix(self) -> Option<String> {
        match self {
            Self::Project => None,
            Self::Connections => Some("connections".to_owned()),
            Self::Report(uuid) => Some(format!("reports/{uuid}")),
            Self::Branch(slug) => Some(format!("branches/{slug}")),
            Self::Testbed(slug) => Some(format!("testbeds/{slug}")),
            Self::Benchmark(slug) => Some(format!("benchmarks/{slug}")),
            Self::Measure(slug) => Some(format!("measures/{slug}")),
            Self::Threshold(uuid) => Some(format!("thresholds/{uuid}")),
            Self::Alert(uuid) => Some(format!("alerts/{uuid}")),
            Self::Changepoints => Some("alerts/changepoints".to_owned()),
        }
    }
}

/// The server's own API: Bencher Cloud's, or else the API through the console's relay,
/// since a self-hosted server knows only its console's URL.
fn api_url(console_url: &Url) -> Url {
    #[cfg(feature = "plus")]
    {
        let cloud = [
            (
                &*bencher_json::PROD_BENCHER_URL,
                &*bencher_json::PROD_BENCHER_API_URL,
            ),
            (
                &*bencher_json::DEVEL_BENCHER_URL,
                &*bencher_json::DEV_BENCHER_API_URL,
            ),
            (&*bencher_json::BENCHER_URL, &*bencher_json::BENCHER_API_URL),
        ];
        if let Some((_, api)) = cloud
            .into_iter()
            .find(|(console, _)| *console == console_url)
        {
            return api.clone();
        }
    }
    let mut url = console_url.clone();
    url.set_path(&format!(
        "{console}/api",
        console = console_url.path().trim_end_matches('/')
    ));
    url
}

/// The GitHub API that the comment is posted through,
/// since the Bencher Cloud GitHub App links repositories on github.com alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GitHubApi {
    GitHubCom,
    #[default]
    Other,
}

/// What a claimed project's comment asks of its link to GitHub.
#[derive(Clone, Copy)]
enum GitHubLink {
    Link,
    Reconnect,
}

impl GitHubLink {
    fn label(self) -> &'static str {
        match self {
            Self::Link => "Link this project to GitHub",
            Self::Reconnect => "Reconnect this project to GitHub",
        }
    }
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Measure {
    name: ResourceName,
    slug: MeasureSlug,
    units: ResourceName,
    scale: Scale,
}

impl From<JsonMeasure> for Measure {
    fn from(json_measure: JsonMeasure) -> Self {
        let JsonMeasure {
            name,
            slug,
            units,
            scale,
            ..
        } = json_measure;
        let scale = scale.unwrap_or_else(|| Scale::for_units(&units));
        Self {
            name,
            slug,
            units,
            scale,
        }
    }
}

impl Measure {
    /// The units that every value of `extent` prints in.
    fn units(&self, extent: Extent) -> Units {
        Units::new(extent, &self.units, &self.scale)
    }

    /// The measures that neither slot of a threshold covers in one or more results.
    fn missing_threshold(results: &[JsonReportIteration]) -> BTreeSet<Self> {
        Self::of_results(results, |report_measure| {
            !is_checked(report_measure) && !is_watched(report_measure)
        })
    }

    /// The measures that only a changepoint model watches in one or more results, less the ones
    /// `missing_threshold` holds for another result.
    fn watched(
        results: &[JsonReportIteration],
        missing_threshold: &BTreeSet<Self>,
    ) -> BTreeSet<Self> {
        Self::of_results(results, |report_measure| {
            !is_checked(report_measure) && is_watched(report_measure)
        })
        .into_iter()
        .filter(|measure| !missing_threshold.contains(measure))
        .collect()
    }

    fn of_results<F>(results: &[JsonReportIteration], keep: F) -> BTreeSet<Self>
    where
        F: Fn(&JsonReportMeasure) -> bool,
    {
        results
            .iter()
            .flatten()
            .flat_map(|result| &result.measures)
            .filter(|report_measure| keep(report_measure))
            .map(|report_measure| Self::from(report_measure.measure.clone()))
            .collect()
    }
}

/// Checked when a threshold wrote a boundary for one of its metrics, with or without a limit.
fn is_checked(report_measure: &JsonReportMeasure) -> bool {
    report_measure
        .metrics
        .iter()
        .any(|metric| !metric.boundaries.is_empty())
}

/// Watched when a changepoint model watches the line of one of its metrics.
fn is_watched(report_measure: &JsonReportMeasure) -> bool {
    report_measure
        .metrics
        .iter()
        .any(|metric| !metric.changepoint_thresholds.is_empty())
}

/// The measure's name, then its metrics when they are not just `value`.
fn metrics_label(measure: &ResourceName, metrics: &[MetricName]) -> String {
    if metrics.iter().all(|metric| *metric == MetricName::value()) {
        return measure.to_string();
    }
    let metrics = metrics
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<&str>>()
        .join(", ");
    format!("{measure}: {metrics}")
}

/// A threshold that names no metric checks `value`.
fn alert_metric(alert: &JsonAlert) -> MetricName {
    alert
        .threshold
        .metric
        .clone()
        .unwrap_or_else(MetricName::value)
}

/// The variant's `key=value` pairs, as the console's parameter chips print them.
fn human_parameters(parameters: &ParameterSet) -> String {
    parameters.tags().fold(String::new(), |mut text, tag| {
        text.push(' ');
        text.push_str(&tag);
        text
    })
}

fn html_parameters(parameters: &ParameterSet) -> String {
    if parameters.is_empty() {
        return String::new();
    }
    let tags = parameters
        .tags()
        .map(|tag| format!("<code>{}</code>", escape(&tag)))
        .collect::<Vec<_>>()
        .join(" ");
    format!("<br />{tags}")
}

/// A truncated comment's one line in place of its warnings section.
fn html_warnings_total(html: &mut String, total: u64) {
    if total > 0 {
        html.push_str(&format!("<p>⚠️ Warnings ({total})</p>"));
    }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The test as `--threshold-test` spells it.
fn model_test_name(test: ModelTest) -> &'static str {
    match test {
        ModelTest::Static => "static",
        ModelTest::Percentage => "percentage",
        ModelTest::ZScore => "z_score",
        ModelTest::TTest => "t_test",
        ModelTest::LogNormal => "log_normal",
        ModelTest::Iqr => "iqr",
        ModelTest::DeltaIqr => "delta_iqr",
        ModelTest::Changepoint => "changepoint",
    }
}

fn resource_noun(resource: ReportWarningResource) -> &'static str {
    match resource {
        ReportWarningResource::Benchmark => "benchmark",
        ReportWarningResource::Variant => "variant",
        ReportWarningResource::Measure => "measure",
        ReportWarningResource::Metric => "metric",
        ReportWarningResource::Threshold => "threshold",
        ReportWarningResource::Adapter => "adapter",
        ReportWarningResource::Average => "average",
        ReportWarningResource::Fold => "fold",
        ReportWarningResource::ChangepointModel => "changepoint model",
        ReportWarningResource::Significance => "significance",
        ReportWarningResource::Confirmations => "confirmations",
    }
}

fn is_skipped_threshold(warning: &JsonReportWarning) -> bool {
    warning.resource == ReportWarningResource::Threshold
        && warning.action == ReportWarningAction::Skip
}

/// [`MAX_REPORT_COMPARISONS`] as a reader reads it.
fn most_comparisons() -> String {
    let most = u32::try_from(MAX_REPORT_COMPARISONS).unwrap_or(u32::MAX);
    Units::format_decimals(most.into(), 0)
}

fn action_verb(action: ReportWarningAction) -> &'static str {
    match action {
        ReportWarningAction::Skip => "skipped",
        ReportWarningAction::Ignore => "ignored",
    }
}

fn alert_status(alert: &JsonAlert) -> &str {
    match alert.status {
        AlertStatus::Active => "🔔",
        AlertStatus::Dismissed | AlertStatus::Silenced => "🔕",
    }
}

fn html_link_row(html: &mut String, row: &str, name: &str, url: &Url) {
    html_link_row_with_href(html, row, name, url.as_str());
}

fn html_link_row_with_href(html: &mut String, row: &str, name: &str, href: &str) {
    html.push_str(&format!(
        r#"<tr><td>{row}</td><td><a href="{href}">{name}</a></td></tr>"#,
    ));
}

fn html_alerts_heading(html: &mut String, alerts_len: usize) {
    html.push_str(&format!("<h3>🚨 {}</h3>", counted(alerts_len, "Alert")));
}

fn counted<N: Copy + fmt::Display + PartialEq + From<u8>>(count: N, noun: &str) -> String {
    if count == N::from(1) {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// The alerts table columns that only some tables have.
#[derive(Clone, Copy)]
struct AlertColumns {
    iteration: bool,
    lower: bool,
    upper: bool,
}

impl AlertColumns {
    fn html_header_cells(self, html: &mut String) {
        if self.iteration {
            html.push_str("<th>Iteration</th>");
        }
        html.push_str("<th>Benchmark</th>");
        html.push_str("<th>Measure<br />Units</th>");
        html.push_str("<th>View</th>");
        html.push_str("<th>Benchmark Result<br />(Result Δ%)</th>");
        if self.lower {
            html.push_str("<th>Lower Boundary<br />(Limit %)</th>");
        }
        if self.upper {
            html.push_str("<th>Upper Boundary<br />(Limit %)</th>");
        }
    }
}

impl BitOr for AlertColumns {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self {
            iteration: self.iteration || rhs.iteration,
            lower: self.lower || rhs.lower,
            upper: self.upper || rhs.upper,
        }
    }
}

fn value_cell(
    html: &mut String,
    value: OrderedFloat<f64>,
    baseline: Option<OrderedFloat<f64>>,
    factor: OrderedFloat<f64>,
    units_symbol: &str,
    bold: bool,
) {
    fn value_cell_inner(
        value: OrderedFloat<f64>,
        baseline: Option<OrderedFloat<f64>>,
        factor: OrderedFloat<f64>,
        units_symbol: &str,
    ) -> String {
        let mut cell = Units::format_float((value / factor).into());
        if !units_symbol.is_empty() {
            cell.push_str(&format!(" {units_symbol}"));
        }

        if let Some(baseline) = baseline {
            let percent = signed_percent(percent_difference(value, baseline));
            let baseline = Units::format_float((baseline / factor).into());
            cell.push_str("<br />");
            cell.push_str("<details>");
            cell.push_str("<summary>");
            cell.push_str(&format!("({percent})"));
            cell.push_str("</summary>");
            cell.push_str(&format!("Baseline: {baseline}"));
            if !units_symbol.is_empty() {
                cell.push_str(&format!(" {units_symbol}"));
            }
            cell.push_str("</details>");
        }

        cell
    }

    html.push_str("<td>");
    if bold {
        html.push_str(&format!(
            "<b>{}</b>",
            value_cell_inner(value, baseline, factor, units_symbol)
        ));
    } else {
        html.push_str(&value_cell_inner(value, baseline, factor, units_symbol));
    }
    html.push_str("</td>");
}

/// A result, aligned right with its digits in a fixed width.
fn result_cell(
    html: &mut String,
    value: OrderedFloat<f64>,
    factor: OrderedFloat<f64>,
    units_symbol: &str,
    bold: bool,
) {
    aligned_cell(
        html,
        &format!("<code>{}</code>", with_units(value / factor, units_symbol)),
        bold,
    );
}

/// The change from the baseline, which opens to the baseline.
fn delta_cell(
    html: &mut String,
    value: OrderedFloat<f64>,
    baseline: Option<OrderedFloat<f64>>,
    factor: OrderedFloat<f64>,
    units_symbol: &str,
    bold: bool,
) {
    let Some(baseline) = baseline else {
        html.push_str(EMPTY_CELL);
        return;
    };
    aligned_cell(
        html,
        &format!(
            "<details><summary><code>{percent}</code></summary>Baseline: <code>{baseline}</code></details>",
            percent = signed_percent(percent_difference(value, baseline)),
            baseline = with_units(baseline / factor, units_symbol),
        ),
        bold,
    );
}

/// A limit and the result as a percent of it.
fn boundary_cell(
    html: &mut String,
    limit: Option<(OrderedFloat<f64>, OrderedFloat<f64>)>,
    factor: OrderedFloat<f64>,
    units_symbol: &str,
    bold: bool,
) {
    let Some((limit, percent)) = limit else {
        html.push_str(EMPTY_CELL);
        return;
    };
    aligned_cell(
        html,
        &format!(
            "<code>{limit}</code><br /><code>({percent}%)</code>",
            limit = with_units(limit / factor, units_symbol),
            percent = Units::format_float(percent.into()),
        ),
        bold,
    );
}

/// A cell aligned right, which GitHub keeps.
fn aligned_cell(html: &mut String, content: &str, bold: bool) {
    if bold {
        html.push_str(&format!(r#"<td align="right"><b>{content}</b></td>"#));
    } else {
        html.push_str(&format!(r#"<td align="right">{content}</td>"#));
    }
}

fn with_units(value: OrderedFloat<f64>, units_symbol: &str) -> String {
    let value = Units::format_float(value.into());
    if units_symbol.is_empty() {
        value
    } else {
        format!("{value} {units_symbol}")
    }
}

/// Whether a change is `better` or `worse` toward the direction that is better, or `None` for a
/// change that shows as zero.
fn better_or_worse(change: OrderedFloat<f64>, better: MeasureBetter) -> Option<&'static str> {
    let shown = (change.0 * 100.0).round();
    if shown == 0.0 {
        return None;
    }
    let better = match better {
        MeasureBetter::Lower => shown < 0.0,
        MeasureBetter::Higher => shown > 0.0,
    };
    Some(if better { "better" } else { "worse" })
}

/// A percent with its sign, `+` for a rise.
fn signed_percent(percent: OrderedFloat<f64>) -> String {
    let plus = if percent > 0.0.into() { "+" } else { "" };
    format!("{plus}{}%", Units::format_float(percent.into()))
}

/// The percent difference between a value and its baseline, as a share of the baseline's size,
/// so a value above a negative baseline is a rise.
///
/// Only the baseline has to be non-zero.
/// A value of zero is a `-100.00%` difference from a positive baseline,
/// not a `0.00%` difference.
/// There is no percent difference from a zero baseline (`±∞`)
/// nor from a non-finite value, so fall back to zero.
fn percent_difference(value: OrderedFloat<f64>, baseline: OrderedFloat<f64>) -> OrderedFloat<f64> {
    if baseline.is_normal() && value.is_finite() {
        ((value - baseline) / baseline.abs()) * 100.0
    } else {
        0.0.into()
    }
}

fn lower_limit_cell(
    html: &mut String,
    value: OrderedFloat<f64>,
    lower_limit: Option<OrderedFloat<f64>>,
    factor: OrderedFloat<f64>,
    units_symbol: &str,
    bold: bool,
) {
    let Some(limit) = lower_limit else {
        html.push_str(EMPTY_CELL);
        return;
    };

    let percent = percent_of(limit, value);

    limit_cell(html, limit, percent, factor, units_symbol, bold);
}

fn upper_limit_cell(
    html: &mut String,
    value: OrderedFloat<f64>,
    upper_limit: Option<OrderedFloat<f64>>,
    factor: OrderedFloat<f64>,
    units_symbol: &str,
    bold: bool,
) {
    let Some(limit) = upper_limit else {
        html.push_str(EMPTY_CELL);
        return;
    };

    let percent = percent_of(value, limit);

    limit_cell(html, limit, percent, factor, units_symbol, bold);
}

/// The numerator as a percent of the denominator: `100.00%` where they are equal, and under it
/// where the numerator is lower, measured by the denominator's size as the Δ is, so a value
/// under a negative upper limit reads as within it.
///
/// Only the denominator has to be non-zero.
/// A numerator of zero is `0.00%` of a positive denominator.
/// There is no percent of a zero denominator (`±∞`)
/// nor of a non-finite numerator, so fall back to zero.
fn percent_of(numerator: OrderedFloat<f64>, denominator: OrderedFloat<f64>) -> OrderedFloat<f64> {
    if denominator.is_normal() && numerator.is_finite() {
        numerator / denominator.abs() * 100.0
            + if denominator.is_sign_negative() {
                200.0
            } else {
                0.0
            }
    } else {
        0.0.into()
    }
}

fn limit_cell(
    html: &mut String,
    limit: OrderedFloat<f64>,
    percent: OrderedFloat<f64>,
    factor: OrderedFloat<f64>,
    units_symbol: &str,
    bold: bool,
) {
    fn limit_cell_inner(
        limit: OrderedFloat<f64>,
        percent: OrderedFloat<f64>,
        factor: OrderedFloat<f64>,
        units_symbol: &str,
    ) -> String {
        let mut cell = Units::format_float((limit / factor).into());
        if !units_symbol.is_empty() {
            cell.push_str(&format!(" {units_symbol}"));
        }
        let percent = Units::format_float(percent.into());
        cell.push_str(&format!("<br />({percent}%)"));
        cell
    }

    html.push_str("<td>");
    if bold {
        // The two extra line breaks are here to make the text line up
        // with the value cell on GitHub,
        // where the row cells are vertically aligned to each other.
        html.push_str(&format!(
            "<b>{}<br /><br /></b>",
            limit_cell_inner(limit, percent, factor, units_symbol)
        ));
    } else {
        html.push_str(&limit_cell_inner(limit, percent, factor, units_symbol));
    }
    html.push_str("</td>");
}

/// The extent of a value and the limits that print beside it.
fn extent<T>(value: OrderedFloat<f64>, limits: T) -> Extent
where
    T: IntoIterator<Item = Option<OrderedFloat<f64>>>,
{
    Extent::new(value.into(), limits.into_iter().flatten().map(Into::into))
}

#[derive(Clone, Copy)]
pub struct BoundaryLimits {
    extent: Extent,
    baseline: bool,
    lower: bool,
    upper: bool,
}

impl BitOr for BoundaryLimits {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self {
            extent: self.extent | rhs.extent,
            baseline: self.baseline || rhs.baseline,
            lower: self.lower || rhs.lower,
            upper: self.upper || rhs.upper,
        }
    }
}

impl BoundaryLimits {
    /// The extent of the metric's value and every limit its thresholds set,
    /// and whether any of them set a baseline, a lower limit, or an upper limit.
    fn of(report_metric: &JsonReportMetric) -> Self {
        let limits = report_metric
            .boundaries
            .iter()
            .flat_map(|check| [check.boundary.lower_limit, check.boundary.upper_limit]);
        Self {
            extent: extent(report_metric.value, limits),
            baseline: report_metric
                .boundaries
                .iter()
                .any(|check| check.boundary.baseline.is_some()),
            lower: report_metric
                .boundaries
                .iter()
                .any(|check| check.boundary.lower_limit.is_some()),
            upper: report_metric
                .boundaries
                .iter()
                .any(|check| check.boundary.upper_limit.is_some()),
        }
    }

    fn has_limit(self) -> bool {
        self.lower || self.upper
    }

    /// The group's cells for a result or a sub-row with nothing to draw in it.
    fn html_empty_cells(self, html: &mut String) {
        html.push_str(EMPTY_CELL);
        html.push_str(EMPTY_CELL);
        if self.baseline {
            html.push_str(EMPTY_CELL);
            html.push_str(EMPTY_CELL);
        }
        if self.lower {
            html.push_str(EMPTY_CELL);
        }
        if self.upper {
            html.push_str(EMPTY_CELL);
        }
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        BmfVersion, DateTime, JsonBranch, JsonHead, JsonProject, JsonReport, JsonReportCounts,
        JsonTestbed,
        project::{
            GitHubLinkStatus, Visibility,
            boundary::BoundaryLimit,
            report::{
                Adapter, JsonReportResults, JsonReportWarning, ReportWarningAction,
                ReportWarningResource,
            },
        },
    };
    use hegel::{TestCase, generators as gs};
    use ordered_float::OrderedFloat;
    use url::Url;

    use crate::{
        GitHubApi, MAX_LENGTH, ReportComment, SubAdapter, TRUNCATED_NOTICE,
        column::tests::{long_reports, small_report, sparse_report},
        model, percent_difference, percent_of, value_cell,
    };

    const CONSOLE_URL: &str = "https://bencher.example.com";

    pub(crate) fn json_report(visibility: Visibility) -> JsonReport {
        let project_uuid = "11111111-1111-1111-1111-111111111111".parse().unwrap();
        JsonReport {
            uuid: "00000000-0000-0000-0000-000000000000".parse().unwrap(),
            user: None,
            project_key: None,
            ci_access: None,
            project: JsonProject {
                uuid: project_uuid,
                organization: "22222222-2222-2222-2222-222222222222".parse().unwrap(),
                name: "My Project".parse().unwrap(),
                slug: "my-project".parse().unwrap(),
                url: None,
                github_link: None,
                visibility,
                bmf_version: BmfVersion::default(),
                created: DateTime::TEST,
                modified: DateTime::TEST,
                claimed: Some(DateTime::TEST),
            },
            branch: JsonBranch {
                uuid: "33333333-3333-3333-3333-333333333333".parse().unwrap(),
                project: project_uuid,
                name: "main".parse().unwrap(),
                slug: "main".parse().unwrap(),
                head: JsonHead {
                    uuid: "44444444-4444-4444-4444-444444444444".parse().unwrap(),
                    start_point: None,
                    version: None,
                    created: DateTime::TEST,
                    replaced: None,
                },
                created: DateTime::TEST,
                modified: DateTime::TEST,
                archived: None,
            },
            testbed: JsonTestbed {
                uuid: "55555555-5555-5555-5555-555555555555".parse().unwrap(),
                project: project_uuid,
                name: "localhost".parse().unwrap(),
                slug: "localhost".parse().unwrap(),
                #[cfg(feature = "plus")]
                spec: None,
                created: DateTime::TEST,
                modified: DateTime::TEST,
                archived: None,
            },
            start_time: DateTime::TEST,
            end_time: DateTime::TEST,
            bmf_version: None,
            adapter: Adapter::Magic,
            parse_outcome: None,
            results: Some(Vec::new()),
            alerts: Some(Vec::new()),
            counts: JsonReportCounts::default(),
            warnings: None,
            #[cfg(feature = "plus")]
            job: None,
            #[cfg(feature = "plus")]
            license: None,
            #[cfg(feature = "plus")]
            artifacts: None,
            #[cfg(feature = "plus")]
            profile: None,
            created: DateTime::TEST,
        }
    }

    pub(crate) fn report_comment(visibility: Visibility) -> ReportComment {
        report_comment_for(json_report(visibility))
    }

    pub(crate) fn report_comment_for(report: JsonReport) -> ReportComment {
        report_comment_at(CONSOLE_URL, report)
    }

    fn report_comment_at(console_url: &str, report: JsonReport) -> ReportComment {
        ReportComment::new(
            console_url.parse().unwrap(),
            report,
            SubAdapter {
                build_time: false,
                file_size: false,
            },
            "cli".to_owned(),
        )
    }

    pub(crate) fn job_report() -> JsonReport {
        JsonReport {
            #[cfg(feature = "plus")]
            job: Some("12121212-1212-1212-1212-121212121212".parse().unwrap()),
            ..json_report(Visibility::Public)
        }
    }

    /// One iteration with two measures of one benchmark: one that named a point
    /// estimate and one that named only a percentile.
    ///
    /// Built from JSON rather than constructors because the absent deprecated
    /// `metric` is the wire shape under test.
    pub(crate) fn value_less_results() -> JsonReportResults {
        let date = serde_json::to_value(DateTime::TEST).unwrap();
        let measure = |uuid: &str, name: &str, slug: &str| {
            serde_json::json!({
                "uuid": uuid,
                "project": "11111111-1111-1111-1111-111111111111",
                "name": name,
                "slug": slug,
                "units": "nanoseconds (ns)",
                "created": date,
                "modified": date,
                "archived": null,
            })
        };
        serde_json::from_value(serde_json::json!([[{
            "iteration": 0,
            "benchmark": {
                "uuid": "66666666-6666-6666-6666-666666666666",
                "project": "11111111-1111-1111-1111-111111111111",
                "name": "bench",
                "slug": "bench",
                "created": date,
                "modified": date,
                "archived": null,
            },
            "variant": {
                "uuid": "77777777-7777-7777-7777-777777777777",
                "parameters": {},
            },
            "measures": [
                {
                    "measure": measure("88888888-8888-8888-8888-888888888888", "Latency", "latency"),
                    "metrics": [{
                        "uuid": "99999999-9999-9999-9999-999999999999",
                        "name": "value",
                        "value": 1.0,
                        "boundaries": [],
                    }],
                    "metric": {
                        "uuid": "99999999-9999-9999-9999-999999999999",
                        "value": 1.0,
                        "lower_value": null,
                        "upper_value": null,
                    },
                    "threshold": null,
                    "boundary": null,
                },
                {
                    "measure": measure("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa", "Throughput", "throughput"),
                    "metrics": [{
                        "uuid": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
                        "name": "p99",
                        "value": 2.0,
                        "boundaries": [],
                    }],
                    "threshold": null,
                    "boundary": null,
                },
            ],
        }]]))
        .unwrap()
    }

    const NAMED_ALERT_PROJECT: &str = "11111111-1111-1111-1111-111111111111";
    const NAMED_ALERT_BENCHMARK: &str = "66666666-6666-6666-6666-666666666666";
    const NAMED_ALERT_VARIANT: &str = "77777777-7777-7777-7777-777777777777";
    const NAMED_ALERT_BARE: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
    const NAMED_ALERT_UUID: &str = "ffffffff-ffff-ffff-ffff-ffffffffffff";

    /// A report whose `latency` measure is checked by a bare threshold that did not
    /// breach, beside a `p99` threshold that did.
    ///
    /// Built from JSON because the wire shape is what is under test: the singular
    /// fields carry the bare threshold, and the alert carries the `p99` one.
    pub(crate) fn named_alert_report() -> JsonReport {
        let mut report = json_report(Visibility::Public);
        report.results = Some(serde_json::from_value(named_alert_results()).unwrap());
        // The only alert is the `p99` threshold's, on a row this table never draws.
        report.alerts = Some(
            serde_json::from_value(named_alert_alerts(&report.branch, &report.testbed)).unwrap(),
        );
        report
    }

    fn named_alert_date() -> serde_json::Value {
        serde_json::to_value(DateTime::TEST).unwrap()
    }

    fn named_alert_benchmark() -> serde_json::Value {
        serde_json::json!({
            "uuid": NAMED_ALERT_BENCHMARK,
            "project": NAMED_ALERT_PROJECT,
            "name": "bench",
            "slug": "bench",
            "created": named_alert_date(),
            "modified": named_alert_date(),
            "archived": null,
        })
    }

    fn named_alert_measure() -> serde_json::Value {
        serde_json::json!({
            "uuid": "88888888-8888-8888-8888-888888888888",
            "project": NAMED_ALERT_PROJECT,
            "name": "Latency",
            "slug": "latency",
            "units": "nanoseconds (ns)",
            "created": named_alert_date(),
            "modified": named_alert_date(),
            "archived": null,
        })
    }

    /// The bare threshold, as the deprecated singular `threshold` field carries it.
    fn named_alert_bare_threshold() -> serde_json::Value {
        serde_json::json!({
            "uuid": NAMED_ALERT_BARE,
            "project": NAMED_ALERT_PROJECT,
            "model": {
                "uuid": "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee",
                "test": "t_test",
                "min_sample_size": null,
                "max_sample_size": null,
                "window": null,
                "lower_boundary": null,
                "upper_boundary": 0.98,
                "created": named_alert_date(),
                "replaced": null,
            },
            "created": named_alert_date(),
        })
    }

    /// One benchmark whose `latency` `value` row the bare threshold checked and
    /// accepted: 1.0 sits well inside its upper limit of 100.0.
    pub(crate) fn named_alert_results() -> serde_json::Value {
        let boundary = serde_json::json!({
            "baseline": 1.0,
            "lower_limit": null,
            "upper_limit": 100.0,
        });
        serde_json::json!([[{
            "iteration": 0,
            "benchmark": named_alert_benchmark(),
            "variant": {
                "uuid": NAMED_ALERT_VARIANT,
                "parameters": {},
            },
            "measures": [{
                "measure": named_alert_measure(),
                "metrics": [{
                    "uuid": "99999999-9999-9999-9999-999999999999",
                    "name": "value",
                    "value": 1.0,
                    "boundaries": [{
                        "threshold": named_alert_bare_threshold(),
                        "boundary": boundary,
                    }],
                }],
                "metric": {
                    "uuid": "99999999-9999-9999-9999-999999999999",
                    "value": 1.0,
                    "lower_value": null,
                    "upper_value": null,
                },
                "threshold": named_alert_bare_threshold(),
                "boundary": boundary,
            }],
        }]])
    }

    /// One alert, from a `p99` threshold that is not the one the singular fields
    /// describe, on the same benchmark and measure.
    fn named_alert_alerts(branch: &JsonBranch, testbed: &JsonTestbed) -> serde_json::Value {
        serde_json::json!([{
            "uuid": NAMED_ALERT_UUID,
            "report": "00000000-0000-0000-0000-000000000000",
            "iteration": 0,
            "benchmark": named_alert_benchmark(),
            "variant": {
                "uuid": NAMED_ALERT_VARIANT,
                "benchmark": NAMED_ALERT_BENCHMARK,
                "parameters": {},
                "created": named_alert_date(),
                "modified": named_alert_date(),
                "archived": null,
            },
            "value": 500.0,
            "threshold": {
                "uuid": "dddddddd-dddd-dddd-dddd-dddddddddddd",
                "project": NAMED_ALERT_PROJECT,
                "branch": serde_json::to_value(branch).unwrap(),
                "testbed": serde_json::to_value(testbed).unwrap(),
                "measure": named_alert_measure(),
                "metric": "p99",
                "model": null,
                "created": named_alert_date(),
                "modified": named_alert_date(),
            },
            "boundary": {
                "baseline": 10.0,
                "lower_limit": null,
                "upper_limit": 20.0,
            },
            "limit": "upper",
            "status": "active",
            "created": named_alert_date(),
            "modified": named_alert_date(),
        }])
    }

    /// A report on its own Branch and Testbed, so links from two of them differ.
    pub(crate) fn report_on(uuid: &str, branch: (&str, &str), testbed: (&str, &str)) -> JsonReport {
        let mut report = json_report(Visibility::Public);
        report.uuid = uuid.parse().unwrap();
        let (branch_uuid, branch_slug) = branch;
        report.branch.uuid = branch_uuid.parse().unwrap();
        report.branch.name = branch_slug.parse().unwrap();
        report.branch.slug = branch_slug.parse().unwrap();
        let (testbed_uuid, testbed_slug) = testbed;
        report.testbed.uuid = testbed_uuid.parse().unwrap();
        report.testbed.name = testbed_slug.parse().unwrap();
        report.testbed.slug = testbed_slug.parse().unwrap();
        report
    }

    /// The report with one alert past `limit` in each of its `iterations` iterations.
    pub(crate) fn with_alerts(
        mut report: JsonReport,
        limit: BoundaryLimit,
        iterations: u32,
    ) -> JsonReport {
        let result = named_alert_results()[0][0].clone();
        let mut alert = named_alert_alerts(&report.branch, &report.testbed)[0].clone();
        alert["limit"] = serde_json::to_value(limit).unwrap();
        if limit == BoundaryLimit::Lower {
            alert["boundary"] = serde_json::json!({
                "baseline": 1000.0,
                "lower_limit": 600.0,
                "upper_limit": null,
            });
        }
        let (results, alerts): (Vec<_>, Vec<_>) = (0..iterations)
            .map(|iteration| {
                let mut result = result.clone();
                result["iteration"] = iteration.into();
                let mut alert = alert.clone();
                alert["iteration"] = iteration.into();
                (serde_json::json!([result]), alert)
            })
            .unzip();
        report.results = Some(serde_json::from_value(results.into()).unwrap());
        report.alerts = Some(serde_json::from_value(alerts.into()).unwrap());
        report
    }

    // A measure counts as checked when a threshold wrote a boundary for one of its metrics,
    // whether or not the deprecated singular threshold describes it, so a project whose
    // thresholds are all narrow is not told it has none.
    #[test]
    fn is_checked_reads_the_metrics_boundaries() {
        // The singular threshold is present.
        let report = named_alert_report();
        let comment = report_comment_for(report);
        assert!(comment.has_threshold());
        assert!(comment.missing_threshold.is_empty());

        // No singular threshold, but the metric carries a boundary.
        let mut report = json_report(Visibility::Public);
        let mut results = named_alert_results();
        results[0][0]["measures"][0]["threshold"] = serde_json::Value::Null;
        results[0][0]["measures"][0]["boundary"] = serde_json::Value::Null;
        report.results = Some(serde_json::from_value(results).unwrap());
        let comment = report_comment_for(report);
        assert!(
            comment.has_threshold(),
            "a narrow threshold's boundary is still a check"
        );
        assert!(comment.missing_threshold.is_empty());

        // Neither: no singular threshold and no boundary anywhere.
        let mut report = json_report(Visibility::Public);
        let mut results = named_alert_results();
        results[0][0]["measures"][0]["threshold"] = serde_json::Value::Null;
        results[0][0]["measures"][0]["boundary"] = serde_json::Value::Null;
        results[0][0]["measures"][0]["metrics"][0]["boundaries"] = serde_json::json!([]);
        report.results = Some(serde_json::from_value(results).unwrap());
        let comment = report_comment_for(report);
        assert!(!comment.has_threshold());
        assert_eq!(
            comment.missing_threshold.len(),
            1,
            "the unchecked measure is named"
        );
    }

    // A plot starts 4 weeks before its report, or at the report when no time that early exists.
    #[test]
    fn a_plot_starts_four_weeks_before_its_report_or_at_it() {
        const FOUR_WEEKS_MILLIS: i64 = 4 * 7 * 24 * 60 * 60 * 1000;

        let earliest = DateTime::from(chrono::DateTime::<chrono::Utc>::MIN_UTC);
        for (report_start, history) in [(DateTime::TEST, FOUR_WEEKS_MILLIS), (earliest, 0)] {
            let mut report = named_alert_report();
            report.start_time = report_start;
            let html = report_comment_for(report).html(false, None);
            let start_time = report_start.timestamp_millis() - history;
            assert!(
                html.contains(&format!("start_time={start_time}&")),
                "the plot starts at {start_time}: {html}"
            );
        }
    }

    // An alert from a threshold the singular fields do not describe never lands on
    // the `value` cell. The bare threshold did not breach, so the row draws no alert
    // although the report carries one for the same benchmark and measure.
    #[test]
    fn find_alert_ignores_another_threshold_s_alert() {
        let html = report_comment_for(named_alert_report()).html(false, None);
        // The alerts table above carries the `p99` alert; only the benchmark table
        // below is under test.
        let (_, benchmark_table) = html
            .split_once("Click to view all benchmark results")
            .expect("the comment carries the benchmark table");

        assert!(
            benchmark_table.contains(r#"<td align="right"><code>1.00 ns</code></td>"#),
            "the value cell is drawn plain: {benchmark_table}"
        );
        assert!(
            !benchmark_table.contains("<b><code>1.00 ns"),
            "the value the bare threshold accepted is not styled as alerting: {benchmark_table}"
        );
        assert!(
            !benchmark_table.contains("<b><code>100.00 ns"),
            "and its upper limit is not flagged as crossed: {benchmark_table}"
        );
        assert!(
            !benchmark_table.contains("/alerts/"),
            "the other threshold's alert does not badge the row: {benchmark_table}"
        );
    }

    // A measure that named no point estimate reaches the comment with the deprecated
    // `metric` absent. Its column group is its default metric, so its value is drawn,
    // and rendering neither panics nor invents a zero.
    #[test]
    fn report_table_value_less_measure() {
        let mut report = json_report(Visibility::Public);
        report.results = Some(value_less_results());

        let html = report_comment_for(report).html(false, None);
        assert!(
            html.contains(">Latency</a></th>"),
            "unexpected table: {html}"
        );
        assert!(
            html.contains(r#"<td align="right"><code>1.00 ns</code></td>"#),
            "unexpected table: {html}"
        );
        assert!(
            html.contains(">Throughput: p99</a></th>"),
            "the measure that named only `p99` shows it: {html}"
        );
        assert!(
            html.contains(r#"<td align="right"><code>2.00 ns</code></td>"#),
            "unexpected table: {html}"
        );
        // It is still a measure of this report, so the threshold warning names it.
        assert!(
            html.contains("/measures/throughput\">Throughput"),
            "unexpected report: {html}"
        );
    }

    pub(crate) fn warning(
        resource: ReportWarningResource,
        action: ReportWarningAction,
        count: u32,
    ) -> JsonReportWarning {
        JsonReportWarning {
            resource,
            action,
            count,
        }
    }

    fn with_warnings(mut report: JsonReport) -> JsonReport {
        report.bmf_version = Some(BmfVersion::V1);
        report.warnings = Some(vec![
            warning(
                ReportWarningResource::Benchmark,
                ReportWarningAction::Skip,
                3,
            ),
            warning(
                ReportWarningResource::Measure,
                ReportWarningAction::Ignore,
                1,
            ),
            warning(
                ReportWarningResource::Threshold,
                ReportWarningAction::Skip,
                2,
            ),
        ]);
        report
    }

    const WARNINGS_SECTION: &str = r#"<details><summary>⚠️ Warnings (6)</summary><br /><table><thead><tr><th>Resource</th><th>Action</th><th>Count</th><th>Hint</th></tr></thead><tbody><tr><td>Benchmark</td><td>Skipped</td><td>3</td><td></td></tr><tr><td>Measure</td><td>Ignored</td><td>1</td><td></td></tr><tr><td>Threshold</td><td>Skipped</td><td>2</td><td>Use the <a href="https://bencher.dev/docs/reference/cli/run/#--threshold-metric"><code>--threshold-metric</code></a> option to specify a Threshold's Metric</td></tr></tbody></table></details>"#;
    const WARNINGS_LINES: &str = "\n\nWarnings:\n- 3 benchmarks skipped\n- 1 measure ignored\n- 2 thresholds skipped: name the metric to check with --threshold-metric";

    // Kills warnings missing from the run output or the comment, out of their place after the
    // results and the tables, a summary that counts the rows rather than summing their counts,
    // a plural on a count of 1 or none on others, swapped actions, table cells without the
    // console's capitalized labels, and a skipped threshold without its hint or a Hint column.
    #[test]
    fn warnings_follow_the_results_and_the_tables() {
        let comment = report_comment_for(with_warnings(named_alert_report()));

        let human = comment.human();
        let (results, warnings) = human.split_once(WARNINGS_LINES).expect(&human);
        assert!(
            results.contains("View results:\n- bench (Latency): "),
            "{human}"
        );
        assert!(warnings.starts_with("\n\nView alerts:\n"), "{human}");

        let html = comment.html(false, None);
        assert!(
            html.contains(&format!(
                "</table></details>{WARNINGS_SECTION}<a href=\"https://bencher.example.com/console/projects/my-project/reports/"
            )),
            "{html}"
        );
    }

    // Kills warnings dropped from a report with no benchmarks, where they say why, a truncated
    // comment that keeps the collapsible section or drops the total, and a section or a total
    // for a report whose warnings are empty.
    #[test]
    fn warnings_show_without_benchmarks_and_only_when_present() {
        let comment = report_comment_for(with_warnings(json_report(Visibility::Public)));
        let human = comment.human();
        assert!(
            human.contains(&format!("No benchmarks found!{WARNINGS_LINES}")),
            "{human}"
        );
        let html = comment.html(false, None);
        assert!(
            html.contains(&format!(
                "No benchmarks found!</h3></blockquote>{WARNINGS_SECTION}"
            )),
            "{html}"
        );

        let truncated = report_comment_for(with_warnings(named_alert_report()))
            .html_with_max_length(false, None, 0);
        assert!(truncated.contains(TRUNCATED_NOTICE), "{truncated}");
        assert!(
            truncated.contains("1 Alert</h3><p>⚠️ Warnings (6)</p><a href="),
            "{truncated}"
        );
        assert_eq!(truncated.matches("Warnings").count(), 1, "{truncated}");

        let mut report = named_alert_report();
        report.warnings = Some(Vec::new());
        let comment = report_comment_for(report);
        assert!(!comment.human().contains("Warnings"));
        assert!(!comment.html(false, None).contains("Warnings"));
        assert!(
            !comment
                .html_with_max_length(false, None, 0)
                .contains("Warnings")
        );
    }

    // Kills a hint on every threshold warning or on every skip, rather than only on a skipped
    // threshold.
    #[test]
    fn only_a_skipped_threshold_carries_the_hint() {
        let mut report = json_report(Visibility::Public);
        report.bmf_version = Some(BmfVersion::V1);
        report.warnings = Some(vec![
            warning(
                ReportWarningResource::Benchmark,
                ReportWarningAction::Skip,
                1,
            ),
            warning(
                ReportWarningResource::Threshold,
                ReportWarningAction::Ignore,
                1,
            ),
        ]);
        let comment = report_comment_for(report);

        let human = comment.human();
        assert!(
            human.ends_with("Warnings:\n- 1 benchmark skipped\n- 1 threshold ignored"),
            "{human}"
        );
        let html = comment.html(false, None);
        assert!(!html.contains("--threshold-metric"), "{html}");
        assert_eq!(html.matches("<td></td></tr>").count(), 2, "{html}");
    }

    // Kills a hint on a skipped threshold of a report read at BMF version 0, or of one from a
    // server that sends no version, where `--threshold-metric` is refused.
    #[test]
    fn the_hint_shows_only_at_bmf_version_1() {
        for bmf_version in [Some(BmfVersion::V0), None] {
            let mut report = with_warnings(named_alert_report());
            report.bmf_version = bmf_version;
            let comment = report_comment_for(report);

            let human = comment.human();
            assert!(
                human.contains("\n\nWarnings:\n- 3 benchmarks skipped\n- 1 measure ignored\n- 2 thresholds skipped\n\nView alerts:\n"),
                "{bmf_version:?}: {human}"
            );
            let html = comment.html(false, None);
            assert!(
                !html.contains("--threshold-metric"),
                "{bmf_version:?}: {html}"
            );
            assert!(
                html.contains("<tr><td>Threshold</td><td>Skipped</td><td>2</td><td></td></tr>"),
                "{bmf_version:?}: {html}"
            );
        }
    }

    // Kills a skipped threshold that says nothing of the limit once the report has the 512 checks
    // that it takes to reach it, one that names it with fewer, or for another warning, and a limit
    // that takes the place of the other hint.
    #[test]
    fn a_skipped_threshold_names_the_limit_once_it_can_be_the_reason() {
        for (bmf_version, metric_hint, metric_html) in [
            (BmfVersion::V0, "", ""),
            (
                BmfVersion::V1,
                "name the metric to check with --threshold-metric, and ",
                "option to specify a Threshold's Metric. ",
            ),
        ] {
            for (checks, limit) in [(511, false), (512, true)] {
                let mut report = with_warnings(named_alert_report());
                report.bmf_version = Some(bmf_version);
                let mut left = checks;
                for metric in report
                    .results
                    .iter_mut()
                    .flatten()
                    .flatten()
                    .flat_map(|result| &mut result.measures)
                    .flat_map(|measure| &mut measure.metrics)
                {
                    if let Some(boundary) = metric.boundaries.first().cloned() {
                        metric.boundaries = vec![boundary; std::mem::take(&mut left)];
                    }
                }
                let comment = report_comment_for(report);

                let human = comment.human();
                let line = format!(
                    "- 2 thresholds skipped: {metric_hint}all checks of a report compare at most 4,194,304 results\n"
                );
                assert_eq!(human.contains(&line), limit, "{checks}: {human}");
                assert_eq!(human.matches("4,194,304").count(), usize::from(limit));
                let html = comment.html(false, None);
                let cell = format!(
                    "{metric_html}All checks of a Report compare at most 4,194,304 results</td></tr></tbody>"
                );
                assert_eq!(html.contains(&cell), limit, "{checks}: {html}");
                assert_eq!(html.matches("4,194,304").count(), usize::from(limit));
            }
        }
    }

    // Kills a count of unread warnings dropped from the run output, dropped when the report
    // holds no warning it can read, printed when there is none, or shown in the comment.
    #[test]
    fn the_run_output_counts_the_warnings_it_cannot_read() {
        let unread = "- 4 more warnings: upgrade the CLI to read them";
        let comment =
            report_comment_for(with_warnings(named_alert_report())).with_unread_warnings(4);
        let human = comment.human();
        assert!(
            human.contains(&format!("{WARNINGS_LINES}\n{unread}\n\nView alerts:\n")),
            "{human}"
        );
        let html = comment.html(false, None);
        assert!(html.contains(WARNINGS_SECTION), "{html}");
        assert!(!html.contains("more warning"), "{html}");

        let comment = report_comment_for(json_report(Visibility::Public)).with_unread_warnings(1);
        let human = comment.human();
        assert!(
            human.contains(
                "No benchmarks found!\n\nWarnings:\n- 1 more warning: upgrade the CLI to read them"
            ),
            "{human}"
        );
        assert!(!comment.html(false, None).contains("Warnings"));

        let comment = report_comment_for(json_report(Visibility::Public)).with_unread_warnings(0);
        assert!(!comment.human().contains("Warnings"));
    }

    #[test]
    fn pending_report_replaces_no_benchmarks_warning() {
        let comment = report_comment_for(job_report()).with_pending(true);

        let human = comment.human();
        assert!(
            human.contains("\n\nResults pending until the remote job finishes."),
            "{human}"
        );
        assert!(!human.contains("No benchmarks found"), "{human}");

        let html = comment.html(false, None);
        assert!(
            html.contains(
                "<blockquote><h3>Results pending until the remote job finishes.</h3></blockquote>"
            ),
            "{html}"
        );
        assert!(!html.contains("No benchmarks found"), "{html}");
    }

    #[test]
    fn finished_job_without_results_keeps_no_benchmarks_warning() {
        let comment = report_comment_for(job_report()).with_pending(false);

        let human = comment.human();
        assert!(
            human.contains("\n\nWARNING: No benchmarks found!"),
            "{human}"
        );
        assert!(!human.contains("Results pending"), "{human}");

        let html = comment.html(false, None);
        assert!(
            html.contains("<blockquote><h3>⚠️ WARNING: No benchmarks found!</h3></blockquote>"),
            "{html}"
        );
        assert!(!html.contains("Results pending"), "{html}");
    }

    // A public project's report table opens the console, and the branch row drops its head.
    #[test]
    fn report_table_public_project() {
        let html = report_comment(Visibility::Public).html(false, None);
        let project = r#"<tr><td>Project</td><td><a href="https://bencher.example.com/console/projects/my-project">My Project</a></td></tr>"#;
        let branch = r#"<tr><td>Branch</td><td><a href="https://bencher.example.com/console/projects/my-project/branches/main">main</a></td></tr>"#;
        let testbed = r#"<tr><td>Testbed</td><td><a href="https://bencher.example.com/console/projects/my-project/testbeds/localhost">localhost</a></td></tr>"#;
        let project_pos = html.find(project).expect("missing project row");
        let branch_pos = html.find(branch).expect("missing branch row");
        let testbed_pos = html.find(testbed).expect("missing testbed row");
        assert!(project_pos < branch_pos);
        assert!(branch_pos < testbed_pos);
    }

    // A private project's report table opens the console, and the testbed row drops its spec.
    #[cfg(feature = "plus")]
    #[test]
    fn report_table_private_project() {
        let mut report = json_report(Visibility::Private);
        report.testbed.spec = Some(json_spec());
        let html = report_comment_for(report).html(false, None);
        let project = r#"<tr><td>Project</td><td><a href="https://bencher.example.com/console/projects/my-project">My Project</a></td></tr>"#;
        let branch = r#"<tr><td>Branch</td><td><a href="https://bencher.example.com/console/projects/my-project/branches/main">main</a></td></tr>"#;
        let testbed = r#"<tr><td>Testbed</td><td><a href="https://bencher.example.com/console/projects/my-project/testbeds/localhost">localhost</a></td></tr>"#;
        let project_pos = html.find(project).expect("missing project row");
        let branch_pos = html.find(branch).expect("missing branch row");
        let testbed_pos = html.find(testbed).expect("missing testbed row");
        assert!(project_pos < branch_pos);
        assert!(branch_pos < testbed_pos);
    }

    /// The report, with a profile that Bencher took.
    #[cfg(feature = "plus")]
    pub(crate) fn with_profile(report: JsonReport) -> JsonReport {
        let profile = serde_json::from_value(serde_json::json!({
            "artifact": {
                "uuid": "cdcdcdcd-cdcd-cdcd-cdcd-cdcdcdcdcdcd",
                "iteration": 1,
                "path": "profile.pprof",
                "kind": "pprof",
                "size": 1,
                "digest": format!("sha256:{}", "0".repeat(64)),
                "profile": true,
                "created": DateTime::TEST,
            },
            "missing_base": "none_before",
        }))
        .unwrap();
        JsonReport {
            profile: Some(profile),
            ..report
        }
    }

    // Kills a report table that leaves the profile out, links it anywhere but the report's
    // section, or names one that Bencher did not take, and a truncated comment that drops it.
    #[cfg(feature = "plus")]
    #[test]
    fn report_table_links_the_profile() {
        let row = r#"<tr><td>Profile</td><td><a href="https://bencher.example.com/console/projects/my-project/reports/00000000-0000-0000-0000-000000000000#profile">Whole run</a></td></tr></table>"#;
        let comment = report_comment_for(with_profile(named_alert_report()));
        for html in [
            comment.html(false, None),
            comment.html_with_max_length(false, None, 0),
        ] {
            assert_eq!(html.matches(row).count(), 1, "{html}");
        }
        let html = report_comment_for(named_alert_report()).html(false, None);
        assert!(!html.contains("Profile"), "{html}");
    }

    #[cfg(feature = "plus")]
    fn json_spec() -> bencher_json::JsonSpec {
        let date = serde_json::to_value(DateTime::TEST).unwrap();
        serde_json::from_value(serde_json::json!({
            "uuid": "abababab-abab-abab-abab-abababababab",
            "name": "Spec",
            "slug": "spec",
            "os": "linux",
            "architecture": "x86_64",
            "sandbox": null,
            "cpu": 2,
            "memory": 0x0001_0000_0000i64,
            "disk": 0x0002_8000_0000i64,
            "network": false,
            "fallback": null,
            "created": date,
            "modified": date,
            "archived": null,
        }))
        .unwrap()
    }

    /// Every link in the HTML, in order.
    fn hrefs(html: &str) -> Vec<Url> {
        html.split("href=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .map(|href| href.parse().unwrap())
            .collect()
    }

    fn query_keys(url: &Url) -> Vec<String> {
        url.query_pairs().map(|(key, _)| key.into_owned()).collect()
    }

    /// The keys every plot link carries, without the line an alert's link adds.
    fn plot_query_keys(url: &Url) -> Vec<String> {
        query_keys(url)
            .into_iter()
            .filter(|key| key != "metrics" && key != "parameters")
            .collect()
    }

    fn query_values(url: &Url, key: &str) -> Vec<String> {
        url.query_pairs()
            .filter(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
            .collect()
    }

    /// The alert's plot links: the alerts table's, then the run output's.
    fn alert_plot_links(report: JsonReport) -> Vec<Url> {
        let comment = report_comment_for(report);
        let html = comment.html(false, None);
        let (alerts_table, _) = html
            .split_once("Click to view all benchmark results")
            .expect("the comment carries the benchmark table");
        let mut links = hrefs(alerts_table)
            .into_iter()
            .filter(|url| url.path() == "/perf/my-project")
            .collect::<Vec<_>>();
        let human = comment.human();
        let (_, alerts) = human.split_once("View alerts:").expect(&human);
        links.extend(
            alerts
                .lines()
                .filter_map(|line| line.split_once("): "))
                .map(|(_, link)| link.parse::<Url>().unwrap()),
        );
        assert_eq!(links.len(), 2, "{links:#?}");
        links
    }

    fn report_with_alert(edit: impl FnOnce(&mut serde_json::Value)) -> JsonReport {
        let mut report = named_alert_report();
        let mut alerts = named_alert_alerts(&report.branch, &report.testbed);
        edit(&mut alerts[0]);
        report.alerts = Some(serde_json::from_value(alerts).unwrap());
        report
    }

    // An alert's plot links open on the line that alerted: its threshold's metric and
    // its variant's parameter set, as Explore reads them. The benchmark table's link
    // covers every line of its row, so it carries neither, even on the row that alerted.
    #[test]
    fn alert_plot_links_open_the_alerted_line() {
        let report = report_with_alert(|alert| {
            alert["variant"]["parameters"] = serde_json::json!({"size_mb": 16, "op": "read"});
            alert["threshold"]["uuid"] = serde_json::json!(NAMED_ALERT_BARE);
        });
        let html = report_comment_for(report.clone()).html(false, None);
        for link in alert_plot_links(report) {
            assert_eq!(query_values(&link, "metrics"), ["p99"], "{link}");
            assert_eq!(
                query_values(&link, "parameters"),
                [r#"{"op":"read","size_mb":16}"#],
                "{link}"
            );
        }

        let (_, benchmark_table) = html
            .split_once("Click to view all benchmark results")
            .expect("the comment carries the benchmark table");
        let plots = hrefs(benchmark_table)
            .into_iter()
            .filter(|url| url.path() == "/perf/my-project")
            .collect::<Vec<_>>();
        assert_eq!(plots.len(), 1, "{plots:#?}");
        for plot in plots {
            assert_eq!(query_keys(&plot), PLOT_QUERY_KEYS, "{plot}");
        }
        assert!(
            benchmark_table.contains("/alerts/"),
            "the row draws its alert: {benchmark_table}"
        );
    }

    // A variant with no parameters adds no set, and a threshold that names no metric
    // checks `value`.
    #[test]
    fn alert_plot_links_leave_out_what_the_line_lacks() {
        for link in alert_plot_links(named_alert_report()) {
            assert_eq!(query_values(&link, "metrics"), ["p99"], "{link}");
            assert!(query_values(&link, "parameters").is_empty(), "{link}");
        }

        let report = report_with_alert(|alert| {
            alert["threshold"]["metric"] = serde_json::Value::Null;
        });
        for link in alert_plot_links(report) {
            assert_eq!(query_values(&link, "metrics"), ["value"], "{link}");
            assert!(query_values(&link, "parameters").is_empty(), "{link}");
        }
    }

    fn visibilities() -> Vec<Visibility> {
        vec![
            Visibility::Public,
            #[cfg(feature = "plus")]
            Visibility::Private,
        ]
    }

    const PLOT_QUERY_KEYS: [&str; 8] = [
        "branches",
        "heads",
        "testbeds",
        "benchmarks",
        "measures",
        "start_time",
        "end_time",
        "report",
    ];

    // Report, benchmark, measure, threshold, and alert links open their console pages
    // at either visibility, and a threshold link drops its model.
    #[test]
    fn resource_links_open_the_console() {
        for visibility in visibilities() {
            let mut report = named_alert_report();
            report.project.visibility = visibility;
            let links = hrefs(&report_comment_for(report).html(false, None))
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>();
            for expected in [
                "https://bencher.example.com/console/projects/my-project/reports/00000000-0000-0000-0000-000000000000",
                "https://bencher.example.com/console/projects/my-project/benchmarks/bench",
                "https://bencher.example.com/console/projects/my-project/measures/latency",
                // The alert's threshold, from the alerts table.
                "https://bencher.example.com/console/projects/my-project/thresholds/dddddddd-dddd-dddd-dddd-dddddddddddd",
                // The bare threshold, which has a model, from the benchmark table.
                "https://bencher.example.com/console/projects/my-project/thresholds/cccccccc-cccc-cccc-cccc-cccccccccccc",
                "https://bencher.example.com/console/projects/my-project/alerts/ffffffff-ffff-ffff-ffff-ffffffffffff",
            ] {
                assert!(
                    links.iter().any(|link| link == expected),
                    "{visibility:?} missing {expected}: {links:#?}"
                );
            }
        }
    }

    // A public project's plot links, from the benchmark table and the alerts table,
    // open the public plot with the query and no boundary flags.
    #[test]
    fn plot_links_public_project() {
        let html = report_comment_for(named_alert_report()).html(false, None);
        let plots = hrefs(&html)
            .into_iter()
            .filter(|url| !url.path().starts_with("/console/"))
            .collect::<Vec<_>>();
        assert_eq!(plots.len(), 2, "{plots:#?}");
        for plot in plots {
            assert_eq!(plot.path(), "/perf/my-project", "{plot}");
            assert_eq!(plot_query_keys(&plot), PLOT_QUERY_KEYS, "{plot}");
        }
    }

    // A private project's plot links open Explore with the query and no boundary flags.
    #[cfg(feature = "plus")]
    #[test]
    fn plot_links_private_project() {
        let mut report = named_alert_report();
        report.project.visibility = Visibility::Private;
        let html = report_comment_for(report).html(false, None);
        let plots = hrefs(&html)
            .into_iter()
            .filter(|url| url.path().ends_with("/explore"))
            .collect::<Vec<_>>();
        assert_eq!(plots.len(), 2, "{plots:#?}");
        for plot in plots {
            assert_eq!(
                plot.path(),
                "/console/projects/my-project/explore",
                "{plot}"
            );
            assert_eq!(plot_query_keys(&plot), PLOT_QUERY_KEYS, "{plot}");
        }
    }

    // A testbed with a spec puts it in the plot's query, where Explore reads it.
    #[cfg(feature = "plus")]
    #[test]
    fn plot_link_carries_the_testbed_spec() {
        let mut report = named_alert_report();
        report.testbed.spec = Some(json_spec());
        let human = report_comment_for(report).human();
        assert!(
            human.contains("&specs=abababab-abab-abab-abab-abababababab&"),
            "{human}"
        );
    }

    // Create a new Threshold opens the report page, where each line no threshold checks offers its flags.
    #[test]
    fn create_threshold_opens_the_report() {
        for visibility in visibilities() {
            let mut report = json_report(visibility);
            report.results = Some(value_less_results());
            let html = report_comment_for(report).html(false, None);
            assert!(
                html.contains(r#"<a href="https://bencher.example.com/console/projects/my-project/reports/00000000-0000-0000-0000-000000000000">Click here to create a new Threshold</a>"#),
                "{visibility:?}: {html}"
            );
        }
    }

    // `bencher run`'s output: the report opens in the console, and the results and
    // alerts open the public plot.
    #[test]
    fn run_output_public_project() {
        let human = report_comment_for(named_alert_report()).human();
        let lines = human.lines().collect::<Vec<_>>();
        assert_eq!(
            lines.first().copied(),
            Some(
                "View report: https://bencher.example.com/console/projects/my-project/reports/00000000-0000-0000-0000-000000000000"
            ),
            "{human}"
        );
        assert_run_output_plots(&human, "/perf/my-project");
    }

    // `bencher run`'s output for a private project: the results and alerts open Explore.
    #[cfg(feature = "plus")]
    #[test]
    fn run_output_private_project() {
        let mut report = named_alert_report();
        report.project.visibility = Visibility::Private;
        let human = report_comment_for(report).human();
        assert!(
            human.starts_with("View report: https://bencher.example.com/console/projects/my-project/reports/00000000-0000-0000-0000-000000000000\n"),
            "{human}"
        );
        assert_run_output_plots(&human, "/console/projects/my-project/explore");
    }

    // Kills an iteration labeled by its place in the results, which names stored iteration 2
    // "Iteration 1" after an iteration that stored nothing, while its alert says 2.
    #[test]
    fn run_output_labels_each_iteration_by_its_number() {
        let mut report = with_alerts(named_alert_report(), BoundaryLimit::Upper, 3);
        report.results.as_mut().unwrap().remove(1);
        report.alerts.as_mut().unwrap().remove(1);
        let human = report_comment_for(report).human();
        let (_, results) = human.split_once("View results:").expect(&human);
        let (results, alerts) = results.split_once("View alerts:").expect(&human);

        let labels = results
            .lines()
            .filter(|line| line.starts_with("Iteration "))
            .collect::<Vec<_>>();
        assert_eq!(labels, ["Iteration 0:", "Iteration 2:"], "{human}");
        let alert_labels = alerts
            .lines()
            .filter_map(|line| line.split_once(" (Iteration ").map(|(_, rest)| rest))
            .filter_map(|rest| rest.split_once(')').map(|(number, _)| number))
            .collect::<Vec<_>>();
        assert_eq!(alert_labels, ["0", "2"], "{human}");
    }

    fn assert_run_output_plots(human: &str, path: &str) {
        let (_, results) = human.split_once("View results:").expect(human);
        let (results, alerts) = results.split_once("View alerts:").expect(human);
        for section in [results, alerts] {
            let link = section
                .lines()
                .filter(|line| line.starts_with("- bench (Latency"))
                .find_map(|line| line.split_once("): ").map(|(_, link)| link))
                .unwrap_or_else(|| panic!("no plot link: {human}"));
            let url: Url = link.parse().unwrap();
            assert_eq!(url.path(), path, "{human}");
            assert_eq!(plot_query_keys(&url), PLOT_QUERY_KEYS, "{human}");
        }
    }

    // Bencher Cloud links keep their `utm_*` parameters, the docs link of a skipped threshold's
    // hint included.
    #[cfg(feature = "plus")]
    #[test]
    fn cloud_links_keep_utm() {
        let mut report = with_github_link(
            json_report(Visibility::Public),
            Some(GitHubLinkStatus::Unlinked),
        );
        report.results = Some(value_less_results());
        report.bmf_version = Some(BmfVersion::V1);
        report.warnings = Some(vec![warning(
            ReportWarningResource::Threshold,
            ReportWarningAction::Skip,
            1,
        )]);
        let comment = ReportComment::new(
            "https://bencher.dev".parse().unwrap(),
            report,
            SubAdapter {
                build_time: false,
                file_size: false,
            },
            "cli".to_owned(),
        )
        .with_github_api(GitHubApi::GitHubCom);
        let html = comment.html(false, None);
        let utm = "?utm_medium=referral&utm_source=cli&utm_content=comment&utm_campaign=pr%2Bcomments&utm_term=my-project";
        assert!(
            html.contains(&format!(
                r#"<a href="https://bencher.dev/console/projects/my-project/reports/00000000-0000-0000-0000-000000000000{utm}">Click here to create a new Threshold</a>"#
            )),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                r#"<a href="https://bencher.dev/console/projects/my-project/branches/main{utm}">main</a>"#
            )),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                r#"<p><a href="https://bencher.dev/console/projects/my-project/connections{utm}">🔗 Link this project to GitHub</a></p>"#
            )),
            "{html}"
        );
        assert!(
            html.contains(
                r#"<td>Use the <a href="https://bencher.dev/docs/reference/cli/run/?utm_medium=referral&utm_source=cli&utm_content=comment&utm_campaign=pr+comments&utm_term=my-project#--threshold-metric"><code>--threshold-metric</code></a> option"#
            ),
            "{html}"
        );
        // The run output's links carry no `utm_*` parameters.
        let human = comment.human();
        assert!(
            human.ends_with(
                "\n\nLink this project to GitHub: https://bencher.dev/console/projects/my-project/connections"
            ),
            "{human}"
        );
    }

    pub(crate) const CONNECTIONS_URL: &str =
        "https://bencher.example.com/console/projects/my-project/connections";

    pub(crate) fn with_github_link(
        mut report: JsonReport,
        github_link: Option<GitHubLinkStatus>,
    ) -> JsonReport {
        report.project.github_link = github_link;
        report
    }

    /// The comment's line that asks to link the project to GitHub.
    pub(crate) fn github_link_line(label: &str) -> String {
        format!(r#"<p><a href="{CONNECTIONS_URL}">🔗 {label}</a></p>"#)
    }

    // Kills a line for a connected project or an absent status, the labels swapped,
    // a link to anything but the Connections settings,
    // and a run output line that waits on the comment's GitHub API.
    #[test]
    fn github_link_line_by_status() {
        for (github_link, label) in [
            (
                Some(GitHubLinkStatus::Unlinked),
                Some("Link this project to GitHub"),
            ),
            (
                Some(GitHubLinkStatus::Disconnected),
                Some("Reconnect this project to GitHub"),
            ),
            (Some(GitHubLinkStatus::Connected), None),
            (None, None),
        ] {
            let report = with_github_link(json_report(Visibility::Public), github_link);
            for github_api in [GitHubApi::GitHubCom, GitHubApi::Other] {
                let comment = report_comment_for(report.clone()).with_github_api(github_api);
                let html = comment.html(false, None);
                let human = comment.human();
                if let Some(label) = label {
                    assert!(
                        human.ends_with(&format!("\n\n{label}: {CONNECTIONS_URL}")),
                        "{github_link:?} {github_api:?}: {human}"
                    );
                } else {
                    assert!(
                        !human.contains("to GitHub"),
                        "{github_link:?} {github_api:?}: {human}"
                    );
                }
                if let (Some(label), GitHubApi::GitHubCom) = (label, github_api) {
                    assert!(
                        html.contains(&github_link_line(label)),
                        "{github_link:?}: {html}"
                    );
                } else {
                    assert!(
                        !html.contains("to GitHub"),
                        "{github_link:?} {github_api:?}: {html}"
                    );
                }
            }
        }
    }

    // Kills a comment that asks off github.com's API by default, since only the caller knows the API.
    #[test]
    fn github_link_line_off_by_default() {
        let report = with_github_link(
            json_report(Visibility::Public),
            Some(GitHubLinkStatus::Unlinked),
        );
        let html = report_comment_for(report).html(false, None);
        assert!(!html.contains("to GitHub"), "{html}");
    }

    // Kills a link line that skips the claim check, in the comment or in the run output.
    #[test]
    fn unclaimed_project_asks_for_a_claim_only() {
        for github_link in [GitHubLinkStatus::Unlinked, GitHubLinkStatus::Disconnected] {
            let mut report = with_github_link(json_report(Visibility::Public), Some(github_link));
            report.project.claimed = None;
            let comment = report_comment_for(report).with_github_api(GitHubApi::GitHubCom);
            let html = comment.html(false, None);
            assert!(!html.contains("to GitHub"), "{html}");
            assert!(!html.contains("Claim this project"), "{html}");
            let human = comment.human();
            assert!(
                human.ends_with(
                    "\n\nClaim this project: https://bencher.example.com/auth/signup?claim=22222222-2222-2222-2222-222222222222"
                ),
                "{human}"
            );
            assert!(!human.contains("to GitHub"), "{human}");
        }
    }

    // Kills a full view that stops before the maximum length, that stops there without the
    // truncated view taking its place, or that draws any byte differently.
    #[hegel::test]
    fn property_report_comment_is_the_model_s(tc: TestCase) {
        // Only the links of Bencher Cloud carry a query.
        let console_url = tc.draw(gs::sampled_from(vec![CONSOLE_URL, "https://bencher.dev"]));
        let comment = report_comment_at(console_url, tc.draw(small_report()));
        let require_threshold = tc.draw(gs::booleans());
        let tag = comment.bencher_tag(None);
        let full = model::html_with_tag(&comment, require_threshold, &tag, usize::MAX);
        assert_eq!(comment.html(require_threshold, None), full);
        for max_length in [
            full.len(),
            full.len() - 1,
            tc.draw(gs::integers().max_value(full.len())),
        ] {
            assert_eq!(
                comment.html_with_max_length(require_threshold, None, max_length),
                model::html_with_tag(&comment, require_threshold, &tag, max_length),
                "{max_length} of {full_length}",
                full_length = full.len(),
            );
        }
    }

    /// The most bytes one item of a list or one cell group of a table takes.
    pub(crate) const ITEM_LENGTH: usize = 4 << 10;

    // Kills each list and table that goes on past the maximum length, as each is the longest part
    // of one of these reports.
    #[test]
    fn the_full_view_stops_at_the_maximum_length() {
        let mut stops = Vec::new();
        for (long, comment) in long_reports() {
            for require_threshold in [false, true] {
                let full = comment.html_inner(require_threshold, "", false, MAX_LENGTH);
                stops.push((long, require_threshold, full.len()));
            }
            let html = comment.html_with_max_length(false, None, MAX_LENGTH);
            assert!(html.contains(TRUNCATED_NOTICE), "{long}: {html}");
        }
        stops.retain(|(_, _, length)| *length > MAX_LENGTH + ITEM_LENGTH);
        assert_eq!(stops, []);
    }

    // Kills HTML with no maximum length for a caller that gives none.
    #[test]
    fn html_has_a_maximum_length_of_its_own() {
        let html = sparse_report(2 << 10).html(false, None);
        assert!(html.contains(TRUNCATED_NOTICE), "{}", html.len());
    }

    // Kills a length budget that leaves the line out, so the full comment is kept over the limit,
    // and a truncated comment that drops the line.
    #[test]
    fn truncated_comment_ends_with_the_github_link_line() {
        let report = with_github_link(named_alert_report(), Some(GitHubLinkStatus::Unlinked));
        let comment = report_comment_for(report).with_github_api(GitHubApi::GitHubCom);
        let tag = comment.bencher_tag(None);
        let line = github_link_line("Link this project to GitHub");
        let full = comment.html_with_max_length(false, None, usize::MAX);
        let truncated = comment.html_with_max_length(false, None, full.len() - 1);
        assert!(!full.contains(TRUNCATED_NOTICE), "{full}");
        assert!(truncated.contains(TRUNCATED_NOTICE), "{truncated}");
        for html in [full, truncated] {
            assert_eq!(html.matches("this project to GitHub").count(), 1, "{html}");
            let body = html.strip_suffix(&tag).unwrap();
            assert!(body.ends_with(&line), "{html}");
        }
    }

    // There is no percent difference from a baseline that is zero or not a normal number,
    // nor of a value that is not finite, so it falls back to zero instead of infinity or `NaN`.
    // It is a share of the size of the baseline, so a value above a negative baseline is a rise,
    // and a value that moves all the way to zero moved by 100%, not a 0% no-op.
    #[hegel::test]
    #[hegel::explicit_test_case(value = 0.0, baseline = 3_069_448.0)]
    #[hegel::explicit_test_case(value = 50.0, baseline = 100.0)]
    #[hegel::explicit_test_case(value = 100.0, baseline = 100.0)]
    #[hegel::explicit_test_case(value = -90.0, baseline = -100.0)]
    #[hegel::explicit_test_case(value = -110.0, baseline = -100.0)]
    #[hegel::explicit_test_case(value = 0.0, baseline = -100.0)]
    #[hegel::explicit_test_case(value = 0.0, baseline = 0.0)]
    #[hegel::explicit_test_case(value = 100.0, baseline = 0.0)]
    #[hegel::explicit_test_case(value = 100.0, baseline = f64::MIN_POSITIVE / 2.0)]
    #[hegel::explicit_test_case(value = 100.0, baseline = f64::INFINITY)]
    #[hegel::explicit_test_case(value = f64::INFINITY, baseline = 100.0)]
    #[hegel::explicit_test_case(value = f64::NAN, baseline = 100.0)]
    #[expect(clippy::float_cmp, reason = "a change to zero is exactly 100%")]
    fn property_percent_difference_is_the_change_from_the_baseline(tc: TestCase) {
        let value = tc.draw(gs::floats::<f64>());
        let baseline = tc.draw(gs::floats::<f64>());
        let percent = percent_difference(OrderedFloat(value), OrderedFloat(baseline)).0;
        if !baseline.is_normal() || !value.is_finite() {
            assert!(percent == 0.0, "{value} from {baseline}: {percent}");
            return;
        }
        if value == 0.0 {
            let whole = if baseline > 0.0 { -100.0 } else { 100.0 };
            assert!(percent == whole, "{value} from {baseline}: {percent}");
        }
        if value == baseline {
            assert!(percent == 0.0, "{value} from {baseline}: {percent}");
        }
        if percent != 0.0 {
            assert_eq!(
                percent > 0.0,
                value > baseline,
                "{value} from {baseline}: {percent}"
            );
        }
        // The baseline moved by the percent of its size is the value.
        let moved = baseline + baseline.abs() * (percent / 100.0);
        if (percent / 100.0).is_normal() && moved.is_finite() {
            assert!(
                (moved - value).abs() <= 1e-12 * value.abs().max(baseline.abs()),
                "{value} from {baseline}: {percent}"
            );
        }
    }

    // Equal numbers are 100%, and a lower numerator is under it whatever the signs, by as much of
    // the size of the denominator as it is lower. There is no percent of a denominator that is
    // zero or not a normal number, nor of a numerator that is not finite, so it falls back to zero.
    #[hegel::test]
    #[hegel::explicit_test_case(numerator = 0.0, denominator = 100.0)]
    #[hegel::explicit_test_case(numerator = 50.0, denominator = 100.0)]
    #[hegel::explicit_test_case(numerator = 100.0, denominator = 100.0)]
    #[hegel::explicit_test_case(numerator = -90.0, denominator = -80.0)]
    #[hegel::explicit_test_case(numerator = -96.0, denominator = -97.0)]
    #[hegel::explicit_test_case(numerator = -100.0, denominator = -100.0)]
    #[hegel::explicit_test_case(numerator = 0.0, denominator = -100.0)]
    #[hegel::explicit_test_case(numerator = 100.0, denominator = 0.0)]
    #[hegel::explicit_test_case(numerator = 0.0, denominator = 0.0)]
    #[hegel::explicit_test_case(numerator = 100.0, denominator = f64::MIN_POSITIVE / 2.0)]
    #[hegel::explicit_test_case(numerator = f64::INFINITY, denominator = 100.0)]
    #[expect(clippy::float_cmp, reason = "a whole denominator is exactly 100%")]
    fn property_percent_of_is_the_share_of_the_denominator(tc: TestCase) {
        let numerator = tc.draw(gs::floats::<f64>());
        let denominator = tc.draw(gs::floats::<f64>());
        let percent = percent_of(OrderedFloat(numerator), OrderedFloat(denominator)).0;
        if !denominator.is_normal() || !numerator.is_finite() {
            assert!(percent == 0.0, "{numerator} of {denominator}: {percent}");
            return;
        }
        if numerator == denominator {
            assert!(percent == 100.0, "{numerator} of {denominator}: {percent}");
        }
        if percent != 100.0 {
            assert_eq!(
                percent < 100.0,
                numerator < denominator,
                "{numerator} of {denominator}: {percent}"
            );
        }
        let moved = denominator + denominator.abs() * ((percent - 100.0) / 100.0);
        if moved.is_finite() {
            assert!(
                (moved - numerator).abs() <= 1e-12 * numerator.abs().max(denominator.abs()),
                "{numerator} of {denominator}: {percent}"
            );
        }
        // A share of a positive denominator is a plain fraction of it, zero for zero.
        if denominator > 0.0 {
            if numerator == 0.0 {
                assert!(percent == 0.0, "{numerator} of {denominator}: {percent}");
            }
            let share = denominator * (percent / 100.0);
            if (percent / 100.0).is_normal() && share.is_normal() {
                assert!(
                    (share - numerator).abs() <= 1e-12 * numerator.abs(),
                    "{numerator} of {denominator}: {percent}"
                );
            }
        }
    }

    #[test]
    fn value_cell_zero_value() {
        let mut html = String::new();
        value_cell(
            &mut html,
            OrderedFloat(0.0),
            Some(OrderedFloat(3_069_448.0)),
            OrderedFloat(1.0),
            "B",
            false,
        );
        assert!(
            html.contains("<summary>(-100.00%)</summary>"),
            "unexpected value cell: {html}"
        );
        assert!(
            html.contains("Baseline: 3,069,448.00 B"),
            "unexpected value cell: {html}"
        );
    }
}
