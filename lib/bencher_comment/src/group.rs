use std::{cmp::Ordering, fmt, ops::BitOr as _};

use bencher_json::{GitHash, project::report::Adapter};

use crate::{
    AlertColumns, BENCHER_REPORT_TITLE, EMPTY_CELL, ReportComment, Resource, SectionCheck,
    TRUNCATED_NOTICE, WHOLE_RUN, counted, html_alerts_heading, html_link_row,
    html_link_row_with_href, html_warnings_total, tag::group_tag,
};

const SHORT_SHA_LEN: usize = 7;
const SUCCESS: &str = "success";

/// The one pull request comment that every job of a Project writes, with a section per job.
pub struct GroupComment<'r> {
    writer: &'r ReportComment,
    rows: Vec<Row<'r>>,
    head_sha: GitHash,
    columns: Columns,
}

/// The section of one job: its `--ci-id`, the check run it ran under, and its report once fetched.
pub struct Section<'r> {
    ci_id: Option<String>,
    check: SectionCheck,
    report: Option<&'r ReportComment>,
}

impl<'r> GroupComment<'r> {
    /// The writer's own section always has its report, and the header links come from it.
    pub fn new(
        ci_id: Option<String>,
        check: SectionCheck,
        report: &'r ReportComment,
        others: Vec<Section<'r>>,
        head_sha: GitHash,
    ) -> Self {
        let mut sections = others;
        sections.push(Section::new(ci_id, check, Some(report)));
        sections.sort_by(Section::start_order);
        let mut number = 0;
        let mut rows = Vec::with_capacity(sections.len());
        for section in sections {
            let label = if section.report.is_some() {
                number += 1;
                section.label(Some(number))
            } else {
                section.label(None)
            };
            rows.push(Row { label, section });
        }
        let columns = Columns::new(report, &rows);
        Self {
            writer: report,
            rows,
            head_sha,
            columns,
        }
    }

    pub fn has_alert(&self) -> bool {
        self.reports().any(ReportComment::has_alert)
    }

    pub fn has_threshold(&self) -> bool {
        self.reports().any(ReportComment::has_threshold)
    }

    /// The first of Full, Reduced, and Summary that fits under `max_length`.
    pub fn html(&self, require_threshold: bool, max_length: usize) -> String {
        let trailer = self.trailer();
        if self.rows.len() == 1 {
            return self
                .writer
                .html_with_tag(require_threshold, &trailer, max_length);
        }

        let mut alerts_heading = String::new();
        let alerts_len = self.reports().map(|report| report.alerts().len()).sum();
        if alerts_len > 0 {
            html_alerts_heading(&mut alerts_heading, alerts_len);
        }
        let alerts = format!("{alerts_heading}{}", self.html_alerts_table(max_length));
        let details = self.html_details(require_threshold, max_length);
        let all_rows = self.rows.len();
        let full = self.html_parts(all_rows, &alerts, &details, &trailer);
        if full.len() <= max_length {
            return full;
        }
        let mut warnings_total = String::new();
        html_warnings_total(
            &mut warnings_total,
            self.reports().map(ReportComment::warnings_total).sum(),
        );
        let reduced = self.html_parts(
            all_rows,
            &format!("{alerts}{warnings_total}"),
            TRUNCATED_NOTICE,
            &trailer,
        );
        if reduced.len() <= max_length {
            return reduced;
        }
        let summary_alerts = format!("{alerts_heading}{warnings_total}");
        let summary = |kept| self.html_parts(kept, &summary_alerts, TRUNCATED_NOTICE, &trailer);
        let every_row = summary(all_rows);
        if every_row.len() <= max_length {
            return every_row;
        }
        // Of the summaries that cut a row, one with more rows is longer: a row is longer than what
        // it takes off the line that counts the rows cut.
        let mut kept = 0;
        let mut too_many = all_rows;
        while too_many - kept > 1 {
            let rows = usize::midpoint(kept, too_many);
            if summary(rows).len() <= max_length {
                kept = rows;
            } else {
                too_many = rows;
            }
        }
        summary(kept)
    }

    fn html_parts(&self, kept: usize, alerts: &str, notes: &str, trailer: &str) -> String {
        let mut html = String::new();
        self.html_header(&mut html);
        self.html_summary(&mut html, kept);
        html.push_str(alerts);
        html.push_str(notes);
        self.writer.html_github_link(&mut html);
        // DO NOT MOVE: The Bencher tag must be the last thing in the HTML for updates to work
        html.push_str(trailer);
        html
    }

    fn reports(&self) -> impl Iterator<Item = &'r ReportComment> {
        self.rows.iter().filter_map(|row| row.section.report)
    }

    fn trailer(&self) -> String {
        let mut trailer = self
            .rows
            .iter()
            .map(|row| row.section.check.html())
            .collect::<String>();
        trailer.push_str(&group_tag(self.writer.project_slug(), &self.head_sha));
        trailer
    }

    fn html_header(&self, html: &mut String) {
        let writer = self.writer;
        let project_url = writer.resource_url(Resource::Project);
        html.push_str(&format!(
            r#"<h2><a href="{project_url}">{BENCHER_REPORT_TITLE}</a></h2>"#,
        ));
        html.push_str("<table>");
        html_link_row(
            html,
            "Project",
            writer.json_report.project.name.as_ref(),
            &project_url,
        );
        if !self.columns.branch {
            html_link_row(
                html,
                "Branch",
                writer.json_report.branch.name.as_ref(),
                &writer.resource_url(Resource::Branch(writer.json_report.branch.slug.clone())),
            );
        }
        if !self.columns.testbed {
            html_link_row(
                html,
                "Testbed",
                writer.json_report.testbed.name.as_ref(),
                &writer.resource_url(Resource::Testbed(writer.json_report.testbed.slug.clone())),
            );
        }
        if !self.columns.adapter {
            let (name, url) = adapter_link(writer);
            html_link_row_with_href(html, "Adapter", name, &url);
        }
        let head_sha = self.head_sha.as_ref();
        html.push_str(&format!(
            "<tr><td>Commit</td><td><code>{short_sha}</code></td></tr>",
            short_sha = head_sha.get(..SHORT_SHA_LEN).unwrap_or(head_sha),
        ));
        html.push_str("</table>");
    }

    fn html_summary(&self, html: &mut String, kept: usize) {
        let columns = self.columns;
        // Each report's profile is its own, so one is enough for a column.
        let has_profile = self.reports().any(|report| report.profile_url().is_some());
        let span = columns.count() + usize::from(has_profile);
        html.push_str("<table><thead><tr><th>Report</th>");
        if columns.branch {
            html.push_str("<th>Branch</th>");
        }
        if columns.testbed {
            html.push_str("<th>Testbed</th>");
        }
        if columns.adapter {
            html.push_str("<th>Adapter</th>");
        }
        if has_profile {
            html.push_str("<th>Profile</th>");
        }
        html.push_str("<th>Status</th></tr></thead><tbody>");
        let (shown, cut) = self.rows.split_at(kept);
        for row in shown {
            html.push_str("<tr>");
            if let Some(report) = row.section.report {
                html_link_cell(html, report.report_url().as_str(), &row.label);
                if columns.branch {
                    html_link_cell(
                        html,
                        report
                            .resource_url(Resource::Branch(report.json_report.branch.slug.clone()))
                            .as_str(),
                        report.json_report.branch.name.as_ref(),
                    );
                }
                if columns.testbed {
                    html_link_cell(
                        html,
                        report
                            .resource_url(Resource::Testbed(
                                report.json_report.testbed.slug.clone(),
                            ))
                            .as_str(),
                        report.json_report.testbed.name.as_ref(),
                    );
                }
                if columns.adapter {
                    let (name, url) = adapter_link(report);
                    html_link_cell(html, &url, name);
                }
                if has_profile {
                    if let Some(url) = report.profile_url() {
                        html_link_cell(html, url.as_str(), WHOLE_RUN);
                    } else {
                        html.push_str(EMPTY_CELL);
                    }
                }
            } else {
                html.push_str(&format!("<td>{}</td>", row.label));
                for _ in 0..span {
                    html.push_str(EMPTY_CELL);
                }
            }
            html.push_str(&format!("<td>{}</td>", row.section.status()));
            html.push_str("</tr>");
        }
        if !cut.is_empty() {
            html.push_str(&format!(
                r#"<tr><td colspan="{span}">and {more}</td></tr>"#,
                span = span + 2,
                more = counted(cut.len(), "more report"),
            ));
        }
        html.push_str("</tbody></table>");
    }

    /// Every alert of every section in one table, up to the first alert past `max_length`.
    fn html_alerts_table(&self, max_length: usize) -> String {
        let Some(columns) = self
            .reports()
            .filter(|report| report.has_alert())
            .map(ReportComment::alert_columns)
            .reduce(AlertColumns::bitor)
        else {
            return String::new();
        };
        let mut html = String::from("<table><thead><tr><th>Report</th>");
        columns.html_header_cells(&mut html);
        html.push_str("</tr></thead><tbody>");
        for row in &self.rows {
            if let Some(report) = row.section.report {
                let report_url = report.report_url();
                for alert in report.alerts() {
                    if html.len() > max_length {
                        return html;
                    }
                    html.push_str("<tr>");
                    html_link_cell(&mut html, report_url.as_str(), &row.label);
                    report.html_alert_cells(&mut html, alert, columns);
                    html.push_str("</tr>");
                }
            }
        }
        html.push_str("</tbody></table>");
        html
    }

    /// The details of every section, up to the first item past `max_length`.
    fn html_details(&self, require_threshold: bool, max_length: usize) -> String {
        let mut html = String::new();
        for row in &self.rows {
            if html.len() > max_length {
                break;
            }
            row.html_details(&mut html, require_threshold, max_length);
        }
        html
    }
}

