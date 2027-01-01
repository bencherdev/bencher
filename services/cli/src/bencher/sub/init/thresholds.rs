//! The threshold flags that `bencher init` prints. They are the ones of the Bencher skill.

use bencher_json::BranchName;
use serde::Serialize;

/// The name in place of a base branch that nobody knows.
const BASE_BRANCH: &str = "<base branch>";
/// The model of the base branch, which finds a step after the fact.
const CHANGEPOINT: [&str; 8] = [
    "--threshold-test",
    "changepoint",
    "--threshold-max-sample-size",
    "64",
    "--threshold-upper-boundary",
    "0.05",
    "--threshold-significance",
    "0.001",
];
/// The models of a pull request, which compare it with the newest result of the base branch.
const PERCENTAGE_5: [&str; 6] = percentage("0.05");
const PERCENTAGE_20: [&str; 6] = percentage("0.20");

/// The flags for the thresholds of `bencher run`, by the run that has them.
#[derive(Debug, Clone, Serialize)]
pub struct Thresholds {
    /// The flags of every threshold, whose values depend on the benchmark harness.
    pub required: &'static [&'static str],
    pub base: &'static [&'static str],
    pub pull_request: PullRequestThresholds,
    pub higher_is_better: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct PullRequestThresholds {
    /// The base branch and the reset are 1 rule: a reset alone makes a branch with no history, and
    /// without it, a second push is compared with the first one.
    pub always: [String; 3],
    /// The flags whose values only the job knows.
    pub required: &'static [&'static str],
    /// Each later iteration would be compared with the one before it.
    pub never: &'static [&'static str],
    pub bare_metal: &'static [&'static str],
    pub shared_runner: &'static [&'static str],
    pub exact: &'static [&'static str],
}

impl Thresholds {
    pub fn new(default_branch: Option<&BranchName>) -> Self {
        let base_branch = default_branch.map_or(BASE_BRANCH, AsRef::as_ref);
        Self {
            required: &["--threshold-measure", "--threshold-metric"],
            base: &CHANGEPOINT,
            pull_request: PullRequestThresholds {
                always: ["--start-point", base_branch, "--start-point-reset"]
                    .map(ToOwned::to_owned),
                required: &["--start-point-hash"],
                never: &["--iter"],
                bare_metal: &PERCENTAGE_5,
                shared_runner: &PERCENTAGE_20,
                exact: &PERCENTAGE_5,
            },
            higher_is_better: "Use --threshold-lower-boundary in place of --threshold-upper-boundary",
        }
    }
}

