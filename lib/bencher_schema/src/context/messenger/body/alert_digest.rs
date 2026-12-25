#![cfg(feature = "plus")]

use std::fmt::{self, Write as _};

use bencher_json::{
    BenchmarkName, BranchName, DateTime, Extent, GitHash, Jwt, MetricName, ParameterSet,
    ResourceName, Scale, Units, UserSlug,
    project::{boundary::BoundaryLimit, head::VersionNumber},
};
use slog::Logger;
use url::Url;

use super::{FmtBody, escape, inline_css, one_line};
use crate::model::user::digest::{
    DigestAlert, DigestChange, DigestProject, DigestVersion, Supersedes,
};

const UNSUBSCRIBE: &str = "Unsubscribe";
const SETTINGS: &str = "Digest settings";
const CHANGEPOINTS: &str = "Changepoints";
/// How many characters of a version's hash it shows, as the console does.
const SHORT_HASH: usize = 7;
const DAY: i64 = 24 * 60 * 60;
/// The fewest decimals a number prints in full with, as a pull request's comment prints them.
const MIN_DECIMALS: usize = 2;
const MIN_SIGNIFICANT: usize = 3;
/// Two different `f64` values print apart at this many significant digits.
const MAX_SIGNIFICANT: usize = 17;
/// A nonzero number this size or more and under the max prints in full, else as a power of ten.
const FULL_MIN: f64 = 1e-3;
const FULL_MAX: f64 = 1e6;

/// The daily alert digest: each project's new alerts and changepoints, then the way out.
pub struct AlertDigestBody {
    projects: Vec<DigestProject>,
    /// When the digest is sent, which a step's age counts to.
    now: DateTime,
    console_url: Url,
    /// The user's Profile, where the digest is set.
    settings_url: Url,
    /// The page whose one press turns the digest off, with the token in its fragment.
    unsubscribe_url: Url,
}

impl AlertDigestBody {
    pub fn new(
        console_url: &Url,
        user: &UserSlug,
        projects: Vec<DigestProject>,
        token: &Jwt,
        now: DateTime,
    ) -> Self {
        Self {
            projects,
            now,
            console_url: console_url.clone(),
            settings_url: console_link(console_url, &format!("/console/users/{user}/settings")),
            unsubscribe_url: unsubscribe_url(console_url, token),
        }
    }

    /// The count of the new alerts, the listed ones and the more alike, and of the new
    /// changepoints, each only when there is one.
    pub fn subject(&self) -> String {
        let alert_count = self
            .projects
            .iter()
            .map(|project| {
                u64::try_from(project.alerts.len())
                    .unwrap_or(u64::MAX)
                    .saturating_add(u64::from(project.more))
            })
            .fold(0, u64::saturating_add);
        let changepoint_count = self
            .projects
            .iter()
            .map(|project| u64::from(project.changepoints))
            .fold(0, u64::saturating_add);
        let new_alerts = format!("{alert_count} new {}", alerts(alert_count));
        let new_changepoints = format!(
            "{changepoint_count} {}",
            plural(changepoint_count, "changepoint")
        );
        match (alert_count, changepoint_count) {
            (_, 0) => format!("{new_alerts} in Bencher"),
            (0, _) => format!("{new_changepoints} in Bencher"),
            _ => format!("{new_alerts} and {new_changepoints} in Bencher"),
        }
    }

    /// The HTML before its styles are inlined, with every name escaped.
    fn template(&self) -> String {
        let projects = self
            .projects
            .iter()
            .map(|project| self.project_template(project))
            .collect::<String>();
        format!(
            "<!doctype html>
<html>
  <head>
    <meta charset=\"utf-8\" />
    <meta name=\"viewport\" content=\"width=device-width, initial-scale=1, shrink-to-fit=no\" />
    <title>{subject}</title>
  </head>
  <body>
    <section class=\"section\">
    <div class=\"container\">
    <div class=\"box\">
      <div class=\"columns is-centered\">
        <div class=\"column\">
          <h1 class=\"title\">{subject}</h1>{projects}
          <hr/>
          <div class=\"content has-text-centered\">
            <p><a href=\"{unsubscribe_url}\">{UNSUBSCRIBE}</a></p>
            <p><a href=\"{settings_url}\">{SETTINGS}</a></p>
          </div>
        </div>
      </div>
    </div>
    </div>
    </section>
  </body>
</html>
",
            subject = escape(&self.subject()),
            unsubscribe_url = escape(self.unsubscribe_url.as_str()),
            settings_url = escape(self.settings_url.as_str()),
        )
    }

    fn project_template(&self, project: &DigestProject) -> String {
        let alerts_url = escape(self.alerts_url(project).as_str());
        let alerts = project
            .alerts
            .iter()
            .fold(String::new(), |mut alerts, alert| {
                let Line { benchmark, rest } = alert_line(alert);
                // Writing to a `String` never fails.
                _ = write!(
                    alerts,
                    "
              <li><a href=\"{alert_url}\">{benchmark}</a>, {rest}: {crossed}</li>",
                    alert_url = escape(self.alert_url(project, alert).as_str()),
                    benchmark = escape(&benchmark),
                    rest = escape(&rest),
                    crossed = escape(&crossed(alert)),
                );
                alerts
            });
        let more = more(project).map_or_default(|more| {
            format!("\n          <p><a href=\"{alerts_url}\">{more}</a></p>")
        });
        let outstanding = outstanding(project).map_or_default(|outstanding| {
            format!("\n          <p><a href=\"{alerts_url}\">{outstanding}</a></p>")
        });
        let alerts = if alerts.is_empty() {
            String::new()
        } else {
            format!(
                "
          <div class=\"content\">
            <ul>{alerts}
            </ul>
          </div>"
            )
        };
        format!(
            "
          <h2 class=\"subtitle\"><a href=\"{heading_url}\">{name}</a></h2>{alerts}{more}{outstanding}{changepoints}",
            heading_url = escape(self.heading_url(project).as_str()),
            name = escape(&one_line(project.name.as_ref())),
            changepoints = self.changepoints_template(project),
        )
    }

    /// The project's new changepoints by version, if it has any.
    fn changepoints_template(&self, project: &DigestProject) -> String {
        if project.versions.is_empty() {
            return String::new();
        }
        let changepoints_url = escape(self.changepoints_url(project).as_str());
        let versions = project
            .versions
            .iter()
            .fold(String::new(), |mut versions, version| {
                let changes = version
                    .changes
                    .iter()
                    .fold(String::new(), |mut changes, change| {
                        // Writing to a `String` never fails.
                        _ = write!(
                            changes,
                            "
                  <li>{line}: {stepped}{superseded}</li>",
                            line = escape(&change_line(change).to_string()),
                            stepped = escape(&stepped(change)),
                            superseded = escape(&superseded(change)),
                        );
                        changes
                    });
                // Writing to a `String` never fails.
                _ = write!(
                    versions,
                    "
              <li><a href=\"{version_url}\">{label}</a>: {summary}
                <ul>{changes}
                </ul>
              </li>",
                    version_url = escape(self.version_url(project, version).as_str()),
                    label = escape(&label(version.number, version.hash.as_ref())),
                    summary = escape(&self.summary(version)),
                );
                versions
            });
        let more = more_versions(project).map_or_default(|more| {
            format!("\n          <p><a href=\"{changepoints_url}\">{more}</a></p>")
        });
        format!(
            "
          <h3 class=\"subtitle\"><a href=\"{changepoints_url}\">{CHANGEPOINTS}</a></h3>
          <div class=\"content\">
            <ul>{versions}
            </ul>
          </div>{more}"
        )
    }