impl<'r> Section<'r> {
    pub fn new(
        ci_id: Option<String>,
        check: SectionCheck,
        report: Option<&'r ReportComment>,
    ) -> Self {
        Self {
            ci_id: ci_id.filter(|ci_id| !ci_id.is_empty()),
            check,
            report,
        }
    }

    /// Reports in start order, as a run lists them, then the sections with no report yet.
    fn start_order(&self, other: &Self) -> Ordering {
        match (self.report, other.report) {
            (Some(report), Some(other_report)) => run_order(report).cmp(&run_order(other_report)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => self.ci_id.cmp(&other.ci_id),
        }
        .then_with(|| self.check.id.cmp(&other.check.id))
    }

    /// The row's number, then its `--ci-id` in parentheses, as HTML.
    fn label(&self, number: Option<usize>) -> String {
        let ci_id = self
            .ci_id
            .as_deref()
            .map(|ci_id| format!("({})", escape(ci_id)));
        match (number, ci_id) {
            (Some(number), Some(ci_id)) => format!("{number} {ci_id}"),
            (Some(number), None) => number.to_string(),
            (None, Some(ci_id)) => ci_id,
            (None, None) => String::new(),
        }
    }

    fn status(&self) -> Status {
        let Some(conclusion) = self.check.conclusion.as_deref() else {
            return Status::Pending;
        };
        if let Some(report) = self.report
            && report.has_alert()
        {
            Status::Alerts(report.alerts().len())
        } else if conclusion == SUCCESS {
            Status::NoAlerts
        } else {
            Status::Failed
        }
    }
}

/// The console's order for a run's reports, with the v7 report UUID in place of its row ID.
fn run_order(report: &ReportComment) -> impl Ord {
    let report = &report.json_report;
    (
        report.start_time.into_inner(),
        report.end_time.into_inner(),
        report.created.into_inner(),
        report.uuid,
    )
}

/// A section in its place in the comment, with its label as HTML.
struct Row<'r> {
    label: String,
    section: Section<'r>,
}

impl Row<'_> {
    /// The notices, the benchmark tables, and the warnings of the section's report, in a
    /// `<details>` block.
    /// Its alerts are in the alerts table.
    fn html_details(&self, html: &mut String, require_threshold: bool, max_length: usize) {
        let Some(report) = self.section.report else {
            return;
        };
        let alerts_len = report.alerts().len();
        let open = if alerts_len > 0 { " open" } else { "" };
        html.push_str(&format!(
            "<details{open}><summary>Report {label}: {benchmarks}",
            label = self.label,
            benchmarks = counted(report.benchmark_count, "benchmark"),
        ));
        if alerts_len > 0 {
            html.push_str(&format!(", {}", counted(alerts_len, "alert")));
        }
        html.push_str("</summary><br />");
        report.html_no_benchmarks(html, false);
        report.html_no_threshold(html, require_threshold, false, max_length);
        report.html_watched(html, require_threshold, false, max_length);
        if report.benchmark_count > 0 {
            report.html_iteration_tables(html, require_threshold, max_length);
        }
        report.html_warnings(html);
        html.push_str("</details>");
    }
}

/// The dimensions that differ between the Reports, and so stay columns of the summary table
/// rather than moving to the header table.
#[derive(Clone, Copy)]
struct Columns {
    branch: bool,
    testbed: bool,
    adapter: bool,
}

impl Columns {
    fn new(writer: &ReportComment, rows: &[Row]) -> Self {
        let writer = &writer.json_report;
        let mut columns = Self {
            branch: false,
            testbed: false,
            adapter: false,
        };
        for report in rows.iter().filter_map(|row| row.section.report) {
            let report = &report.json_report;
            columns.branch |= report.branch.uuid != writer.branch.uuid;
            columns.testbed |= report.testbed.uuid != writer.testbed.uuid;
            columns.adapter |= adapter_docs(report.adapter) != adapter_docs(writer.adapter);
        }
        columns
    }

    fn count(self) -> usize {
        usize::from(self.branch) + usize::from(self.testbed) + usize::from(self.adapter)
    }
}

fn adapter_link(report: &ReportComment) -> (&'static str, String) {
    let (name, harness) = adapter_docs(report.json_report.adapter);
    let page = harness.map_or_else(
        || "concepts/adapters/".to_owned(),
        |harness| format!("harnesses/{harness}/"),
    );
    let url = format!(
        "https://bencher.dev/docs/{page}{utm}",
        utm = report.utm_query(),
    );
    (name, url)
}

/// The name of an adapter and its harness's page in the docs, under `/docs/harnesses/`.
/// The server stores a language-level adapter as Magic, which reads every harness and so has no
/// page of its own, and a format version takes its family's page.
fn adapter_docs(adapter: Adapter) -> (&'static str, Option<&'static str>) {
    match adapter {
        Adapter::Magic
        | Adapter::Rust
        | Adapter::Cpp
        | Adapter::Go
        | Adapter::Java
        | Adapter::CSharp
        | Adapter::Js
        | Adapter::Python
        | Adapter::Ruby
        | Adapter::Shell
        | Adapter::Dart => ("Magic", None),
        Adapter::Json | Adapter::JsonV0 | Adapter::JsonV1 => ("JSON", Some("custom/bmf-json")),
        Adapter::RustBench | Adapter::RustBenchJson | Adapter::RustBenchText => {
            ("Rust Bench", Some("rust/libtest-bench"))
        },
        Adapter::RustCriterion | Adapter::RustCriterionJson | Adapter::RustCriterionText => {
            ("Rust Criterion", Some("rust/criterion"))
        },
        Adapter::RustIai => ("Rust Iai", Some("rust/iai")),
        Adapter::RustGungraun | Adapter::RustGungraunStdout | Adapter::RustGungraunJson => {
            ("Rust Gungraun", Some("rust/gungraun"))
        },
        Adapter::RustDivan => ("Rust Divan", Some("rust/divan")),
        Adapter::CppGoogle => ("C++ Google", Some("cpp/google-benchmark")),
        Adapter::CppCatch2 | Adapter::CppCatch2Xml | Adapter::CppCatch2Text => {
            ("C++ Catch2", Some("cpp/catch2"))
        },
        Adapter::CppNanobench | Adapter::CppNanobenchJson | Adapter::CppNanobenchText => {
            ("C++ nanobench", Some("cpp/nanobench"))
        },
        Adapter::GoBench | Adapter::GoBenchJson | Adapter::GoBenchText => {
            ("Go Bench", Some("go/go-test-bench"))
        },
        Adapter::JavaJmh => ("Java JMH", Some("java/jmh")),
        Adapter::CSharpDotNet => ("C# DotNet", Some("c-sharp/benchmarkdotnet")),
        Adapter::JsBenchmark => ("JavaScript Benchmark", Some("js/benchmark-js")),
        Adapter::JsTime => ("JavaScript Time", Some("js/console-time")),
        Adapter::JsVitest | Adapter::JsVitestV1 | Adapter::JsVitestV5 => {
            ("JavaScript Vitest", Some("js/vitest"))
        },
        Adapter::JsDeno => ("JavaScript Deno", Some("js/deno-bench")),
        Adapter::JsMitata => ("JavaScript mitata", Some("js/mitata")),
        Adapter::JsTinybench => ("JavaScript tinybench", Some("js/tinybench")),
        Adapter::JsReassure => ("JavaScript Reassure", Some("js/reassure")),
        Adapter::PythonAsv | Adapter::PythonAsvJson | Adapter::PythonAsvText => {
            ("Python ASV", Some("python/asv"))
        },
        Adapter::PythonPytest => ("Python Pytest", Some("python/pytest-benchmark")),
        Adapter::PythonPyperf => ("Python pyperf", Some("python/pyperf")),
        Adapter::RubyBenchmark => ("Ruby Benchmark", Some("ruby/benchmark")),
        Adapter::RubyBenchmarkIps => ("Ruby benchmark-ips", Some("ruby/benchmark-ips")),
        Adapter::ShellHyperfine | Adapter::ShellHyperfineV1 | Adapter::ShellHyperfineV2 => {
            ("Shell Hyperfine", Some("shell/hyperfine"))
        },
        Adapter::DartBenchmarkHarness => ("Dart benchmark_harness", Some("dart/benchmark-harness")),
        Adapter::HttpK6 | Adapter::HttpK6Json | Adapter::HttpK6JsonSummary => {
            ("HTTP k6", Some("http/k6"))
        },
        Adapter::HttpWrk => ("HTTP wrk", Some("http/wrk")),
        Adapter::HttpOha | Adapter::HttpOhaJson | Adapter::HttpOhaText => {
            ("HTTP oha", Some("http/oha"))
        },
        Adapter::HttpVegeta | Adapter::HttpVegetaJson | Adapter::HttpVegetaText => {
            ("HTTP Vegeta", Some("http/vegeta"))
        },
        Adapter::HttpAutocannon => ("HTTP autocannon", Some("http/autocannon")),
        Adapter::HttpFortio => ("HTTP Fortio", Some("http/fortio")),
        Adapter::HttpBombardier => ("HTTP bombardier", Some("http/bombardier")),
        Adapter::HttpLocust | Adapter::HttpLocustCsv | Adapter::HttpLocustJson => {
            ("HTTP Locust", Some("http/locust"))
        },
        Adapter::HttpJmeter => ("HTTP JMeter", Some("http/jmeter")),
        Adapter::HttpArtillery => ("HTTP Artillery", Some("http/artillery")),
        Adapter::HttpGatling => ("HTTP Gatling", Some("http/gatling")),
        Adapter::HttpHey => ("HTTP hey", Some("http/hey")),
        Adapter::GrpcGhz | Adapter::GrpcGhzJson | Adapter::GrpcGhzText => {
            ("gRPC ghz", Some("grpc/ghz"))
        },
        Adapter::StorageFio | Adapter::StorageFioJson | Adapter::StorageFioText => {
            ("Storage fio", Some("storage/fio"))
        },
        Adapter::NetworkIperf3 => ("Network iperf3", Some("network/iperf3")),
        Adapter::SwiftBenchmark | Adapter::SwiftBenchmarkInflux | Adapter::SwiftBenchmarkText => {
            ("Swift package-benchmark", Some("swift/package-benchmark"))
        },
        Adapter::KotlinKotlinx => ("Kotlin kotlinx-benchmark", Some("kotlin/kotlinx-benchmark")),
        Adapter::PhpPhpbench => ("PHP PHPBench", Some("php/phpbench")),
        Adapter::HaskellCriterion => ("Haskell criterion", Some("haskell/criterion")),
        Adapter::WebLighthouse => ("Web Lighthouse", Some("web/lighthouse")),
        Adapter::ShellTime | Adapter::ShellTimeGnu | Adapter::ShellTimePosix => {
            ("Shell time", Some("shell/time"))
        },
    }
}