const fn percentage(boundary: &str) -> [&str; 6] {
    [
        "--threshold-test",
        "percentage",
        "--threshold-max-sample-size",
        "1",
        "--threshold-upper-boundary",
        boundary,
    ]
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use serde_json::json;

    use super::{PullRequestThresholds, Thresholds};
    use crate::parser::{CliBencher, CliSub};

    const CI: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/bencher/skills/bencher/ci.md"
    ));
    const SETUP: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/bencher/skills/bencher/setup.md"
    ));
    const THRESHOLDS: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/bencher/skills/bencher/thresholds.md"
    ));
    const BARE_METAL: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/bencher/skills/bencher/bare-metal.md"
    ));

    fn thresholds(default_branch: Option<&str>) -> Thresholds {
        let branch = default_branch.map(|branch| branch.parse().unwrap());
        Thresholds::new(branch.as_ref())
    }

    /// The text of a file of the skill, with each command on one line.
    fn one_line(text: &str) -> String {
        text.split_whitespace()
            .filter(|word| *word != "\\")
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The text below the heading, up to the next one of the same level.
    fn section<'text>(text: &'text str, heading: &str) -> &'text str {
        let level = heading.split_once(' ').unwrap().0;
        let (_, section) = text.split_once(&format!("\n{heading}\n")).unwrap();
        section
            .split_once(&format!("\n{level} "))
            .map_or(section, |(section, _)| section)
    }

    // Kills a pull request that is compared with more than the newest base run, or with its own
    // earlier push, and a reset that makes a branch with no history.
    #[test]
    fn a_pull_request_is_compared_with_the_newest_base_run_alone() {
        let Thresholds {
            base, pull_request, ..
        } = thresholds(Some("trunk"));
        assert!(base.join(" ").contains("--threshold-max-sample-size 64"));
        let PullRequestThresholds {
            always,
            required,
            never,
            bare_metal,
            shared_runner,
            exact,
        } = pull_request;
        for group in [bare_metal, shared_runner, exact] {
            assert!(group.join(" ").contains("--threshold-max-sample-size 1 "));
        }
        assert_eq!(always, ["--start-point", "trunk", "--start-point-reset"]);
        assert_eq!(required, ["--start-point-hash"]);
        assert_eq!(never, ["--iter"]);
        assert_eq!(
            thresholds(None).pull_request.always,
            ["--start-point", "<base branch>", "--start-point-reset"]
        );
    }

    #[test]
    fn the_flags_are_the_ones_of_the_skill() {
        let Thresholds {
            required,
            base,
            pull_request,
            higher_is_better,
        } = thresholds(Some("main"));
        let base = base.join(" ");
        let bare_metal = pull_request.bare_metal.join(" ");
        let shared_runner = pull_request.shared_runner.join(" ");

        let native = section(CI, "## GitHub Actions (Native)");
        let native_base = one_line(section(native, "### Target Branch (runs on push to main)"));
        let native_pull_request = one_line(section(native, "### Pull Request (runs on PR)"));
        let [measure, metric] = required else {
            panic!("a threshold names its measure and its metric");
        };
        let named = format!("{measure} latency {metric} typical");
        for (text, flags) in [
            (&native_base, &base),
            (&native_pull_request, &shared_runner),
        ] {
            assert!(text.contains(&format!("{named} {flags} ")), "{flags}");
        }

        let [start_point, _, reset] = &pull_request.always;
        let [hash] = pull_request.required else {
            panic!("a pull request names the commit of its base");
        };
        let workflows = one_line(section(SETUP, "## 7. Write the Workflows"));
        for (text, commit) in [
            (&native_pull_request, "\"$BASE_SHA\""),
            (&workflows, "'${{ github.event.pull_request.base.sha }}'"),
        ] {
            assert!(text.contains(&format!(
                "{start_point} \"$GITHUB_BASE_REF\" {hash} {commit} {reset} "
            )));
        }
        let [never] = pull_request.never else {
            panic!("a pull request has one flag that it never has");
        };
        assert!(one_line(CI).contains(&format!("Do not add `{never}` to it")));

        let baseline = one_line(section(SETUP, "## 6. Make the Baseline"));
        for (text, flags) in [
            (&baseline, &base),
            (&workflows, &base),
            (&workflows, &bare_metal),
        ] {
            assert!(text.contains(&format!("{named} {flags} ")), "{flags}");
        }
        let docker = one_line(BARE_METAL);
        assert!(docker.contains(&format!("`{base}`")));
        assert!(docker.contains(&format!("`{measure}` and `{metric}`")));

        // The boundary of each machine
        let machines = section(THRESHOLDS, "## Choosing the Boundary");
        for (machine, flags) in [
            ("| Bare Metal |", &bare_metal),
            ("| Shared CI runner ", &shared_runner),
            (
                "| Any machine, for an exact metric",
                &pull_request.exact.join(" "),
            ),
        ] {
            let row = machines
                .lines()
                .find(|line| line.starts_with(machine))
                .unwrap();
            let boundary = row.rsplit('`').nth(1).unwrap();
            assert_eq!(
                *flags,
                format!(
                    "--threshold-test percentage --threshold-max-sample-size 1 --threshold-upper-boundary {boundary}"
                ),
                "{machine}"
            );
        }
        for flag in ["--threshold-lower-boundary", "--threshold-upper-boundary"] {
            assert!(higher_is_better.contains(flag) && machines.contains(flag));
        }
    }

    // Kills a flag that `bencher run` does not have, or that it refuses beside the others.
    #[test]
    fn bencher_run_takes_the_flags() {
        let Thresholds {
            required,
            base,
            pull_request,
            ..
        } = thresholds(Some("main"));
        let named = required.iter().flat_map(|flag| [*flag, "name"]);
        let of_base = named.clone().chain(base.iter().copied()).collect();
        let of_pull_request = pull_request
            .always
            .iter()
            .map(String::as_str)
            .chain(
                pull_request
                    .required
                    .iter()
                    .flat_map(|flag| [*flag, "0123456789012345678901234567890123456789"]),
            )
            .chain(named)
            .chain(pull_request.bare_metal.iter().copied())
            .collect();
        for flags in [of_base, of_pull_request] {
            let flags: Vec<&str> = flags;
            let command = ["bencher", "run", "--project", "widgets"]
                .into_iter()
                .chain(flags)
                .chain(["cargo bench"]);
            let CliBencher { sub } = CliBencher::try_parse_from(command).unwrap();
            assert!(matches!(sub, CliSub::Run(_)));
        }
    }

    #[test]
    fn the_output_has_the_flags_by_their_run() {
        let output = serde_json::to_value(thresholds(Some("main"))).unwrap();
        assert_eq!(
            output,
            json!({
                "required": ["--threshold-measure", "--threshold-metric"],
                "base": [
                    "--threshold-test", "changepoint",
                    "--threshold-max-sample-size", "64",
                    "--threshold-upper-boundary", "0.05",
                    "--threshold-significance", "0.001",
                ],
                "pull_request": {
                    "always": ["--start-point", "main", "--start-point-reset"],
                    "required": ["--start-point-hash"],
                    "never": ["--iter"],
                    "bare_metal": [
                        "--threshold-test", "percentage",
                        "--threshold-max-sample-size", "1",
                        "--threshold-upper-boundary", "0.05",
                    ],
                    "shared_runner": [
                        "--threshold-test", "percentage",
                        "--threshold-max-sample-size", "1",
                        "--threshold-upper-boundary", "0.20",
                    ],
                    "exact": [
                        "--threshold-test", "percentage",
                        "--threshold-max-sample-size", "1",
                        "--threshold-upper-boundary", "0.05",
                    ],
                },
                "higher_is_better":
                    "Use --threshold-lower-boundary in place of --threshold-upper-boundary",
            })
        );
    }
}