    /// How many lines stepped at the version, which way, in which measures, and how long ago it
    /// was first measured.
    fn summary(&self, version: &DigestVersion) -> String {
        let DigestVersion {
            up,
            down,
            measures,
            first_measured,
            ..
        } = version;
        let lines = up.saturating_add(*down);
        let lines = format!("{lines} {}", plural(u64::from(lines), "line"));
        let stepped = match (up, down) {
            (_, 0) => format!("{lines} stepped up"),
            (0, _) => format!("{lines} stepped down"),
            _ => format!("{lines} stepped, {up} up and {down} down,"),
        };
        let measures = measures
            .iter()
            .map(|measure| one_line(measure.as_ref()))
            .collect::<Vec<_>>();
        let age = first_measured.map_or_default(|first_measured| {
            let days = self
                .now
                .timestamp()
                .saturating_sub(first_measured.timestamp())
                .div_euclid(DAY);
            match days {
                ..=0 => ", first measured in the last day".to_owned(),
                1 => ", first measured 1 day ago".to_owned(),
                days => format!(", first measured {days} days ago"),
            }
        });
        format!(
            "{stepped} in {measures}{age}",
            measures = and_list(&measures)
        )
    }

    /// Where the project's heading links: its alerts page, or its Changepoints tab when it lists
    /// no alert.
    fn heading_url(&self, project: &DigestProject) -> Url {
        if project.alerts.is_empty() {
            self.changepoints_url(project)
        } else {
            self.alerts_url(project)
        }
    }

    /// The project's alerts page in the console.
    fn alerts_url(&self, project: &DigestProject) -> Url {
        console_link(
            &self.console_url,
            &format!("/console/projects/{slug}/alerts", slug = project.slug),
        )
    }

    /// The project's Changepoints tab in the console.
    fn changepoints_url(&self, project: &DigestProject) -> Url {
        console_link(
            &self.console_url,
            &format!(
                "/console/projects/{slug}/alerts/changepoints",
                slug = project.slug
            ),
        )
    }

    /// The project's Changepoints tab in the console, filtered to the version.
    fn version_url(&self, project: &DigestProject, version: &DigestVersion) -> Url {
        let mut url = self.changepoints_url(project);
        url.set_query(Some(&format!("version={}", version.uuid)));
        url
    }

    /// The alert's page in the console.
    fn alert_url(&self, project: &DigestProject, alert: &DigestAlert) -> Url {
        console_link(
            &self.console_url,
            &format!(
                "/console/projects/{slug}/alerts/{uuid}",
                slug = project.slug,
                uuid = alert.uuid
            ),
        )
    }
}

// Never prints the unsubscribe link, which carries its token.
impl fmt::Debug for AlertDigestBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AlertDigestBody")
            .field("projects", &self.projects.len())
            .finish_non_exhaustive()
    }
}

impl FmtBody for AlertDigestBody {
    fn text(&self) -> String {
        let mut lines = vec![self.subject()];
        for project in &self.projects {
            let alerts_url = self.alerts_url(project);
            lines.push(String::new());
            lines.push(format!(
                "{name}: {heading_url}",
                name = one_line(project.name.as_ref()),
                heading_url = self.heading_url(project)
            ));
            for alert in &project.alerts {
                lines.push(format!(
                    "- {line}: {crossed}",
                    line = alert_line(alert),
                    crossed = crossed(alert),
                ));
                lines.push(format!("  {}", self.alert_url(project, alert)));
            }
            lines.extend(more(project).map(|more| format!("{more}: {alerts_url}")));
            lines.extend(
                outstanding(project).map(|outstanding| format!("{outstanding}: {alerts_url}")),
            );
            if !project.versions.is_empty() {
                let changepoints_url = self.changepoints_url(project);
                lines.push(format!("{CHANGEPOINTS}: {changepoints_url}"));
                for version in &project.versions {
                    lines.push(format!(
                        "- {label}: {summary}",
                        label = label(version.number, version.hash.as_ref()),
                        summary = self.summary(version),
                    ));
                    lines.push(format!("  {}", self.version_url(project, version)));
                    for change in &version.changes {
                        lines.push(format!(
                            "  - {line}: {stepped}{superseded}",
                            line = change_line(change),
                            stepped = stepped(change),
                            superseded = superseded(change),
                        ));
                    }
                }
                lines.extend(
                    more_versions(project).map(|more| format!("{more}: {changepoints_url}")),
                );
            }
        }
        lines.push(String::new());
        lines.push(format!("{UNSUBSCRIBE}: {}", self.unsubscribe_url));
        lines.push(format!("{SETTINGS}: {}", self.settings_url));
        lines.push(String::new());
        lines.join("\n")
    }

    fn html(&self, log: &Logger) -> String {
        inline_css(log, self.template())
    }
}

/// The page whose one press turns off what the token names, with the token in its fragment.
pub(super) fn unsubscribe_url(console_url: &Url, token: &Jwt) -> Url {
    let mut url = console_link(console_url, "/auth/unsubscribe");
    url.set_fragment(Some(&format!("token={}", token.as_ref())));
    url
}

/// Where a mail client's own unsubscribe button posts: the API's endpoint, through the console's
/// relay, with the token in its query.
pub fn list_unsubscribe_url(console_url: &Url, token: &Jwt) -> Url {
    let mut url = console_link(console_url, "/api/v0/auth/unsubscribe");
    url.set_query(Some(&format!("token={}", token.as_ref())));
    url
}

/// The console's page at `path`.
pub(super) fn console_link(console_url: &Url, path: &str) -> Url {
    let mut url = console_url.clone();
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    url
}

/// The line an alert is on.
fn alert_line(alert: &DigestAlert) -> Line {
    Line::new(
        &alert.benchmark,
        &alert.parameters,
        &alert.measure,
        &alert.metric,
        &alert.branch,
        &alert.testbed,
    )
}

/// The line that stepped.
fn change_line(change: &DigestChange) -> Line {
    Line::new(
        &change.benchmark,
        &change.parameters,
        &change.measure,
        &change.metric,
        &change.branch,
        &change.testbed,
    )
}

/// A line as a pull request's comment names it: its benchmark with its variant's parameters,
/// then its measure with a colon and its metric unless that is `value`, its branch, and its
/// testbed.
struct Line {
    /// The benchmark with its variant's parameters.
    benchmark: String,
    /// The measure with its metric, the branch, and the testbed.
    rest: String,
}

