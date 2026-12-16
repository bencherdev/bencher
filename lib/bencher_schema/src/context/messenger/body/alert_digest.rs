#![cfg(feature = "plus")]

use std::fmt::{self, Write as _};

use bencher_json::{
    BenchmarkName, BranchName, Jwt, MetricName, ParameterSet, ResourceName, Units, UserSlug,
    project::boundary::BoundaryLimit,
};
use slog::Logger;
use url::Url;

use super::{FmtBody, escape, inline_css};
use crate::model::user::digest::{DigestAlert, DigestProject};

const UNSUBSCRIBE: &str = "Unsubscribe";
const SETTINGS: &str = "Digest settings";
/// The fewest decimals a number prints in full with, as a pull request's comment prints them.
const MIN_DECIMALS: usize = 2;
const MIN_SIGNIFICANT: usize = 3;
/// Two different `f64` values print apart at this many significant digits.
const MAX_SIGNIFICANT: usize = 17;
/// A nonzero number this size or more and under the max prints in full, else as a power of ten.
const FULL_MIN: f64 = 1e-3;
const FULL_MAX: f64 = 1e6;

/// The daily alert digest: each project's new alerts, then the way out.
pub struct AlertDigestBody {
    projects: Vec<DigestProject>,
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
    ) -> Self {
        let mut unsubscribe_url = console_link(console_url, "/auth/unsubscribe");
        unsubscribe_url.set_fragment(Some(&format!("token={}", token.as_ref())));
        Self {
            projects,
            console_url: console_url.clone(),
            settings_url: console_link(console_url, &format!("/console/users/{user}/settings")),
            unsubscribe_url,
        }
    }

    /// The count of the new alerts, the listed ones and the more alike.
    pub fn subject(&self) -> String {
        let count = self
            .projects
            .iter()
            .map(|project| {
                u64::try_from(project.alerts.len())
                    .unwrap_or(u64::MAX)
                    .saturating_add(u64::from(project.more))
            })
            .fold(0, u64::saturating_add);
        format!("{count} new {} in Bencher", alerts(count))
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
        format!(
            "
          <h2 class=\"subtitle\"><a href=\"{alerts_url}\">{name}</a></h2>
          <div class=\"content\">
            <ul>{alerts}
            </ul>
          </div>{more}{outstanding}",
            name = escape(project.name.as_ref()),
        )
    }

    /// The project's alerts page in the console.
    fn alerts_url(&self, project: &DigestProject) -> Url {
        console_link(
            &self.console_url,
            &format!("/console/projects/{slug}/alerts", slug = project.slug),
        )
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
            lines.push(format!("{name}: {alerts_url}", name = project.name));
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

/// Where a mail client's own unsubscribe button posts: the API's endpoint, through the console's
/// relay, with the token in its query.
pub fn list_unsubscribe_url(console_url: &Url, token: &Jwt) -> Url {
    let mut url = console_link(console_url, "/api/v0/auth/unsubscribe");
    url.set_query(Some(&format!("token={}", token.as_ref())));
    url
}

/// The console's page at `path`.
fn console_link(console_url: &Url, path: &str) -> Url {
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
        let benchmark = parameters
            .tags()
            .fold(benchmark.to_string(), |mut benchmark, tag| {
                benchmark.push(' ');
                benchmark.push_str(&tag);
                benchmark
            });
        let measure = if *metric == MetricName::value() {
            measure.to_string()
        } else {
            format!("{measure}: {metric}")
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
    let min = [alert.lower_limit, alert.upper_limit]
        .into_iter()
        .flatten()
        .fold(alert.value, f64::min);
    let units = Units::new(min, alert.units.clone());
    let factor = units.scale_factor().into_inner();
    // Units with no symbol in parentheses print whole, as the console prints them.
    let symbol = if has_symbol(alert.units.as_ref()) {
        units.scale_units_symbol()
    } else {
        units.scale_units()
    };
    // An empty symbol takes no space, as a pull request's comment prints it.
    let symbol = match symbol.trim() {
        "" => String::new(),
        symbol => format!(" {symbol}"),
    };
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

/// Whether the units name a symbol in parentheses, as "nanoseconds (ns)" does.
fn has_symbol(units: &str) -> bool {
    units
        .split_once('(')
        .is_some_and(|(_, delimited)| delimited.contains(')'))
}

/// `value` and `limit` with the fewest extra digits at which they print as different numbers.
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

fn alerts(count: u64) -> &'static str {
    if count == 1 { "alert" } else { "alerts" }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        AlertUuid, DateTime, MetricName, ParameterSet, ProjectUuid,
        project::boundary::BoundaryLimit,
    };
    use pretty_assertions::assert_eq;

    use super::{AlertDigestBody, FmtBody as _, crossed, list_unsubscribe_url};
    use crate::model::user::digest::{DigestAlert, DigestProject};

    const CONSOLE: &str = "https://bencher.example";
    const TOKEN: &str = "aaaa.bbbb.cccc";
    const ALERT_A: &str = "00000000-0000-0000-0000-00000000000a";
    const ALERT_B1: &str = "00000000-0000-0000-0000-0000000000b1";
    const ALERT_B2: &str = "00000000-0000-0000-0000-0000000000b2";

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
        )
    }

    /// What an alert over an upper limit says of its value and limit in `units`.
    fn crossed_in(units: &str, value: f64, limit: f64) -> String {
        crossed(&DigestAlert {
            units: units.parse().unwrap(),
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
        }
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