enum Status {
    Pending,
    Alerts(usize),
    NoAlerts,
    Failed,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending => write!(f, "⏳ Pending"),
            Self::Alerts(alerts_len) => write!(f, "🚨 {}", counted(*alerts_len, "Alert")),
            Self::NoAlerts => write!(f, "✅ No Alerts"),
            Self::Failed => write!(f, "❌ Failed"),
        }
    }
}

fn html_link_cell(html: &mut String, url: &str, text: &str) {
    html.push_str(&format!(r#"<td><a href="{url}">{text}</a></td>"#));
}

pub(crate) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use std::{ops::BitOr as _, time::Duration};

    use bencher_json::{
        DateTime, GitHash, JsonReport,
        project::{
            GitHubLinkStatus, Visibility,
            boundary::BoundaryLimit,
            report::{Adapter, ReportWarningAction, ReportWarningResource},
        },
    };

    use hegel::{TestCase, generators as gs};

    use super::{GroupComment, Row, Section, escape, html_link_cell};
    #[cfg(feature = "plus")]
    use crate::tests::with_profile;
    use crate::{
        AlertColumns, GitHubApi, MAX_LENGTH, ReportComment, SectionCheck, TRUNCATED_NOTICE,
        column::tests::{long_reports, small_report},
        counted, group_tag, html_alerts_heading, html_warnings_total, model,
        tests::{
            ITEM_LENGTH, github_link_line, job_report, json_report, named_alert_report,
            named_alert_results, report_comment, report_comment_for, report_on, value_less_results,
            warning, with_alerts, with_github_link,
        },
    };

    const REPORT_A: &str = "a0a0a0a0-a0a0-a0a0-a0a0-a0a0a0a0a0a0";
    const REPORT_B: &str = "b0b0b0b0-b0b0-b0b0-b0b0-b0b0b0b0b0b0";
    const REPORT_C: &str = "c0c0c0c0-c0c0-c0c0-c0c0-c0c0c0c0c0c0";
    const REPORT_D: &str = "d0d0d0d0-d0d0-d0d0-d0d0-d0d0d0d0d0d0";
    const MAIN: (&str, &str) = ("33333333-3333-3333-3333-333333333333", "main");
    const FEATURE: (&str, &str) = ("f1f1f1f1-f1f1-f1f1-f1f1-f1f1f1f1f1f1", "feature");
    const TESTBED_A: (&str, &str) = ("a5a5a5a5-a5a5-a5a5-a5a5-a5a5a5a5a5a5", "testbed-a");
    const TESTBED_B: (&str, &str) = ("b5b5b5b5-b5b5-b5b5-b5b5-b5b5b5b5b5b5", "testbed-b");
    const TESTBED_C: (&str, &str) = ("c5c5c5c5-c5c5-c5c5-c5c5-c5c5c5c5c5c5", "testbed-c");
    const REPORTS: &str = "https://bencher.example.com/console/projects/my-project/reports";

    fn head_sha() -> GitHash {
        "0123456789abcdef0123456789abcdef01234567".parse().unwrap()
    }

    fn check(id: u64, conclusion: Option<&str>) -> SectionCheck {
        SectionCheck {
            id,
            name: format!("Bencher Report ({id})"),
            conclusion: conclusion.map(str::to_owned),
            external_id: format!("bencher:{id}"),
        }
    }

    fn section<'r>(ci_id: Option<&str>, id: u64, report: Option<&'r ReportComment>) -> Section<'r> {
        Section::new(ci_id.map(str::to_owned), check(id, Some("success")), report)
    }

    fn group<'r>(
        ci_id: Option<&str>,
        writer: &'r ReportComment,
        others: Vec<Section<'r>>,
    ) -> GroupComment<'r> {
        GroupComment::new(
            ci_id.map(str::to_owned),
            check(1, Some("success")),
            writer,
            others,
            head_sha(),
        )
    }

    /// The report, started `seconds` before the fixtures' start time.
    fn started_before(mut report: JsonReport, seconds: u64) -> JsonReport {
        report.start_time = (report.start_time.into_inner() - Duration::from_secs(seconds)).into();
        report
    }

    fn quiet(report: &str, testbed: (&str, &str)) -> ReportComment {
        let mut report = with_alerts(report_on(report, MAIN, testbed), BoundaryLimit::Lower, 2);
        report.alerts = Some(Vec::new());
        report_comment_for(report)
    }

    /// One benchmark whose `latency` measure has no threshold.
    fn unchecked(report: &str, testbed: (&str, &str)) -> ReportComment {
        let mut report = report_on(report, MAIN, testbed);
        report.results = Some(value_less_results());
        report_comment_for(report)
    }

    fn cloud(report: JsonReport) -> ReportComment {
        ReportComment::new(
            "https://bencher.dev".parse().unwrap(),
            report,
            crate::SubAdapter {
                build_time: false,
                file_size: false,
            },
            "cli".to_owned(),
        )
    }

    fn summary_rows(html: &str) -> Vec<&str> {
        let (_, summary) = html
            .split_once("<th>Status</th></tr></thead><tbody>")
            .unwrap();
        let (summary, _) = summary.split_once("</tbody></table>").unwrap();
        summary.split("<tr>").skip(1).collect()
    }

    fn report_cell(report: &str, label: &str) -> String {
        format!(r#"<td><a href="{REPORTS}/{report}">{label}</a></td>"#)
    }

    // Kills a single section that drifts from today's comment, its link line included,
    // or a cap that leaves the hidden comment and the tag out of the count.
    #[test]
    fn one_section_is_today_s_comment() {
        let comments = [
            report_comment(Visibility::Public),
            #[cfg(feature = "plus")]
            report_comment(Visibility::Private),
            report_comment_for(job_report()).with_pending(true),
            report_comment_for(job_report()).with_pending(false),
            report_comment_for({
                let mut report = json_report(Visibility::Public);
                report.results = Some(value_less_results());
                report
            }),
            report_comment_for(named_alert_report()),
            report_comment_for(with_alerts(
                json_report(Visibility::Public),
                BoundaryLimit::Upper,
                1,
            )),
            report_comment_for(with_alerts(
                json_report(Visibility::Public),
                BoundaryLimit::Lower,
                2,
            )),
            report_comment_for(with_github_link(
                named_alert_report(),
                Some(GitHubLinkStatus::Unlinked),
            ))
            .with_github_api(GitHubApi::GitHubCom),
        ];
        let mut boundaries = 0;
        for comment in &comments {
            for require_threshold in [false, true] {
                let check = check(1, Some("success"));
                let group = GroupComment::new(
                    Some("a".to_owned()),
                    check.clone(),
                    comment,
                    Vec::new(),
                    head_sha(),
                );
                let trailer = format!(
                    "{}{}",
                    check.html(),
                    group_tag(comment.project_slug(), &head_sha())
                );
                let today = |max_length| {
                    let html = comment.html_with_max_length(require_threshold, None, max_length);
                    let body = html.strip_suffix(&comment.bencher_tag(None)).unwrap();
                    format!("{body}{trailer}")
                };

                let full = group.html(require_threshold, usize::MAX);
                assert_eq!(full, today(usize::MAX));
                let truncated = group.html(require_threshold, 0);
                assert_eq!(truncated, today(0));
                assert_eq!(group.html(require_threshold, full.len()), full);
                if truncated != full {
                    boundaries += 1;
                    assert_eq!(group.html(require_threshold, full.len() - 1), truncated);
                }
            }
        }
        assert!(boundaries > 0, "some fixture has a truncated form");
    }

    // Kills a line per section rather than one for the comment, a line that the reduced or the
    // summary form drops or leaves out of its length, and a line between the records and the tag.
    #[test]
    fn github_link_line_once_above_the_records() {
        let disconnected = |report| {
            report_comment_for(with_github_link(
                report,
                Some(GitHubLinkStatus::Disconnected),
            ))
            .with_github_api(GitHubApi::GitHubCom)
        };
        let writer = disconnected(with_alerts(
            report_on(REPORT_A, MAIN, TESTBED_A),
            BoundaryLimit::Lower,
            2,
        ));
        let b = disconnected(report_on(REPORT_B, MAIN, TESTBED_B));
        let c = disconnected(report_on(REPORT_C, MAIN, TESTBED_C));
        let group = group(
            None,
            &writer,
            vec![section(None, 2, Some(&b)), section(None, 3, Some(&c))],
        );
        let line = github_link_line("Reconnect this project to GitHub");
        let full = group.html(false, usize::MAX);
        let reduced = group.html(false, full.len() - 1);
        let summary = group.html(false, 0);
        assert!(
            !full.contains(TRUNCATED_NOTICE) && reduced.contains(TRUNCATED_NOTICE),
            "{reduced}"
        );
        assert!(summary.contains("and 3 more reports"), "{summary}");
        for html in [full, reduced, summary] {
            assert_eq!(html.matches("this project to GitHub").count(), 1, "{html}");
            let (body, records) = html.split_once("<!-- bencher.dev/section ").unwrap();
            assert!(body.ends_with(&line), "{html}");
            assert_eq!(
                SectionCheck::parse_all(&html).len(),
                3,
                "the records follow the line: {records}"
            );
        }
    }

    // Kills a status order that puts alerts before an in-progress check,
    // or a conclusion before the report's alerts.
    #[test]
    fn status_order() {
        let alerting = report_comment_for(with_alerts(
            json_report(Visibility::Public),
            BoundaryLimit::Upper,
            1,
        ));
        let calm = report_comment(Visibility::Public);
        let status = |conclusion, report| {
            Section::new(None, check(1, conclusion), report)
                .status()
                .to_string()
        };
        assert_eq!(status(None, Some(&alerting)), "⏳ Pending");
        assert_eq!(status(Some("failure"), Some(&alerting)), "🚨 1 Alert");
        assert_eq!(status(Some("success"), Some(&calm)), "✅ No Alerts");
        assert_eq!(status(Some("success"), None), "✅ No Alerts");
        assert_eq!(status(Some("failure"), Some(&calm)), "❌ Failed");
        assert_eq!(status(Some("cancelled"), None), "❌ Failed");
    }

    // Kills rows in CI ID or check run order instead of start order,
    // rows with no report out of CI ID order or ahead of a report,
    // a number on a row with no report, a missing or unescaped ` (ID)`, a Report cell
    // without its link, a link or a Testbed cell on a row with no report,
    // a Testbed cell that names or links anything but the testbed,
    // and hidden comments out of row order.
    #[test]
    fn rows_in_start_order() {
        let first = report_comment_for(started_before(report_on(REPORT_B, MAIN, TESTBED_B), 30));
        let tied = report_comment_for(started_before(report_on(REPORT_D, MAIN, TESTBED_A), 30));
        let writer = report_comment_for(started_before(report_on(REPORT_C, MAIN, TESTBED_C), 20));
        let last = report_comment_for(started_before(report_on(REPORT_A, MAIN, TESTBED_A), 10));
        let group = GroupComment::new(
            Some("zeta".to_owned()),
            check(1, Some("success")),
            &writer,
            vec![
                Section::new(Some("beta".to_owned()), check(4, None), None),
                section(Some("d"), 6, Some(&tied)),
                section(Some("a<b"), 3, Some(&last)),
                section(None, 2, Some(&first)),
                Section::new(Some("alpha".to_owned()), check(7, None), None),
            ],
            head_sha(),
        );
        let html = group.html(false, usize::MAX);

        let rows = summary_rows(&html);
        assert_eq!(rows.len(), 6, "{html}");
        assert_eq!(
            rows[0],
            format!(
                r#"{}<td><a href="https://bencher.example.com/console/projects/my-project/testbeds/testbed-b">testbed-b</a></td><td>✅ No Alerts</td></tr>"#,
                report_cell(REPORT_B, "1")
            )
        );
        for (row, (report, label)) in rows[1..4].iter().zip([
            (REPORT_D, "2 (d)"),
            (REPORT_C, "3 (zeta)"),
            (REPORT_A, "4 (a&lt;b)"),
        ]) {
            assert!(row.starts_with(&report_cell(report, label)), "{row}");
        }
        assert_eq!(rows[4], "<td>(alpha)</td><td></td><td>⏳ Pending</td></tr>");
        assert_eq!(rows[5], "<td>(beta)</td><td></td><td>⏳ Pending</td></tr>");

        let ids = SectionCheck::parse_all(&html)
            .into_iter()
            .map(|check| check.id)
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [2, 6, 1, 3, 7, 4],
            "every hidden comment, in row order"
        );
    }

    // Kills a start time tie broken other than as the console orders a run's reports: by end
    // time, then created time, then report UUID. Each tie-break disagrees with the ones after
    // it and with the check run IDs, so dropping any of them, or putting the check run ID
    // first, reorders the rows.
    #[test]
    fn start_time_ties_break_as_the_console_does() {
        let at = |seconds| -> DateTime {
            (DateTime::TEST.into_inner() + Duration::from_secs(seconds)).into()
        };
        let report = |uuid, end_time, created| {
            let mut report = report_on(uuid, MAIN, TESTBED_A);
            report.end_time = at(end_time);
            report.created = at(created);
            report_comment_for(report)
        };
        let ends_first = report(REPORT_D, 1, 5);
        let created_first = report(REPORT_C, 2, 1);
        let lower_uuid = report(REPORT_A, 2, 2);
        let higher_uuid = report(REPORT_B, 2, 2);
        let html = GroupComment::new(
            None,
            check(4, Some("success")),
            &ends_first,
            vec![
                section(None, 1, Some(&higher_uuid)),
                section(None, 2, Some(&lower_uuid)),
                section(None, 3, Some(&created_first)),
            ],
            head_sha(),
        )
        .html(false, usize::MAX);
        let rows = summary_rows(&html);
        assert_eq!(rows.len(), 4, "{html}");
        let expected = [REPORT_D, REPORT_C, REPORT_A, REPORT_B];
        for (n, (row, report)) in (1..).zip(rows.iter().zip(expected)) {
            assert!(
                row.starts_with(&report_cell(report, &n.to_string())),
                "{html}"
            );
        }
    }

    // Kills an Adapter cell with the wrong name or docs page for its adapter,
    // a language-level adapter shown as anything but Magic, as the server stores it,
    // and a harness adapter folded into Magic.
    #[test]
    fn adapter_cell_links_its_docs_page() {
        let adapters = [
            (
                Adapter::RustCriterion,
                "Rust Criterion",
                "harnesses/rust/criterion/",
            ),
            (
                Adapter::CSharpDotNet,
                "C# DotNet",
                "harnesses/c-sharp/benchmarkdotnet/",
            ),
            (
                Adapter::ShellHyperfineV2,
                "Shell Hyperfine",
                "harnesses/shell/hyperfine/",
            ),
            (
                Adapter::CppGoogle,
                "C++ Google",
                "harnesses/cpp/google-benchmark/",
            ),
            (Adapter::JsonV1, "JSON", "harnesses/custom/bmf-json/"),
            (Adapter::Rust, "Magic", "concepts/adapters/"),
            (Adapter::Python, "Magic", "concepts/adapters/"),
        ];
        let comments = adapters.map(|(adapter, ..)| {
            let mut report = json_report(Visibility::Public);
            report.adapter = adapter;
            report_comment_for(report)
        });
        let [writer, others @ ..] = &comments;
        let others = others
            .iter()
            .zip(2..)
            .map(|(comment, id)| section(None, id, Some(comment)))
            .collect();
        let html = group(None, writer, others).html(false, usize::MAX);
        let rows = summary_rows(&html);
        assert_eq!(rows.len(), adapters.len(), "{html}");
        for (row, (adapter, name, page)) in rows.iter().zip(adapters) {
            assert!(
                row.contains(&format!(
                    r#"<td><a href="https://bencher.dev/docs/{page}">{name}</a></td>"#
                )),
                "{adapter}: {row}"
            );
        }
    }

    // Kills an Adapter link that drops the comment's usual UTM query,
    // in the summary cell or in the header row.
    #[cfg(feature = "plus")]
    #[test]
    fn adapter_link_carries_the_utm_query() {
        let writer = cloud(report_on(REPORT_A, MAIN, TESTBED_A));
        let shared = cloud(report_on(REPORT_B, MAIN, TESTBED_B));
        let mut differs = report_on(REPORT_C, MAIN, TESTBED_B);
        differs.adapter = Adapter::RustCriterion;
        let differs = cloud(differs);
        let link = r#"<a href="https://bencher.dev/docs/concepts/adapters/?utm_medium=referral&utm_source=cli&utm_content=comment&utm_campaign=pr+comments&utm_term=my-project">Magic</a>"#;

        let row =
            group(None, &writer, vec![section(None, 2, Some(&shared))]).html(false, usize::MAX);
        assert!(
            row.contains(&format!("<td>Adapter</td><td>{link}</td>")),
            "{row}"
        );

        let cell =
            group(None, &writer, vec![section(None, 2, Some(&differs))]).html(false, usize::MAX);
        assert!(cell.contains(&format!("<td>{link}</td>")), "{cell}");
        assert!(!cell.contains("<td>Adapter</td>"), "{cell}");
    }

    // Kills a profile that a group leaves out, links from another report's row, or gives a
    // column when no report has one, and a cut row that does not span that column.
    #[cfg(feature = "plus")]
    #[test]
    fn a_groups_profiles_are_a_column() {
        let profiled =
            |uuid, testbed| report_comment_for(with_profile(report_on(uuid, MAIN, testbed)));
        let plain = |uuid, testbed| report_comment_for(report_on(uuid, MAIN, testbed));
        let (a, b) = (profiled(REPORT_A, TESTBED_A), plain(REPORT_B, TESTBED_B));
        let some = group(
            None,
            &b,
            vec![section(Some("a"), 2, Some(&a)), section(Some("c"), 3, None)],
        );
        let html = some.html(false, usize::MAX);
        assert!(html.contains("<th>Profile</th><th>Status</th>"), "{html}");
        let cell = format!(r#"<td><a href="{REPORTS}/{REPORT_A}#profile">Whole run</a></td>"#);
        assert_eq!(html.matches("#profile").count(), 1, "{html}");
        let rows: Vec<_> = html
            .split("<tr>")
            .filter(|row| row.contains("Results pending") || row.contains("/reports/"))
            .collect();
        for row in rows {
            assert_eq!(row.contains(&cell), row.contains(REPORT_A), "{row}");
            assert_eq!(row.matches("<td>").count(), 4, "{row}");
        }
        assert_eq!(
            summary_rows(&some.html(false, 0)),
            [r#"<td colspan="4">and 3 more reports</td></tr>"#]
        );

        let html = group(
            None,
            &b,
            vec![section(Some("d"), 2, Some(&plain(REPORT_D, TESTBED_C)))],
        )
        .html(false, usize::MAX);
        assert!(!html.contains("Profile"), "{html}");
    }

    // Kills a header that links a report or a head, a Branch, Testbed, or Adapter row or
    // column that does not follow whether every Report shares it, a section without a
    // report that borrows a dimension cell, and an `and N more reports` line that does not
    // span every column.
    #[test]
    fn dimension_row_or_column() {
        let writer = report_comment_for(report_on(REPORT_A, MAIN, TESTBED_A));
        let testbed = report_comment_for(report_on(REPORT_B, MAIN, TESTBED_B));
        let mut differs = report_on(REPORT_C, FEATURE, TESTBED_C);
        differs.adapter = Adapter::RustCriterion;
        let differs = report_comment_for(differs);

        let html =
            group(None, &writer, vec![section(None, 2, Some(&testbed))]).html(false, usize::MAX);
        assert!(
            html.starts_with(
                r#"<h2><a href="https://bencher.example.com/console/projects/my-project"><img"#
            ),
            "{html}"
        );
        let (header, summary) = html.split_once("</table>").unwrap();
        assert!(
            header.ends_with(r#"<tr><td>Branch</td><td><a href="https://bencher.example.com/console/projects/my-project/branches/main">main</a></td></tr><tr><td>Adapter</td><td><a href="https://bencher.dev/docs/concepts/adapters/">Magic</a></td></tr><tr><td>Commit</td><td><code>0123456</code></td></tr>"#),
            "{header}"
        );
        assert!(
            summary.contains("<th>Report</th><th>Testbed</th><th>Status</th>"),
            "{summary}"
        );

        let html =
            group(None, &writer, vec![section(None, 2, Some(&differs))]).html(false, usize::MAX);
        let (header, summary) = html.split_once("</table>").unwrap();
        assert!(
            header.ends_with("<tr><td>Commit</td><td><code>0123456</code></td></tr>"),
            "{header}"
        );
        assert!(
            summary.contains(
                "<th>Report</th><th>Branch</th><th>Testbed</th><th>Adapter</th><th>Status</th>"
            ),
            "{summary}"
        );

        let group = group(
            None,
            &writer,
            vec![
                section(None, 2, Some(&testbed)),
                section(None, 3, Some(&differs)),
                section(Some("d"), 4, None),
            ],
        );
        let html = group.html(false, usize::MAX);
        let (header, summary) = html.split_once("</table>").unwrap();
        for row in ["<td>Branch</td>", "<td>Testbed</td>", "<td>Adapter</td>"] {
            assert!(!header.contains(row), "{row}: {header}");
        }
        assert!(
            summary.contains(&format!(
                r#"{}<td><a href="https://bencher.example.com/console/projects/my-project/branches/feature">feature</a></td>"#,
                report_cell(REPORT_C, "3")
            )),
            "{summary}"
        );
        assert!(
            summary.contains("<td>(d)</td><td></td><td></td><td></td><td>✅ No Alerts</td></tr>"),
            "{summary}"
        );

        let cut = group.html(false, 0);
        assert_eq!(
            summary_rows(&cut),
            [r#"<td colspan="5">and 4 more reports</td></tr>"#],
            "{cut}"
        );
    }

    // Kills a header table that leaves out a shared dimension or holds it out of the
    // Project, Branch, Testbed, Adapter, Commit order, and a summary table that keeps a
    // column every Report shares.
    #[test]
    fn every_dimension_shared_leaves_report_and_status() {
        let writer = report_comment_for(report_on(REPORT_A, MAIN, TESTBED_A));
        let other = report_comment_for(report_on(REPORT_B, MAIN, TESTBED_A));
        let html =
            group(None, &writer, vec![section(None, 2, Some(&other))]).html(false, usize::MAX);
        let (header, summary) = html.split_once("</table>").unwrap();
        let project = "https://bencher.example.com/console/projects/my-project";
        assert!(
            header.ends_with(&format!(
                r#"<table><tr><td>Project</td><td><a href="{project}">My Project</a></td></tr><tr><td>Branch</td><td><a href="{project}/branches/main">main</a></td></tr><tr><td>Testbed</td><td><a href="{project}/testbeds/testbed-a">testbed-a</a></td></tr><tr><td>Adapter</td><td><a href="https://bencher.dev/docs/concepts/adapters/">Magic</a></td></tr><tr><td>Commit</td><td><code>0123456</code></td></tr>"#
            )),
            "{header}"
        );
        assert!(
            summary.contains("<thead><tr><th>Report</th><th>Status</th></tr></thead>"),
            "{summary}"
        );
        assert_eq!(summary_rows(&html).len(), 2, "{html}");
    }

    // Kills a row with no report that counts as a dimension of its own, so a shared
    // dimension stays a column, or that draws other than one empty cell per column.
    #[test]
    fn a_row_with_no_report_shares_every_dimension() {
        let writer = report_comment_for(report_on(REPORT_A, MAIN, TESTBED_A));
        let other = report_comment_for(report_on(REPORT_B, MAIN, TESTBED_B));
        let html = group(
            None,
            &writer,
            vec![
                section(None, 2, Some(&other)),
                Section::new(Some("c".to_owned()), check(3, None), None),
            ],
        )
        .html(false, usize::MAX);
        let (header, summary) = html.split_once("</table>").unwrap();
        assert!(header.contains("<td>Branch</td>"), "{header}");
        assert!(header.contains("<td>Adapter</td>"), "{header}");
        assert!(!header.contains("<td>Testbed</td>"), "{header}");
        assert!(
            summary.contains("<th>Report</th><th>Testbed</th><th>Status</th>"),
            "{summary}"
        );
        assert!(
            summary.contains("<td>(c)</td><td></td><td>⏳ Pending</td></tr>"),
            "{summary}"
        );
    }

    // Kills a group of two rows with one report that treats the row with no report as a
    // differing dimension, and a two row group that renders as a single section.
    #[test]
    fn two_rows_with_one_report_share_every_dimension() {
        let writer = report_comment_for(report_on(REPORT_A, MAIN, TESTBED_A));
        let html = group(
            None,
            &writer,
            vec![Section::new(Some("b".to_owned()), check(2, None), None)],
        )
        .html(false, usize::MAX);
        let (header, summary) = html.split_once("</table>").unwrap();
        let rows = ["Project", "Branch", "Testbed", "Adapter", "Commit"]
            .map(|row| header.find(&format!("<td>{row}</td>")));
        assert!(
            rows.iter().all(Option::is_some) && rows.is_sorted(),
            "{header}"
        );
        assert!(
            summary.contains("<thead><tr><th>Report</th><th>Status</th></tr></thead>"),
            "{summary}"
        );
        assert!(
            summary.contains("<td>(b)</td><td>⏳ Pending</td></tr>"),
            "{summary}"
        );
    }

    // Kills a Branch, Testbed, or Adapter row or column that follows another dimension's
    // flag, so one shared dimension moves the wrong row up or keeps the wrong column.
    #[test]
    fn one_shared_dimension_moves_up_alone() {
        const PROJECT: &str = "https://bencher.example.com/console/projects/my-project";
        let writer = report_comment_for(report_on(REPORT_A, MAIN, TESTBED_A));
        let other = |branch, testbed, adapter| {
            let mut report = report_on(REPORT_B, branch, testbed);
            report.adapter = adapter;
            report_comment_for(report)
        };
        let shared = [
            (
                other(MAIN, TESTBED_B, Adapter::RustCriterion),
                format!(r#"<tr><td>Branch</td><td><a href="{PROJECT}/branches/main">main</a></td></tr>"#),
                "<th>Report</th><th>Testbed</th><th>Adapter</th><th>Status</th>",
            ),
            (
                other(FEATURE, TESTBED_A, Adapter::RustCriterion),
                format!(r#"<tr><td>Testbed</td><td><a href="{PROJECT}/testbeds/testbed-a">testbed-a</a></td></tr>"#),
                "<th>Report</th><th>Branch</th><th>Adapter</th><th>Status</th>",
            ),
            (
                other(FEATURE, TESTBED_B, Adapter::Magic),
                r#"<tr><td>Adapter</td><td><a href="https://bencher.dev/docs/concepts/adapters/">Magic</a></td></tr>"#.to_owned(),
                "<th>Report</th><th>Branch</th><th>Testbed</th><th>Status</th>",
            ),
        ];
        for (other, row, columns) in &shared {
            let html =
                group(None, &writer, vec![section(None, 2, Some(other))]).html(false, usize::MAX);
            let (header, summary) = html.split_once("</table>").unwrap();
            let (_, dimensions) = header.split_once("My Project</a></td></tr>").unwrap();
            let (dimensions, _) = dimensions.split_once("<tr><td>Commit</td>").unwrap();
            assert_eq!(dimensions, row, "{header}");
            assert!(summary.contains(columns), "{summary}");
        }
    }

    // Kills an Adapter compared by its variant instead of the name and docs heading its
    // cell shows, which would make a format version its own Adapter.
    #[test]
    fn a_format_version_is_the_same_adapter() {
        let report = |uuid, adapter| {
            let mut report = report_on(uuid, MAIN, TESTBED_A);
            report.adapter = adapter;
            report_comment_for(report)
        };
        let writer = report(REPORT_A, Adapter::Json);
        let v0 = report(REPORT_B, Adapter::JsonV0);
        let v1 = report(REPORT_C, Adapter::JsonV1);
        let html = group(
            None,
            &writer,
            vec![section(None, 2, Some(&v0)), section(None, 3, Some(&v1))],
        )
        .html(false, usize::MAX);
        let (header, summary) = html.split_once("</table>").unwrap();
        assert!(
            header.contains(
                r#"<tr><td>Adapter</td><td><a href="https://bencher.dev/docs/harnesses/custom/bmf-json/">JSON</a></td></tr>"#
            ),
            "{header}"
        );
        assert!(
            summary.contains("<thead><tr><th>Report</th><th>Status</th></tr></thead>"),
            "{summary}"
        );
    }

    // Kills dimensions read from the rows a Summary comment keeps instead of every Report,
    // which drops the column of a cut row, and an `and N more reports` line whose span is a
    // literal rather than the number of columns.
    #[test]
    fn a_cut_row_keeps_its_column() {
        let writer = report_comment_for(report_on(REPORT_A, MAIN, TESTBED_A));
        let testbed = report_comment_for(report_on(REPORT_B, MAIN, TESTBED_B));
        let every = report_comment_for({
            let mut report = report_on(REPORT_B, FEATURE, TESTBED_B);
            report.adapter = Adapter::RustCriterion;
            report
        });

        for (cut, span) in [(&testbed, 3), (&every, 5)] {
            let group = group(None, &writer, vec![section(None, 2, Some(cut))]);
            let full = group.html(false, usize::MAX);
            let reduced = group.html(false, full.len() - 1);
            assert_ne!(reduced, full, "{reduced}");
            let summary = group.html(false, reduced.len() - 1);
            let rows = summary_rows(&summary);
            assert_eq!(rows.len(), 2, "{summary}");
            assert!(
                rows[0].starts_with(&report_cell(REPORT_A, "1")),
                "{summary}"
            );
            assert_eq!(
                rows[1],
                format!(r#"<td colspan="{span}">and 1 more report</td></tr>"#),
                "{summary}"
            );

            let every_row_cut = group.html(false, 0);
            assert_eq!(
                summary_rows(&every_row_cut),
                [format!(
                    r#"<td colspan="{span}">and 2 more reports</td></tr>"#
                )],
                "{every_row_cut}"
            );
        }
    }

    // Kills alert columns taken from one section, an Iteration column from a section
    // without alerts, alert links taken from the writer's report, and a Report column
    // that is unlinked or does not carry the row's label.
    #[test]
    fn alerts_table_unites_columns_and_keeps_links() {
        let upper = report_comment_for(with_alerts(
            report_on(REPORT_A, MAIN, TESTBED_A),
            BoundaryLimit::Upper,
            1,
        ));
        let lower = report_comment_for(with_alerts(
            report_on(REPORT_B, MAIN, TESTBED_B),
            BoundaryLimit::Lower,
            2,
        ));
        let html = group(None, &upper, vec![section(Some("c<d"), 2, Some(&lower))])
            .html(false, usize::MAX);
        let (_, table) = html.split_once("<h3>🚨 3 Alerts</h3>").unwrap();
        let (table, _) = table.split_once("</tbody></table>").unwrap();
        assert!(
            table.starts_with("<table><thead><tr><th>Report</th><th>Iteration</th><th>Benchmark</th><th>Measure<br />Units</th><th>View</th><th>Benchmark Result<br />(Result Δ%)</th><th>Lower Boundary<br />(Limit %)</th><th>Upper Boundary<br />(Limit %)</th></tr></thead>"),
            "{table}"
        );
        let rows = table.split("<tr>").skip(2).collect::<Vec<_>>();
        let expected = [
            (REPORT_A, "1", 0),
            (REPORT_B, "2 (c&lt;d)", 0),
            (REPORT_B, "2 (c&lt;d)", 1),
        ];
        assert_eq!(rows.len(), expected.len(), "{table}");
        for (row, (report, label, iteration)) in rows.iter().zip(expected) {
            assert!(
                row.starts_with(&format!(
                    "{}<td>{iteration}</td>",
                    report_cell(report, label)
                )),
                "{row}"
            );
            let links = row.matches("report=").count();
            assert_eq!(
                row.matches(&format!("report={report}")).count(),
                links,
                "{row}"
            );
            assert!(links > 0, "{row}");
        }

        let html = group(
            None,
            &upper,
            vec![section(None, 2, Some(&quiet(REPORT_B, TESTBED_B)))],
        )
        .html(false, usize::MAX);
        assert!(
            html.contains("<h3>🚨 1 Alert</h3><table><thead><tr><th>Report</th><th>Benchmark</th><th>Measure<br />Units</th><th>View</th><th>Benchmark Result<br />(Result Δ%)</th><th>Upper Boundary<br />(Limit %)</th></tr></thead>"),
            "{html}"
        );
    }

    // Kills details that open without alerts, repeat the alerts, render for a section
    // without a report, leave row order, or read without `Report ` and the row's label.
    #[test]
    fn details_for_each_section_with_a_report() {
        let alerting = report_comment_for(with_alerts(
            report_on(REPORT_A, MAIN, TESTBED_A),
            BoundaryLimit::Upper,
            1,
        ));
        let calm = quiet(REPORT_B, TESTBED_B);
        let mut job = job_report();
        job.uuid = REPORT_C.parse().unwrap();
        let pending = report_comment_for(job).with_pending(true);
        let html = group(
            None,
            &alerting,
            vec![
                section(None, 2, Some(&calm)),
                section(Some("c"), 3, None),
                Section::new(Some("d<e".to_owned()), check(4, None), Some(&pending)),
            ],
        )
        .html(false, usize::MAX);
        assert!(
            html.contains("<details open><summary>Report 1: 1 benchmark, 1 alert</summary>"),
            "{html}"
        );
        assert!(
            html.contains("<details><summary>Report 2: 2 benchmarks</summary>"),
            "{html}"
        );
        assert!(!html.contains("(c): "), "{html}");
        assert!(
            html.contains("<details><summary>Report 3 (d&lt;e): 0 benchmarks</summary><br /><blockquote><h3>Results pending until the remote job finishes.</h3></blockquote></details>"),
            "{html}"
        );
        let summaries = [
            "<summary>Report 1: ",
            "<summary>Report 2: ",
            "<summary>Report 3 (d&lt;e): ",
        ]
        .map(|summary| {
            html.find(summary)
                .unwrap_or_else(|| panic!("{summary}: {html}"))
        });
        assert!(summaries.is_sorted(), "details in row order: {html}");
        assert_eq!(html.matches("<h3>🚨").count(), 1, "{html}");
    }

    /// One section of a drawn group: whether its job has a report yet, and the alerts of
    /// that report.
    type Spec = (bool, u8);

    /// A group of `others` and the writer, as a matrix of jobs makes them: each job on its own
    /// Testbed under its own `--ci-id`, some with alerts and some still without a report.
    #[hegel::composite]
    fn specs(tc: &TestCase) -> (u8, Vec<Spec>) {
        let spec = || {
            gs::tuples!(
                gs::weighted_booleans(0.8),
                gs::integers::<u8>().max_value(2)
            )
        };
        // Most groups are a few jobs, so every form is cheap to reach; some are a large matrix.
        let max_size = if tc.draw(gs::weighted_booleans(0.1)) {
            199
        } else {
            12
        };
        (
            tc.draw(gs::integers::<u8>().max_value(2)),
            tc.draw(gs::vecs(spec()).max_size(max_size)),
        )
    }

    fn spec_report(n: usize, alerts: u8) -> ReportComment {
        let testbed = format!("{n:08x}-5555-4555-8555-555555555555");
        let report = report_on(
            &format!("{n:08x}-1111-4111-8111-111111111111"),
            MAIN,
            (&testbed, &format!("ubuntu-latest-{n:03}")),
        );
        let report = if alerts == 0 {
            report
        } else {
            with_alerts(report, BoundaryLimit::Upper, alerts.into())
        };
        cloud(report)
    }

    fn spec_check(n: usize, done: bool) -> SectionCheck {
        let id = u64::try_from(n).unwrap() + 1;
        SectionCheck {
            id,
            name: format!("Bencher Report (shard-{n:03})"),
            conclusion: done.then(|| "success".to_owned()),
            external_id: format!("bencher:{id}"),
        }
    }

    /// The `and N more reports` row the summary ends with when it cuts `cut` rows, as it would
    /// read under a header of `columns` cells.
    fn more_row(cut: usize, columns: usize) -> String {
        let plural = if cut == 1 { "" } else { "s" };
        format!(r#"<td colspan="{columns}">and {cut} more report{plural}</td></tr>"#)
    }

    /// The comment at `max_length` is the first of Full, Reduced, and Summary that fits, and
    /// the Summary keeps as many rows from the top as fit. Each form keeps the hidden record
    /// of every section and ends with the tag, and the cut forms keep the alert total.
    fn assert_largest_form_that_fits(
        group: &GroupComment<'_>,
        (full, minimal): (&str, &str),
        alerts: usize,
        max_length: usize,
    ) -> String {
        let html = group.html(false, max_length);
        let trailer = group.trailer();
        assert!(html.ends_with(&trailer), "{max_length}: {html}");
        assert_eq!(
            SectionCheck::parse_all(&html),
            SectionCheck::parse_all(full),
            "{max_length}: {html}"
        );
        if full.len() <= max_length {
            assert_eq!(html, full, "{max_length}");
            return html;
        }
        assert!(
            html.len() <= max_length || html == minimal,
            "{max_length}: {html}"
        );
        assert!(!html.contains("<summary>Report "), "{max_length}: {html}");
        assert!(html.contains(TRUNCATED_NOTICE), "{max_length}: {html}");
        if alerts > 0 {
            let heading = format!(
                "<h3>🚨 {alerts} Alert{}</h3>",
                if alerts == 1 { "" } else { "s" }
            );
            assert_eq!(html.matches(&heading).count(), 1, "{max_length}: {html}");
        } else {
            assert!(!html.contains("🚨"), "{max_length}: {html}");
        }
        let every_row = summary_rows(full);
        let rows = summary_rows(&html);
        let kept = rows
            .iter()
            .take_while(|row| !row.starts_with("<td colspan="))
            .count();
        assert_eq!(rows[..kept], every_row[..kept], "{max_length}: {html}");
        let columns = html
            .split_once("<th>Status</th>")
            .unwrap()
            .0
            .rsplit_once("<thead>")
            .unwrap()
            .1
            .matches("<th>")
            .count()
            + 1;
        let alerts_table = group.html_alerts_table(usize::MAX);
        let tabled = !alerts_table.is_empty() && html.contains(&alerts_table);
        if kept == every_row.len() {
            assert_eq!(rows.len(), kept, "{max_length}: {html}");
            // Reduced keeps the alerts table, and Summary drops it only when Reduced is too long.
            if !tabled && !alerts_table.is_empty() {
                assert!(
                    html.len() + alerts_table.len() > max_length,
                    "{max_length}: {html}"
                );
            }
            return html;
        }
        assert!(!tabled, "{max_length}: {html}");
        let cut = every_row.len() - kept;
        assert_eq!(
            rows[kept..],
            [more_row(cut, columns)],
            "{max_length}: {html}"
        );
        if html == minimal {
            assert_eq!(kept, 0, "{html}");
        } else {
            // One more row would not have fit.
            let one_more = html.len() - "<tr>".len() - more_row(cut, columns).len()
                + "<tr>".len()
                + every_row[kept].len()
                + if cut > 1 {
                    "<tr>".len() + more_row(cut - 1, columns).len()
                } else {
                    0
                };
            assert!(one_more > max_length, "{max_length}: {html}");
        }
        html
    }

    #[hegel::test]
    #[hegel::explicit_test_case(specs = (0u8, Vec::<Spec>::new()), cut = 0u16)]
    #[hegel::explicit_test_case(specs = (0u8, vec![(true, 0u8)]), cut = 1u16)]
    #[hegel::explicit_test_case(specs = (1u8, vec![(true, 2u8), (false, 0u8)]), cut = 1u16)]
    #[hegel::explicit_test_case(specs = (2u8, vec![(true, 0u8), (true, 1u8)]), cut = u16::MAX)]
    #[hegel::explicit_test_case(specs = (1u8, vec![(true, 1u8), (true, 1u8), (true, 1u8), (true, 1u8), (true, 1u8), (false, 0u8)]), cut = 0u16)]
    #[hegel::explicit_test_case(specs = (1u8, vec![(true, 1u8); 63]), cut = 0u16)]
    #[hegel::explicit_test_case(specs = (1u8, vec![(true, 1u8); 95]), cut = 0u16)]
    #[hegel::explicit_test_case(specs = (2u8, vec![(true, 2u8); 199]), cut = 1u16)]
    fn property_group_comment_is_the_largest_form_that_fits(tc: TestCase) {
        let specs = tc.draw(specs());
        let cut = tc.draw(gs::integers::<u16>());
        let (writer, others) = specs;
        let writer_report = spec_report(0, writer);
        let reports = others
            .iter()
            .enumerate()
            .map(|(index, &(done, alerts))| done.then(|| spec_report(index + 1, alerts)))
            .collect::<Vec<_>>();
        let sections = reports
            .iter()
            .zip(&others)
            .enumerate()
            .map(|(index, (report, &(done, _)))| {
                let n = index + 1;
                Section::new(
                    Some(format!("shard-{n:03}")),
                    spec_check(n, done),
                    report.as_ref(),
                )
            })
            .collect();
        let group = GroupComment::new(
            Some("shard-000".to_owned()),
            spec_check(0, true),
            &writer_report,
            sections,
            head_sha(),
        );
        let alerts = usize::from(writer)
            + others
                .iter()
                .filter(|(done, _)| *done)
                .map(|(_, alerts)| usize::from(*alerts))
                .sum::<usize>();
        let full = group.html(false, usize::MAX);
        let minimal = group.html(false, 0);
        let forms = (full.as_str(), minimal.as_str());
        if others.is_empty() {
            // One section is today's comment, which `one_section_is_today_s_comment` pins.
            let html = group.html(false, MAX_LENGTH);
            assert!(html.len() <= MAX_LENGTH, "{html}");
            return;
        }
        // A report with an alert opens its details, and one without stays closed.
        let alerted = usize::from(writer > 0)
            + others
                .iter()
                .filter(|(done, alerts)| *done && *alerts > 0)
                .count();
        assert_eq!(
            full.matches("<details open><summary>Report ").count(),
            alerted,
            "{full}"
        );

        let at_cap = assert_largest_form_that_fits(&group, forms, alerts, MAX_LENGTH);
        // Up to 64 reports, the summary at the cap lists every one.
        if others.len() < 64 {
            assert!(!at_cap.contains(" more report"), "{at_cap}");
        }
        assert_largest_form_that_fits(
            &group,
            forms,
            alerts,
            full.len().saturating_sub(usize::from(cut)),
        );
        if others.len() <= 12 {
            // Walk down every form, one byte under each.
            let mut max_length = full.len();
            loop {
                let html = assert_largest_form_that_fits(&group, forms, alerts, max_length);
                if html.len() > max_length || html == minimal {
                    break;
                }
                // A form fits in exactly its own length.
                assert_eq!(group.html(false, html.len()), html, "{max_length}");
                max_length = html.len() - 1;
            }
        }
    }

    /// The model of the group comment: it renders the whole of the full view, then looks at its
    /// length, and then drops one row after another.
    fn model_html(group: &GroupComment<'_>, require_threshold: bool, max_length: usize) -> String {
        let trailer = group.trailer();
        if group.rows.len() == 1 {
            return model::html_with_tag(group.writer, require_threshold, &trailer, max_length);
        }

        let mut alerts_heading = String::new();
        let alerts_len = group.reports().map(|report| report.alerts().len()).sum();
        if alerts_len > 0 {
            html_alerts_heading(&mut alerts_heading, alerts_len);
        }
        let alerts = format!("{alerts_heading}{}", model_alerts_table(group));
        let details = group
            .rows
            .iter()
            .filter_map(|row| model_details(row, require_threshold))
            .collect::<String>();
        let all_rows = group.rows.len();
        let full = group.html_parts(all_rows, &alerts, &details, &trailer);
        if full.len() <= max_length {
            return full;
        }
        let mut warnings_total = String::new();
        html_warnings_total(
            &mut warnings_total,
            group.reports().map(ReportComment::warnings_total).sum(),
        );
        let reduced = group.html_parts(
            all_rows,
            &format!("{alerts}{warnings_total}"),
            TRUNCATED_NOTICE,
            &trailer,
        );
        if reduced.len() <= max_length {
            return reduced;
        }
        let summary_alerts = format!("{alerts_heading}{warnings_total}");
        let mut kept = all_rows;
        loop {
            let summary = group.html_parts(kept, &summary_alerts, TRUNCATED_NOTICE, &trailer);
            if summary.len() <= max_length || kept == 0 {
                return summary;
            }
            kept -= 1;
        }
    }

    fn model_alerts_table(group: &GroupComment<'_>) -> String {
        let Some(columns) = group
            .reports()
            .filter(|report| report.has_alert())
            .map(ReportComment::alert_columns)
            .reduce(AlertColumns::bitor)
        else {
            return String::new();
        };
        let mut html = String::from("<table><thead><tr><th>Report</th>");
        columns.html_header_cells(&mut html);
        html.push_str("</tr></thead><tbody>");
        for row in &group.rows {
            if let Some(report) = row.section.report {
                let report_url = report.report_url();
                for alert in report.alerts() {
                    html.push_str("<tr>");
                    html_link_cell(&mut html, report_url.as_str(), &row.label);
                    report.html_alert_cells(&mut html, alert, columns);
                    html.push_str("</tr>");
                }
            }
        }
        html.push_str("</tbody></table>");
        html
    }

    fn model_details(row: &Row<'_>, require_threshold: bool) -> Option<String> {
        let report = row.section.report?;
        let alerts_len = report.alerts().len();
        let open = if alerts_len > 0 { " open" } else { "" };
        let mut html = format!(
            "<details{open}><summary>Report {label}: {benchmarks}",
            label = row.label,
            benchmarks = counted(report.benchmark_count, "benchmark"),
        );
        if alerts_len > 0 {
            html.push_str(&format!(", {}", counted(alerts_len, "alert")));
        }
        html.push_str("</summary><br />");
        report.html_no_benchmarks(&mut html, false);
        model::html_no_threshold(report, &mut html, require_threshold, false);
        model::html_watched(report, &mut html, require_threshold, false);
        if report.benchmark_count > 0 {
            model::html_iteration_tables(report, &mut html, require_threshold);
        }
        report.html_warnings(&mut html);
        html.push_str("</details>");
        Some(html)
    }

    // Kills a form that is cut before the maximum length, that stops there without the next form
    // taking its place, that keeps other rows, or that draws any byte differently.
    #[hegel::test]
    fn property_group_comment_is_the_model_s(tc: TestCase) {
        let writer = report_comment_for(tc.draw(small_report()));
        let others = tc.draw(gs::vecs(gs::optional(small_report())).max_size(4));
        let others = others
            .into_iter()
            .map(|report| report.map(report_comment_for))
            .collect::<Vec<_>>();
        let require_threshold = tc.draw(gs::booleans());
        let sections = (2..)
            .zip(&others)
            .map(|(id, report)| section(None, id, report.as_ref()))
            .collect();
        let group = group(None, &writer, sections);
        let full = model_html(&group, require_threshold, usize::MAX);
        assert_eq!(group.html(require_threshold, usize::MAX), full);
        for max_length in [
            full.len(),
            full.len() - 1,
            tc.draw(gs::integers().max_value(full.len())),
        ] {
            assert_eq!(
                group.html(require_threshold, max_length),
                model_html(&group, require_threshold, max_length),
                "{max_length} of {full_length}",
                full_length = full.len(),
            );
        }
    }

    // Kills an alerts table, or the details of a section or of every section, that goes on past
    // the maximum length.
    #[test]
    fn the_full_view_stops_at_the_maximum_length() {
        let mut stops = Vec::new();
        for (long, writer) in long_reports() {
            let others = (2..100)
                .map(|id| section(None, id, Some(&writer)))
                .collect();
            let group = group(None, &writer, others);
            for (part, html) in [
                ("alerts", group.html_alerts_table(MAX_LENGTH)),
                ("details", group.html_details(false, MAX_LENGTH)),
            ] {
                stops.push((long, part, html.len()));
            }
            let html = group.html(false, MAX_LENGTH);
            assert!(html.len() <= MAX_LENGTH, "{long}: {html}");
            assert!(html.contains(TRUNCATED_NOTICE), "{long}: {html}");
        }
        stops.retain(|(_, _, length)| *length > MAX_LENGTH + ITEM_LENGTH);
        assert_eq!(stops, []);
    }

    // Kills a section that keeps an empty `--ci-id`, so a label shows ` ()` or `()`.
    #[test]
    fn empty_ci_id_is_no_ci_id() {
        let writer = report_comment_for(with_alerts(
            report_on(REPORT_A, MAIN, TESTBED_A),
            BoundaryLimit::Upper,
            1,
        ));
        let html = |ci_id: Option<&str>| {
            group(
                ci_id,
                &writer,
                vec![Section::new(ci_id.map(str::to_owned), check(2, None), None)],
            )
            .html(false, usize::MAX)
        };
        assert_eq!(html(Some("")), html(None));
    }

    // Kills details that render the threshold notice or the tables without `require_threshold`.
    #[test]
    fn details_follow_require_threshold() {
        let writer = unchecked(REPORT_A, TESTBED_A);
        let group = group(None, &writer, vec![section(Some("b"), 2, None)]);
        let loose = group.html(false, usize::MAX);
        assert!(loose.contains("No Threshold found"), "{loose}");
        assert!(loose.contains(">Latency</a></th>"), "{loose}");
        let strict = group.html(true, usize::MAX);
        assert!(!strict.contains("No Threshold found"), "{strict}");
        assert!(!strict.contains(">Latency</a></th>"), "{strict}");
    }

    // Kills a group comment that warns about a watched section, or that drops its line.
    #[test]
    fn details_say_what_a_changepoint_model_watches() {
        let mut report = report_on(REPORT_A, MAIN, TESTBED_A);
        let mut results = value_less_results();
        for measure in results
            .iter_mut()
            .flatten()
            .flat_map(|result| &mut result.measures)
        {
            for metric in &mut measure.metrics {
                metric.changepoint_thresholds =
                    vec!["cccccccc-cccc-cccc-cccc-cccccccccccc".parse().unwrap()];
            }
        }
        report.results = Some(results);
        let writer = report_comment_for(report);
        let html = group(None, &writer, vec![section(Some("b"), 2, None)]).html(false, usize::MAX);
        assert!(html.contains("Changepoint detection</a> watches"), "{html}");
        assert!(!html.contains("No Threshold found"), "{html}");
    }

    // Kills a group comment that drops a section's warnings or shows them in another section.
    #[test]
    fn details_carry_their_report_s_warnings() {
        let mut warned = report_on(REPORT_A, MAIN, TESTBED_A);
        warned.warnings = Some(vec![warning(
            ReportWarningResource::Variant,
            ReportWarningAction::Skip,
            1,
        )]);
        let warned = report_comment_for(warned);
        let calm = report_comment_for(report_on(REPORT_B, MAIN, TESTBED_B));
        let html =
            group(None, &warned, vec![section(None, 2, Some(&calm))]).html(false, usize::MAX);
        let (first, second) = html.split_once("<summary>Report 2: ").unwrap();
        let (_, first) = first.split_once("<summary>Report 1: ").unwrap();
        assert!(
            first.ends_with("<details><summary>⚠️ Warnings (1)</summary><br /><table><thead><tr><th>Resource</th><th>Action</th><th>Count</th><th>Hint</th></tr></thead><tbody><tr><td>Variant</td><td>Skipped</td><td>1</td><td></td></tr></tbody></table></details></details><details>"),
            "{first}"
        );
        assert!(!second.contains("Warnings"), "{second}");
    }

    // Kills a reduced or summary group comment that drops the warnings, keeps a collapsible
    // section, or counts only the writer's warnings or only the rows.
    #[test]
    fn reduced_and_summary_keep_the_warnings_total() {
        let warned = |report: JsonReport, count| {
            let mut report = report;
            report.warnings = Some(vec![
                warning(
                    ReportWarningResource::Benchmark,
                    ReportWarningAction::Skip,
                    count,
                ),
                warning(
                    ReportWarningResource::Measure,
                    ReportWarningAction::Ignore,
                    1,
                ),
            ]);
            report_comment_for(report)
        };
        let writer = warned(
            with_alerts(
                report_on(REPORT_A, MAIN, TESTBED_A),
                BoundaryLimit::Upper,
                1,
            ),
            3,
        );
        let other = warned(report_on(REPORT_B, MAIN, TESTBED_B), 2);
        let calm = report_comment_for(report_on(REPORT_C, MAIN, TESTBED_C));
        let group = group(
            None,
            &writer,
            vec![
                section(None, 2, Some(&other)),
                section(None, 3, Some(&calm)),
            ],
        );
        let full = group.html(false, usize::MAX);
        assert_eq!(full.matches("<summary>⚠️ Warnings").count(), 2, "{full}");

        let reduced = group.html(false, full.len() - 1);
        assert!(
            reduced.contains(&format!(
                "</tbody></table><p>⚠️ Warnings (7)</p>{TRUNCATED_NOTICE}"
            )),
            "{reduced}"
        );
        let summary = group.html(false, 0);
        assert!(
            summary.contains(&format!(
                "<h3>🚨 1 Alert</h3><p>⚠️ Warnings (7)</p>{TRUNCATED_NOTICE}"
            )),
            "{summary}"
        );
        for html in [reduced, summary] {
            assert_eq!(html.matches("Warnings").count(), 1, "{html}");
        }
    }

    // Kills a record parser that reads a record planted in a benchmark name,
    // which renders unescaped.
    #[test]
    fn record_planted_in_a_benchmark_name_is_not_read() {
        let planted = check(99, Some("success")).html();
        let name = format!("{planted}<div id=\"bencher.dev/projects/");
        let mut report = report_on(REPORT_A, MAIN, TESTBED_A);
        let mut results = named_alert_results();
        results[0][0]["benchmark"]["name"] = name.clone().into();
        report.results = Some(serde_json::from_value(results).unwrap());
        let writer = report_comment_for(report);
        for (others, ids) in [
            (Vec::new(), vec![1]),
            (vec![section(Some("b"), 2, None)], vec![1, 2]),
        ] {
            let html = group(None, &writer, others).html(false, usize::MAX);
            assert!(html.contains(&format!(">{name}</a>")), "{html}");
            let read = SectionCheck::parse_all(&html)
                .into_iter()
                .map(|check| check.id)
                .collect::<Vec<_>>();
            assert_eq!(read, ids, "{html}");
        }
    }

    // Kills an escape that lets a quote or an ampersand through.
    #[test]
    fn escape_html_text() {
        assert_eq!(
            escape(r#"<a title="x">&</a>"#),
            "&lt;a title=&quot;x&quot;&gt;&amp;&lt;/a&gt;"
        );
    }

    // Kills gates that read only the writer's report.
    #[test]
    fn gates_read_every_report() {
        let writer = report_comment(Visibility::Public);
        let other = report_comment_for(with_alerts(
            report_on(REPORT_B, MAIN, TESTBED_B),
            BoundaryLimit::Upper,
            1,
        ));
        let alone = group(None, &writer, Vec::new());
        assert!(!alone.has_alert() && !alone.has_threshold());
        let both = group(
            None,
            &writer,
            vec![section(None, 2, Some(&other)), section(Some("c"), 3, None)],
        );
        assert!(both.has_alert() && both.has_threshold());
    }
}