impl Line {
    fn new(
        benchmark: &BenchmarkName,
        parameters: &ParameterSet,
        measure: &ResourceName,
        metric: &MetricName,
        branch: &BranchName,
        testbed: &ResourceName,
    ) -> Self {
        let [benchmark, measure, branch, testbed] = [
            benchmark.as_ref(),
            measure.as_ref(),
            branch.as_ref(),
            testbed.as_ref(),
        ]
        .map(one_line);
        let benchmark = parameters.tags().fold(benchmark, |mut benchmark, tag| {
            benchmark.push(' ');
            benchmark.push_str(&one_line(&tag));
            benchmark
        });
        let measure = if *metric == MetricName::value() {
            measure
        } else {
            format!("{measure}: {}", one_line(metric.as_ref()))
        };
        Self {
            benchmark,
            rest: format!("{measure}, {branch}, {testbed}"),
        }
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {}", self.benchmark, self.rest)
    }
}

/// The value, the side of the limit it landed on, and the limit, in the measure's units scaled as
/// a pull request's comment scales them.
fn crossed(alert: &DigestAlert) -> String {
    let (direction, side) = match alert.side {
        BoundaryLimit::Lower => ("below", "lower"),
        BoundaryLimit::Upper => ("above", "upper"),
    };
    let limits = [alert.lower_limit, alert.upper_limit];
    let extent = Extent::new(alert.value, limits.into_iter().flatten());
    let (factor, symbol) = scaled(extent, &alert.units, &alert.scale);
    let value = alert.value / factor;
    if let Some(limit) = alert.limit() {
        let (value, limit) = apart(value, limit / factor);
        format!("{value}{symbol} {direction} the {side} limit of {limit}{symbol}")
    } else {
        format!(
            "{value}{symbol} {direction} the {side} limit",
            value = significant(value, 0)
        )
    }
}

/// A version's number, and its short hash if it has one.
fn label(number: VersionNumber, hash: Option<&GitHash>) -> String {
    hash.map_or_else(
        || format!("Version {number}"),
        |hash| {
            let short = hash.as_ref().chars().take(SHORT_HASH).collect::<String>();
            format!("Version {number} ({short})")
        },
    )
}

/// The mark of a step that supersedes another: the version it moved from, labeled as its own
/// version is, or that it was confirmed again at its own version.
fn superseded(change: &DigestChange) -> String {
    change
        .supersedes
        .as_ref()
        .map_or_default(|supersedes| match supersedes {
            Supersedes::Moved { number, hash } => {
                format!(", moved from {}", label(*number, hash.as_ref()))
            },
            Supersedes::ConfirmedAgain => ", confirmed again".to_owned(),
        })
}

/// The means before and after the step, in the measure's units scaled together, and the change
/// in percent of the mean before, unless that mean is 0.
fn stepped(change: &DigestChange) -> String {
    let DigestChange {
        mean_before,
        mean_after,
        ..
    } = *change;
    let extent = Extent::new(mean_before, [mean_after]);
    let (scaled, symbol) = scaled(extent, &change.units, &change.scale);
    let (before, after) = apart(mean_before / scaled, mean_after / scaled);
    let means = format!("{before}{symbol} to {after}{symbol}");
    if mean_before == 0.0 {
        return means;
    }
    let percent = (mean_after / mean_before.abs() - mean_before.signum()) * 100.0;
    let digits = if percent.abs() < FULL_MAX {
        Units::format_decimals(percent.abs(), 1)
    } else {
        format!("{:.2e}", percent.abs())
    };
    let sign = if percent < 0.0 && digits != "0.0" {
        "-"
    } else {
        "+"
    };
    format!("{means}, {sign}{digits}%")
}

/// The factor that every number of `extent` is divided by in `units` with `scale`, and the symbol
/// they print with, with its space.
fn scaled(extent: Extent, units: &ResourceName, scale: &Scale) -> (f64, String) {
    let scaled = Units::new(extent, units, scale);
    // Units with no symbol in parentheses print whole, as the console prints them.
    let symbol = if scale.is_empty() && !has_symbol(units.as_ref()) {
        scaled.scale_units()
    } else {
        scaled.scale_units_symbol()
    };
    // An empty symbol takes no space, as a pull request's comment prints it.
    let symbol = match one_line(symbol).as_str() {
        "" => String::new(),
        symbol => format!(" {symbol}"),
    };
    (scaled.scale_factor().into_inner(), symbol)
}

/// Whether the units name a symbol in parentheses, as "nanoseconds (ns)" does.
fn has_symbol(units: &str) -> bool {
    units
        .split_once('(')
        .is_some_and(|(_, delimited)| delimited.contains(')'))
}

/// `value` and `limit`, or 2 means, with the fewest extra digits at which they print as
/// different numbers.
fn apart(value: f64, limit: f64) -> (String, String) {
    (0..=MAX_SIGNIFICANT - MIN_SIGNIFICANT)
        .map(|extra| (significant(value, extra), significant(limit, extra)))
        .find(|(value, limit)| value != limit)
        .unwrap_or_else(|| (significant(value, 0), significant(limit, 0)))
}

/// `number` with `extra` digits past its 3 significant digits.
fn significant(number: f64, extra: usize) -> String {
    if number == 0.0 || (FULL_MIN..FULL_MAX).contains(&number.abs()) {
        Units::format_decimals(number, full_decimals(number) + extra)
    } else {
        format!(
            "{number:.decimals$e}",
            decimals = MIN_SIGNIFICANT - 1 + extra
        )
    }
}

/// The fewest decimals, at least 2, that print 3 significant digits of a nonzero `number`.
fn full_decimals(number: f64) -> usize {
    (MIN_DECIMALS..MAX_SIGNIFICANT)
        .find(|&decimals| {
            let digits = Units::format_decimals(number, decimals)
                .bytes()
                .filter(u8::is_ascii_digit)
                .skip_while(|&digit| digit == b'0')
                .count();
            digits >= MIN_SIGNIFICANT
        })
        .unwrap_or(MIN_DECIMALS)
}

/// The count of the project's new alerts past the ones listed, if any.
fn more(project: &DigestProject) -> Option<String> {
    (project.more > 0).then(|| format!("and {} more", project.more))
}

/// The count of the project's alerts outstanding from before, if any.
fn outstanding(project: &DigestProject) -> Option<String> {
    let count = project.outstanding;
    (count > 0).then(|| {
        format!(
            "{count} {} outstanding from previous days",
            alerts(u64::from(count))
        )
    })
}

/// The count of the project's versions with a new changepoint past the ones listed, if any.
fn more_versions(project: &DigestProject) -> Option<String> {
    (project.more_versions > 0).then(|| format!("and {} more", project.more_versions))
}

fn alerts(count: u64) -> &'static str {
    if count == 1 { "alert" } else { "alerts" }
}

/// The noun, with an `s` unless the count is 1.
fn plural(count: u64, noun: &str) -> String {
    if count == 1 {
        noun.to_owned()
    } else {
        format!("{noun}s")
    }
}

/// The items joined with commas and a last "and", as "A, B, and C".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        AlertUuid, DateTime, MetricName, ParameterSet, ProjectUuid, Scale, VersionUuid,
        project::{boundary::BoundaryLimit, head::VersionNumber},
    };
    use pretty_assertions::assert_eq;

    use super::{AlertDigestBody, FmtBody as _, crossed, list_unsubscribe_url};
    use crate::model::user::digest::{
        DigestAlert, DigestChange, DigestProject, DigestVersion, Supersedes,
    };

    const CONSOLE: &str = "https://bencher.example";
    const TOKEN: &str = "aaaa.bbbb.cccc";
    const ALERT_A: &str = "00000000-0000-0000-0000-00000000000a";
    const ALERT_B1: &str = "00000000-0000-0000-0000-0000000000b1";
    const ALERT_B2: &str = "00000000-0000-0000-0000-0000000000b2";
    const VERSION_A: &str = "00000000-0000-0000-0000-0000000000c1";
    const VERSION_B: &str = "00000000-0000-0000-0000-0000000000c2";
    const HASH: &str = "1234567890abcdef1234567890abcdef12345678";
    const DAY: i64 = 24 * 60 * 60;

    // A digest of two projects, one with a single alert and one past its listed alerts with more
    // and outstanding: each project's line, each alert's line with its side of the limit, and
    // the way out, in both parts, every link absolute.
    #[test]
    fn two_projects_one_with_more_and_outstanding() {
        let body = body(vec![
            project(
                "Hashbrown",
                "hashbrown",
                vec![alert(
                    ALERT_A,
                    "blake3",
                    20.6,
                    Some(18.2),
                    BoundaryLimit::Upper,
                )],
                0,
                0,
            ),
            project(
                "Tater Tot",
                "tater-tot",
                vec![
                    alert(
                        ALERT_B1,
                        "sha256",
                        1234.5,
                        Some(1500.0),
                        BoundaryLimit::Lower,
                    ),
                    alert(ALERT_B2, "xxh3", 3.0, None, BoundaryLimit::Upper),
                ],
                3,
                4,
            ),
        ]);

        assert_eq!(body.subject(), "6 new alerts in Bencher");
        assert_eq!(
            body.text(),
            format!(
                "6 new alerts in Bencher

Hashbrown: {CONSOLE}/console/projects/hashbrown/alerts
- blake3, Latency, main, ubuntu-latest: 20.60 ns above the upper limit of 18.20 ns
  {CONSOLE}/console/projects/hashbrown/alerts/{ALERT_A}

Tater Tot: {CONSOLE}/console/projects/tater-tot/alerts
- sha256, Latency, main, ubuntu-latest: 1.23 µs below the lower limit of 1.50 µs
  {CONSOLE}/console/projects/tater-tot/alerts/{ALERT_B1}
- xxh3, Latency, main, ubuntu-latest: 3.00 ns above the upper limit
  {CONSOLE}/console/projects/tater-tot/alerts/{ALERT_B2}
and 3 more: {CONSOLE}/console/projects/tater-tot/alerts
4 alerts outstanding from previous days: {CONSOLE}/console/projects/tater-tot/alerts

Unsubscribe: {CONSOLE}/auth/unsubscribe#token={TOKEN}
Digest settings: {CONSOLE}/console/users/ada-lovelace/settings
"
            )
        );

        let template = body.template();
        for expected in [
            "<title>6 new alerts in Bencher</title>".to_owned(),
            format!(
                "<h2 class=\"subtitle\"><a href=\"{CONSOLE}/console/projects/hashbrown/alerts\">Hashbrown</a></h2>"
            ),
            format!(
                "<li><a href=\"{CONSOLE}/console/projects/hashbrown/alerts/{ALERT_A}\">blake3</a>, Latency, main, ubuntu-latest: 20.60 ns above the upper limit of 18.20 ns</li>"
            ),
            format!(
                "<li><a href=\"{CONSOLE}/console/projects/tater-tot/alerts/{ALERT_B1}\">sha256</a>, Latency, main, ubuntu-latest: 1.23 µs below the lower limit of 1.50 µs</li>"
            ),
            format!(
                "<li><a href=\"{CONSOLE}/console/projects/tater-tot/alerts/{ALERT_B2}\">xxh3</a>, Latency, main, ubuntu-latest: 3.00 ns above the upper limit</li>"
            ),
            format!(
                "<p><a href=\"{CONSOLE}/console/projects/tater-tot/alerts\">and 3 more</a></p>"
            ),
            format!(
                "<p><a href=\"{CONSOLE}/console/projects/tater-tot/alerts\">4 alerts outstanding from previous days</a></p>"
            ),
            format!("<a href=\"{CONSOLE}/auth/unsubscribe#token={TOKEN}\">Unsubscribe</a>"),
            format!(
                "<a href=\"{CONSOLE}/console/users/ada-lovelace/settings\">Digest settings</a>"
            ),
        ] {
            assert!(template.contains(&expected), "{expected}\n{template}");
        }
        // The project with neither more nor outstanding alerts says nothing of them.
        assert_eq!(template.matches("more</a>").count(), 1, "{template}");
        assert_eq!(template.matches("outstanding").count(), 1, "{template}");
    }

    // The subject counts the listed alerts and the more alike, and says alert of one.
    #[test]
    fn subject_is_singular_for_one_alert() {
        let one = vec![alert(
            ALERT_A,
            "blake3",
            20.6,
            Some(18.2),
            BoundaryLimit::Upper,
        )];
        assert_eq!(
            body(vec![project("Hashbrown", "hashbrown", one.clone(), 0, 0)]).subject(),
            "1 new alert in Bencher"
        );
        assert_eq!(
            body(vec![project("Hashbrown", "hashbrown", one, 1, 0)]).subject(),
            "2 new alerts in Bencher"
        );
        let text = body(vec![project(
            "Hashbrown",
            "hashbrown",
            vec![alert(
                ALERT_A,
                "blake3",
                20.6,
                Some(18.2),
                BoundaryLimit::Upper,
            )],
            1,
            1,
        )])
        .text();
        assert!(text.contains("\nand 1 more: "), "{text}");
        assert!(
            text.contains("\n1 alert outstanding from previous days: "),
            "{text}"
        );
    }

    // A name a person chooses reaches the HTML part as text, in every place it appears, and the
    // text part as it is.
    #[test]
    fn html_escapes_every_name() {
        const CHOSEN: &str = "<b>&\"x";
        const ESCAPED: &str = "&lt;b&gt;&amp;&quot;x";
        let mut alert = alert(ALERT_A, CHOSEN, 20.6, Some(18.2), BoundaryLimit::Upper);
        alert.parameters = format!("{{\"chosen\": {CHOSEN:?}}}").parse().unwrap();
        alert.measure = CHOSEN.parse().unwrap();
        alert.metric = CHOSEN.parse().unwrap();
        alert.units = CHOSEN.parse().unwrap();
        alert.branch = CHOSEN.parse().unwrap();
        alert.testbed = CHOSEN.parse().unwrap();
        let body = body(vec![project(CHOSEN, "hashbrown", vec![alert], 0, 0)]);

        let template = body.template();
        assert!(!template.contains(CHOSEN), "{template}");
        // The project, then the benchmark, the parameter, the measure, the metric, the branch,
        // the testbed, and the units of the value and of the limit.
        assert_eq!(template.matches(ESCAPED).count(), 9, "{template}");
        let text = body.text();
        assert_eq!(text.matches(CHOSEN).count(), 9, "{text}");
    }

    // An alert names its line as a pull request's comment does: the benchmark with its variant's
    // parameters, and the measure with a colon and its metric unless that is `value`, in both
    // parts, the benchmark and its parameters the link in the HTML.
    // Kills a line that drops the parameters or the metric, or names `value`.
    #[test]
    fn an_alert_names_its_line_in_full() {
        for (parameters, metric, benchmark, rest) in [
            ("{}", "value", "blake3", "Latency, main, ubuntu-latest"),
            (
                r#"{"size": 64, "warm": true}"#,
                "value",
                "blake3 size=64 warm=true",
                "Latency, main, ubuntu-latest",
            ),
            (
                "{}",
                "median",
                "blake3",
                "Latency: median, main, ubuntu-latest",
            ),
            (
                r#"{"size": 64}"#,
                "median",
                "blake3 size=64",
                "Latency: median, main, ubuntu-latest",
            ),
        ] {
            let alert = DigestAlert {
                parameters: parameters.parse().unwrap(),
                metric: metric.parse().unwrap(),
                ..alert(ALERT_A, "blake3", 20.6, Some(18.2), BoundaryLimit::Upper)
            };
            let body = body(vec![project("Hashbrown", "hashbrown", vec![alert], 0, 0)]);
            let crossed = "20.60 ns above the upper limit of 18.20 ns";

            let text = body.text();
            assert!(
                text.contains(&format!("\n- {benchmark}, {rest}: {crossed}\n")),
                "{benchmark}, {rest}\n{text}"
            );
            let template = body.template();
            assert!(
                template.contains(&format!(
                    "<li><a href=\"{CONSOLE}/console/projects/hashbrown/alerts/{ALERT_A}\">{benchmark}</a>, {rest}: {crossed}</li>"
                )),
                "{benchmark}, {rest}\n{template}"
            );
        }
    }

    // A value and its limit print in the measure's units, scaled together, with as many decimals
    // as tell them apart, and a unit with no symbol prints whole at any scale.
    // Kills a line that drops the units, scales the two apart, or prints them as one number.
    #[test]
    fn value_and_limit_print_in_units_and_apart() {
        for (units, value, limit, side, crossed) in [
            (
                "ratio",
                0.0042,
                0.004,
                BoundaryLimit::Upper,
                "0.00420 ratio above the upper limit of 0.00400 ratio",
            ),
            (
                "ratio",
                5_000.0,
                4_000.0,
                BoundaryLimit::Upper,
                "5.00 ratio x 1e3 above the upper limit of 4.00 ratio x 1e3",
            ),
            (
                "ratio",
                -0.0042,
                0.0,
                BoundaryLimit::Lower,
                "-0.00420 ratio below the lower limit of 0.00 ratio",
            ),
            (
                "nanoseconds (ns)",
                1_234_567_890.0,
                1.1e9,
                BoundaryLimit::Upper,
                "1.23 s above the upper limit of 1.10 s",
            ),
            (
                "bytes (B)",
                2_500_000.0,
                2_499_999.0,
                BoundaryLimit::Upper,
                "2.500000 MB above the upper limit of 2.499999 MB",
            ),
        ] {
            let alert = DigestAlert {
                units: units.parse().unwrap(),
                scale: Scale::for_units(&units.parse().unwrap()),
                ..alert(ALERT_A, "blake3", value, Some(limit), side)
            };
            let text = body(vec![project("Hashbrown", "hashbrown", vec![alert], 0, 0)]).text();
            assert!(
                text.contains(&format!(
                    "\n- blake3, Latency, main, ubuntu-latest: {crossed}\n"
                )),
                "{text}"
            );
        }
    }

    // A limit small next to its value keeps 3 significant digits, so it never prints as zero.
    #[test]
    fn a_small_limit_keeps_three_significant_digits() {
        assert_eq!(
            [
                crossed_in("ratio", 0.012, 0.004),
                crossed_in("ratio", 12.0, 0.004)
            ],
            [
                "0.0120 ratio above the upper limit of 0.00400 ratio",
                "12.00 ratio above the upper limit of 0.00400 ratio",
            ]
        );
    }

    // A number far from its unit prints as a power of ten, never as hundreds of digits, with as
    // many digits as tell it from its limit.
    #[test]
    fn a_far_number_prints_as_a_power_of_ten() {
        assert_eq!(
            [
                crossed_in("ratio", 1e-300, 9e-301),
                crossed_in("ratio", 1.0001e-300, 1e-300),
                crossed_in("nanoseconds (ns)", 1e300, 9e299)
            ],
            [
                "1.00e-300 ratio above the upper limit of 9.00e-301 ratio",
                "1.0001e-300 ratio above the upper limit of 1.0000e-300 ratio",
                "2.78e287 h above the upper limit of 2.50e287 h",
            ]
        );
    }

    // Kills a scale that changes how a digest prints times or bytes, but for an alert or a step
    // in seconds that is wholly under 1.
    #[test]
    fn times_and_bytes_print_as_they_did_before_scales() {
        for line in include_str!("alert_digest.tsv").lines() {
            let cells = line.split('\t').collect::<Vec<_>>();
            let [units, value, lower, upper, printed] = cells[..] else {
                panic!("not an alert: {line}")
            };
            assert_eq!(
                digest_in(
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

    // Kills a digest that prints in the default of the units where the measure has steps of its
    // own or none, and one that drops a symbol with no parentheses or takes the whole text of a
    // step for its symbol.
    #[test]
    fn values_print_in_the_steps_of_their_measure() {
        let printed = |units: &str, scale: &str, value: f64, limit: f64| {
            let alert = DigestAlert {
                units: units.parse().unwrap(),
                scale: scale.parse().unwrap(),
                ..alert(ALERT_A, "blake3", value, Some(limit), BoundaryLimit::Upper)
            };
            let change = DigestChange {
                scale: scale.parse().unwrap(),
                ..change("blake3", units, limit, value)
            };
            [crossed(&alert), super::stepped(&change)]
        };
        let thousands = r#"[{"factor":1000,"units":"thousand operations (Kops)"}]"#;
        for (printed, expected) in [
            (
                printed("bytes (B)", "[]", 5e9, 4e9),
                [
                    "5.00 B x 1e9 above the upper limit of 4.00 B x 1e9",
                    "4.00 B x 1e9 to 5.00 B x 1e9, +25.0%",
                ],
            ),
            (
                printed("ops/sec", thousands, 5e3, 4e3),
                [
                    "5.00 Kops above the upper limit of 4.00 Kops",
                    "4.00 Kops to 5.00 Kops, +25.0%",
                ],
            ),
            (
                printed("ops/sec", thousands, 5.0, 4.0),
                [
                    "5.00 ops/sec above the upper limit of 4.00 ops/sec",
                    "4.00 ops/sec to 5.00 ops/sec, +25.0%",
                ],
            ),
        ] {
            assert_eq!(printed, expected);
        }
        assert_eq!(
            crossed_in("seconds (s)", 0.003, 0.002),
            "3.00 ms above the upper limit of 2.00 ms"
        );
    }

    // An empty symbol adds no space, at its own scale or past it.
    #[test]
    fn an_empty_symbol_adds_no_spaces() {
        assert_eq!(
            [
                crossed_in("odd ()", 5.0, 4.0),
                crossed_in("odd ()", 5_000.0, 4_000.0)
            ],
            [
                "5.00 above the upper limit of 4.00",
                "5.00 x 1e3 above the upper limit of 4.00 x 1e3",
            ]
        );
    }

    // The scale counts the limit the value did not cross too, as a pull request's comment does.
    #[test]
    fn scale_counts_both_limits() {
        let alert = DigestAlert {
            lower_limit: Some(2_000_000.0),
            ..alert(
                ALERT_A,
                "blake3",
                1_234_567_890.0,
                Some(1.1e9),
                BoundaryLimit::Upper,
            )
        };
        let text = body(vec![project("Hashbrown", "hashbrown", vec![alert], 0, 0)]).text();
        assert!(
            text.contains(": 1,234.57 ms above the upper limit of 1,100.00 ms\n"),
            "{text}"
        );
    }

    // The subject counts the new alerts and the new changepoints, each only when there is one,
    // across every project, listed or not, in the singular for one.
    // Kills a subject that counts only one kind, counts listed versions in place of changepoints,
    // or leaves out a project.
    #[test]
    fn subject_counts_alerts_and_changepoints() {
        let one_alert = || {
            vec![alert(
                ALERT_A,
                "blake3",
                20.6,
                Some(18.2),
                BoundaryLimit::Upper,
            )]
        };
        let one_version = || {
            vec![version(
                VERSION_A,
                42,
                None,
                (1, 0),
                &["Latency"],
                vec![change("blake3", "nanoseconds (ns)", 100.0, 110.0)],
                None,
            )]
        };
        let alerts = |count| project("Hashbrown", "hashbrown", one_alert(), count, 0);
        let changepoints = |count| {
            stepped(
                project("Tater Tot", "tater-tot", Vec::new(), 0, 0),
                one_version(),
                0,
                count,
            )
        };
        let both = |alerts, changepoints| {
            stepped(
                project("Hashbrown", "hashbrown", one_alert(), alerts, 0),
                one_version(),
                1,
                changepoints,
            )
        };
        for (projects, subject) in [
            (vec![alerts(2)], "3 new alerts in Bencher"),
            (vec![changepoints(1)], "1 changepoint in Bencher"),
            (vec![changepoints(2)], "2 changepoints in Bencher"),
            (
                vec![alerts(2), changepoints(2)],
                "3 new alerts and 2 changepoints in Bencher",
            ),
            (vec![both(0, 1)], "1 new alert and 1 changepoint in Bencher"),
            (
                vec![both(0, 5), changepoints(4)],
                "1 new alert and 9 changepoints in Bencher",
            ),
        ] {
            let body = body(projects);
            assert_eq!(body.subject(), subject);
            assert!(
                body.template()
                    .contains(&format!("<title>{subject}</title>")),
                "{subject}"
            );
            assert!(
                body.text().starts_with(&format!("{subject}\n")),
                "{subject}"
            );
        }
    }

    // Each project's changepoints follow its alerts: a heading that links to its Changepoints tab,
    // then one item per version with its number and short hash, how many lines stepped up and
    // down, their measures, the step's age, a link to the tab filtered to the version, and its
    // largest changes with their lines, their means in the measure's units, and their percents,
    // then a count of the versions past the ones listed. Both parts, every link absolute.
    #[test]
    fn changepoints_follow_the_alerts_grouped_by_version() {
        let body = body(vec![stepped(
            project(
                "Hashbrown",
                "hashbrown",
                vec![alert(
                    ALERT_A,
                    "blake3",
                    20.6,
                    Some(18.2),
                    BoundaryLimit::Upper,
                )],
                0,
                0,
            ),
            vec![
                version(
                    VERSION_A,
                    42,
                    Some(HASH),
                    (4, 0),
                    &["Latency"],
                    vec![
                        change("blake3", "nanoseconds (ns)", 100.0, 121.4),
                        change("sha256", "nanoseconds (ns)", 0.0, 5.0),
                        change("xxh3", "nanoseconds (ns)", 1_000.0, 1_100.0),
                    ],
                    Some(47),
                ),
                version(
                    VERSION_B,
                    7,
                    None,
                    (1, 2),
                    &["Latency", "Throughput"],
                    vec![change("md5", "operations (ops)", 200.0, 150.0)],
                    None,
                ),
            ],
            3,
            9,
        )]);

        assert_eq!(
            body.text(),
            format!(
                "1 new alert and 9 changepoints in Bencher

Hashbrown: {CONSOLE}/console/projects/hashbrown/alerts
- blake3, Latency, main, ubuntu-latest: 20.60 ns above the upper limit of 18.20 ns
  {CONSOLE}/console/projects/hashbrown/alerts/{ALERT_A}
Changepoints: {CONSOLE}/console/projects/hashbrown/alerts/changepoints
- Version 42 (1234567): 4 lines stepped up in Latency, first measured 47 days ago
  {CONSOLE}/console/projects/hashbrown/alerts/changepoints?version={VERSION_A}
  - blake3, Latency, main, ubuntu-latest: 100.00 ns to 121.40 ns, +21.4%
  - sha256, Latency, main, ubuntu-latest: 0.00 ns to 5.00 ns
  - xxh3, Latency, main, ubuntu-latest: 1.00 µs to 1.10 µs, +10.0%
- Version 7: 3 lines stepped, 1 up and 2 down, in Latency and Throughput
  {CONSOLE}/console/projects/hashbrown/alerts/changepoints?version={VERSION_B}
  - md5, Latency, main, ubuntu-latest: 200.00 ops to 150.00 ops, -25.0%
and 3 more: {CONSOLE}/console/projects/hashbrown/alerts/changepoints

Unsubscribe: {CONSOLE}/auth/unsubscribe#token={TOKEN}
Digest settings: {CONSOLE}/console/users/ada-lovelace/settings
"
            )
        );

        let template = body.template();
        for expected in [
            format!(
                "<h2 class=\"subtitle\"><a href=\"{CONSOLE}/console/projects/hashbrown/alerts\">Hashbrown</a></h2>"
            ),
            format!(
                "<h3 class=\"subtitle\"><a href=\"{CONSOLE}/console/projects/hashbrown/alerts/changepoints\">Changepoints</a></h3>"
            ),
            format!(
                "<li><a href=\"{CONSOLE}/console/projects/hashbrown/alerts/changepoints?version={VERSION_A}\">Version 42 (1234567)</a>: 4 lines stepped up in Latency, first measured 47 days ago"
            ),
            "<li>blake3, Latency, main, ubuntu-latest: 100.00 ns to 121.40 ns, +21.4%</li>"
                .to_owned(),
            "<li>sha256, Latency, main, ubuntu-latest: 0.00 ns to 5.00 ns</li>".to_owned(),
            "<li>xxh3, Latency, main, ubuntu-latest: 1.00 µs to 1.10 µs, +10.0%</li>".to_owned(),
            format!(
                "<li><a href=\"{CONSOLE}/console/projects/hashbrown/alerts/changepoints?version={VERSION_B}\">Version 7</a>: 3 lines stepped, 1 up and 2 down, in Latency and Throughput"
            ),
            "<li>md5, Latency, main, ubuntu-latest: 200.00 ops to 150.00 ops, -25.0%</li>"
                .to_owned(),
            format!(
                "<p><a href=\"{CONSOLE}/console/projects/hashbrown/alerts/changepoints\">and 3 more</a></p>"
            ),
        ] {
            assert!(template.contains(&expected), "{expected}\n{template}");
        }
        let alerts = template.find(&format!("alerts/{ALERT_A}")).unwrap();
        let changepoints = template.find(">Changepoints</a></h3>").unwrap();
        assert!(alerts < changepoints, "{template}");
    }

    // A project with only changepoints lists no alerts and no outstanding count, links its heading
    // to its Changepoints tab in both parts, and says nothing of more versions when there are none.
    // Kills a heading that links a project with no alert to its alerts.
    #[test]
    fn a_project_with_only_changepoints_lists_no_alerts() {
        let body = body(vec![stepped(
            project("Tater Tot", "tater-tot", Vec::new(), 0, 0),
            vec![version(
                VERSION_A,
                3,
                None,
                (0, 1),
                &["Throughput"],
                vec![change("md5", "operations (ops)", 200.0, 150.0)],
                None,
            )],
            0,
            1,
        )]);

        assert_eq!(
            body.text(),
            format!(
                "1 changepoint in Bencher

Tater Tot: {CONSOLE}/console/projects/tater-tot/alerts/changepoints
Changepoints: {CONSOLE}/console/projects/tater-tot/alerts/changepoints
- Version 3: 1 line stepped down in Throughput
  {CONSOLE}/console/projects/tater-tot/alerts/changepoints?version={VERSION_A}
  - md5, Latency, main, ubuntu-latest: 200.00 ops to 150.00 ops, -25.0%

Unsubscribe: {CONSOLE}/auth/unsubscribe#token={TOKEN}
Digest settings: {CONSOLE}/console/users/ada-lovelace/settings
"
            )
        );
        let template = body.template();
        let heading = format!(
            "<h2 class=\"subtitle\"><a href=\"{CONSOLE}/console/projects/tater-tot/alerts/changepoints\">Tater Tot</a></h2>"
        );
        assert!(template.contains(&heading), "{template}");
        assert_eq!(template.matches("<ul>").count(), 2, "{template}");
        assert!(!template.contains("more</a>"), "{template}");
        assert!(!template.contains("outstanding"), "{template}");
    }

    // A single version past the ones listed is counted as one more, in both parts.
    // Kills a count of more versions that needs 2.
    #[test]
    fn one_more_version_is_counted() {
        let body = body(vec![stepped(
            project("Tater Tot", "tater-tot", Vec::new(), 0, 0),
            vec![version(
                VERSION_A,
                3,
                None,
                (0, 1),
                &["Throughput"],
                vec![change("md5", "operations (ops)", 200.0, 150.0)],
                None,
            )],
            1,
            2,
        )]);

        let text = body.text();
        assert!(
            text.contains(&format!(
                "\nand 1 more: {CONSOLE}/console/projects/tater-tot/alerts/changepoints\n"
            )),
            "{text}"
        );
        let template = body.template();
        assert!(
            template.contains(&format!(
                "<p><a href=\"{CONSOLE}/console/projects/tater-tot/alerts/changepoints\">and 1 more</a></p>"
            )),
            "{template}"
        );
    }

    // How a version reads its lines, sides, measures, and age.
    // Kills a count in the wrong number, a side or a measure dropped, and an age off by a day.
    #[test]
    fn a_version_reads_its_lines_sides_measures_and_age() {
        for (sides, measures, days, reads) in [
            ((1, 0), &["A"][..], None, "1 line stepped up in A"),
            (
                (0, 2),
                &["A", "B"][..],
                None,
                "2 lines stepped down in A and B",
            ),
            (
                (2, 1),
                &["A", "B", "C"][..],
                None,
                "3 lines stepped, 2 up and 1 down, in A, B, and C",
            ),
            (
                (1, 0),
                &["A"][..],
                Some(0),
                "1 line stepped up in A, first measured in the last day",
            ),
            (
                (1, 0),
                &["A"][..],
                Some(1),
                "1 line stepped up in A, first measured 1 day ago",
            ),
            (
                (1, 0),
                &["A"][..],
                Some(2),
                "1 line stepped up in A, first measured 2 days ago",
            ),
        ] {
            let text = body(vec![stepped(
                project("Hashbrown", "hashbrown", Vec::new(), 0, 0),
                vec![version(
                    VERSION_A,
                    1,
                    None,
                    sides,
                    measures,
                    Vec::new(),
                    days,
                )],
                0,
                1,
            )])
            .text();
            assert!(
                text.contains(&format!("\n- Version 1: {reads}\n")),
                "{reads}\n{text}"
            );
        }
    }

    // A change names its line in full, as a pull request's comment does: the benchmark with its
    // variant's parameters, and the measure with a colon and its metric unless that is `value`.
    #[test]
    fn a_change_names_its_line_in_full() {
        for (parameters, metric, line) in [
            ("{}", "value", "blake3, Latency, main, ubuntu-latest"),
            (
                r#"{"size": 64, "warm": true}"#,
                "median",
                "blake3 size=64 warm=true, Latency: median, main, ubuntu-latest",
            ),
        ] {
            let change = DigestChange {
                parameters: parameters.parse().unwrap(),
                metric: metric.parse().unwrap(),
                ..change("blake3", "nanoseconds (ns)", 100.0, 110.0)
            };
            let text = body(vec![stepped(
                project("Hashbrown", "hashbrown", Vec::new(), 0, 0),
                vec![version(
                    VERSION_A,
                    1,
                    None,
                    (1, 0),
                    &["Latency"],
                    vec![change],
                    None,
                )],
                0,
                1,
            )])
            .text();
            assert!(
                text.contains(&format!("\n  - {line}: 100.00 ns to 110.00 ns, +10.0%\n")),
                "{line}\n{text}"
            );
        }
    }

    // A moved step's change ends with the version it moved from, labeled as the digest labels a
    // version, a step confirmed again at its own version ends with that, in both parts, and a
    // step that supersedes none has no mark.
    // Kills a mark dropped from either part, a mark on a step that supersedes none, a version
    // labeled in another form, and a step confirmed again marked as moved or not at all.
    #[test]
    fn a_step_that_supersedes_another_is_marked() {
        let moved = |benchmark: &str, number: u32, hash: Option<&str>| DigestChange {
            supersedes: Some(Supersedes::Moved {
                number: VersionNumber(number),
                hash: hash.map(|hash| hash.parse().unwrap()),
            }),
            ..change(benchmark, "nanoseconds (ns)", 100.0, 110.0)
        };
        let again = DigestChange {
            supersedes: Some(Supersedes::ConfirmedAgain),
            ..change("siphash", "nanoseconds (ns)", 100.0, 110.0)
        };
        let body = body(vec![stepped(
            project("Hashbrown", "hashbrown", Vec::new(), 0, 0),
            vec![version(
                VERSION_A,
                42,
                None,
                (4, 0),
                &["Latency"],
                vec![
                    moved("blake3", 12, Some(HASH)),
                    moved("sha256", 5, None),
                    again,
                    change("xxh3", "nanoseconds (ns)", 100.0, 110.0),
                ],
                None,
            )],
            0,
            4,
        )]);

        let lines = [
            "blake3, Latency, main, ubuntu-latest: 100.00 ns to 110.00 ns, +10.0%, moved from Version 12 (1234567)",
            "sha256, Latency, main, ubuntu-latest: 100.00 ns to 110.00 ns, +10.0%, moved from Version 5",
            "siphash, Latency, main, ubuntu-latest: 100.00 ns to 110.00 ns, +10.0%, confirmed again",
            "xxh3, Latency, main, ubuntu-latest: 100.00 ns to 110.00 ns, +10.0%",
        ];
        let text = body.text();
        let template = body.template();
        for line in lines {
            assert!(text.contains(&format!("\n  - {line}\n")), "{line}\n{text}");
            assert!(
                template.contains(&format!("<li>{line}</li>")),
                "{line}\n{template}"
            );
        }
    }

    // A name a person chooses in a changepoint reaches the HTML part as text, and the text part
    // as it is.
    #[test]
    fn html_escapes_every_changepoint_name() {
        const CHOSEN: &str = "<b>&\"x";
        const ESCAPED: &str = "&lt;b&gt;&amp;&quot;x";
        let mut change = change(CHOSEN, CHOSEN, 1.0, 2.0);
        change.measure = CHOSEN.parse().unwrap();
        change.branch = CHOSEN.parse().unwrap();
        change.testbed = CHOSEN.parse().unwrap();
        let body = body(vec![stepped(
            project("Hashbrown", "hashbrown", Vec::new(), 0, 0),
            vec![version(
                VERSION_A,
                1,
                None,
                (1, 0),
                &[CHOSEN],
                vec![change],
                None,
            )],
            0,
            1,
        )]);

        let template = body.template();
        assert!(!template.contains(CHOSEN), "{template}");
        // The measure of the version, then the benchmark, the measure, the branch, the testbed,
        // and the units of the means before and after.
        assert_eq!(template.matches(ESCAPED).count(), 7, "{template}");
        let text = body.text();
        assert_eq!(text.matches(CHOSEN).count(), 7, "{text}");
    }

    // A mail client's own button posts to the API through the console's relay, the token in the
    // query, since the API knows the console's origin and not its own.
    #[test]
    fn list_unsubscribe_posts_through_the_relay() {
        assert_eq!(
            list_unsubscribe_url(&CONSOLE.parse().unwrap(), &TOKEN.parse().unwrap()).as_str(),
            format!("{CONSOLE}/api/v0/auth/unsubscribe?token={TOKEN}")
        );
    }

    fn body(projects: Vec<DigestProject>) -> AlertDigestBody {
        AlertDigestBody::new(
            &CONSOLE.parse().unwrap(),
            &"ada-lovelace".parse().unwrap(),
            projects,
            &TOKEN.parse().unwrap(),
            DateTime::TEST,
        )
    }

    /// What a digest says of an alert in `units` on a value with these limits, then of a step
    /// from the value to its furthest limit.
    fn digest_in(units: &str, value: f64, lower: Option<f64>, upper: Option<f64>) -> String {
        let alert = DigestAlert {
            units: units.parse().unwrap(),
            scale: Scale::for_units(&units.parse().unwrap()),
            lower_limit: lower,
            upper_limit: upper,
            ..alert(ALERT_A, "blake3", value, None, BoundaryLimit::Upper)
        };
        let change = change("blake3", units, value, upper.or(lower).unwrap_or(value));
        format!("{} | {}", crossed(&alert), super::stepped(&change))
    }

    /// What an alert over an upper limit says of its value and limit in `units`.
    fn crossed_in(units: &str, value: f64, limit: f64) -> String {
        crossed(&DigestAlert {
            units: units.parse().unwrap(),
            scale: Scale::for_units(&units.parse().unwrap()),
            ..alert(ALERT_A, "blake3", value, Some(limit), BoundaryLimit::Upper)
        })
    }

    fn project(
        name: &str,
        slug: &str,
        alerts: Vec<DigestAlert>,
        more: u32,
        outstanding: u32,
    ) -> DigestProject {
        DigestProject {
            uuid: ProjectUuid::new(),
            slug: slug.parse().unwrap(),
            name: name.parse().unwrap(),
            alerts,
            more,
            outstanding,
            versions: Vec::new(),
            more_versions: 0,
            changepoints: 0,
        }
    }

    /// The project with these versions listed, `more` past them, and `changepoints` in all.
    fn stepped(
        project: DigestProject,
        versions: Vec<DigestVersion>,
        more: u32,
        changepoints: u32,
    ) -> DigestProject {
        DigestProject {
            versions,
            more_versions: more,
            changepoints,
            ..project
        }
    }

    /// A version that `up` lines stepped up at and `down` down, in `measures`, first measured
    /// `days` before the send.
    fn version(
        uuid: &str,
        number: u32,
        hash: Option<&str>,
        (up, down): (u32, u32),
        measures: &[&str],
        changes: Vec<DigestChange>,
        days: Option<i64>,
    ) -> DigestVersion {
        DigestVersion {
            uuid: uuid.parse::<VersionUuid>().unwrap(),
            number: VersionNumber(number),
            hash: hash.map(|hash| hash.parse().unwrap()),
            up,
            down,
            measures: measures
                .iter()
                .map(|measure| measure.parse().unwrap())
                .collect(),
            changes,
            first_measured: days.map(ago),
        }
    }

    fn change(benchmark: &str, units: &str, mean_before: f64, mean_after: f64) -> DigestChange {
        DigestChange {
            benchmark: benchmark.parse().unwrap(),
            parameters: ParameterSet::default(),
            measure: "Latency".parse().unwrap(),
            metric: MetricName::value(),
            units: units.parse().unwrap(),
            scale: Scale::for_units(&units.parse().unwrap()),
            branch: "main".parse().unwrap(),
            testbed: "ubuntu-latest".parse().unwrap(),
            mean_before,
            mean_after,
            supersedes: None,
        }
    }

    /// The time `days` before the send, less a second so it is never a whole day short.
    fn ago(days: i64) -> DateTime {
        DateTime::try_from(DateTime::TEST.timestamp() - days * DAY - 1).unwrap()
    }

    fn alert(
        uuid: &str,
        benchmark: &str,
        value: f64,
        limit: Option<f64>,
        side: BoundaryLimit,
    ) -> DigestAlert {
        DigestAlert {
            uuid: uuid.parse::<AlertUuid>().unwrap(),
            benchmark: benchmark.parse().unwrap(),
            parameters: ParameterSet::default(),
            measure: "Latency".parse().unwrap(),
            metric: MetricName::value(),
            units: "nanoseconds (ns)".parse().unwrap(),
            scale: Scale::for_units(&"nanoseconds (ns)".parse().unwrap()),
            branch: "main".parse().unwrap(),
            testbed: "ubuntu-latest".parse().unwrap(),
            value,
            lower_limit: limit.filter(|_| side == BoundaryLimit::Lower),
            upper_limit: limit.filter(|_| side == BoundaryLimit::Upper),
            side,
            created: DateTime::TEST,
        }
    }
}
