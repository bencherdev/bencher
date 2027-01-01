//! Which file of the Bencher skill says how a setup goes on, and what its steps have the agent do.
//! `bencher init` knows the CI, the push right, the runner, and Docker, so no agent has to choose.

use std::path::Path;

use bencher_json::{
    RepositoryUrl,
    project::{
        ci::SetupCiAccess,
        setup::{
            JsonProjectSetup, JsonSetupStep, SetupProvider, SetupStepName, SetupStepReason,
            SetupStepState,
        },
    },
};
use tokio::time::Instant;
use url::Url;

use super::{
    output::Progress,
    programs::{Programs, succeeds},
    workflows::{BUILDKITE, CIRCLECI, GITHUB_WORKFLOWS, GITLAB_CI, yaml_files},
};

/// The configuration files of other CIs, which are only looked for.
const OTHER_CIS: [&str; 5] = [
    CIRCLECI,
    "Jenkinsfile",
    "azure-pipelines.yml",
    ".travis.yml",
    ".drone.yml",
];
/// The host whose repositories a server can link that says nothing else.
pub const GITHUB_COM: &str = "https://github.com/";
const GITLAB_COM: &str = "https://gitlab.com/";
/// Where the console serves the skill's files.
const SKILL: &str = "/.well-known/agent-skills/bencher/";
/// The end of each action that CI waits for, so that no agent pushes a job that cannot sign in.
pub const THEN_TELL: &str = "Then tell your agent, which pushes no workflow before.";
const AFTER_MERGE: &str =
    "Bencher checks the next pull request after the merge. Tell the person, and stop.";

/// The host of the repository, as far as a setup says that has no steps of the server. Only a
/// repository on the server's GitHub has CI access, or had it.
pub fn provider(repository: Option<&RepositoryUrl>, setup: &JsonProjectSetup) -> SetupProvider {
    let url = repository.or(setup.repository.as_ref());
    let is_on = |host: &str| url.is_some_and(|url| url.as_ref().starts_with(host));
    if is_on(GITLAB_COM) {
        SetupProvider::GitLab
    } else if is_on(GITHUB_COM) || setup.ci.access != SetupCiAccess::Key {
        SetupProvider::GitHub
    } else {
        SetupProvider::Other
    }
}

/// The CI that sends the runs of a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ci {
    GitHubActions,
    GitLab,
    Other,
}

impl Ci {
    /// The CI of the checkout at `root`, whose repository is on this host. On GitHub it is GitHub
    /// Actions, unless the checkout is only set up for another one.
    pub fn new(root: &Path, provider: SetupProvider) -> Self {
        match provider {
            SetupProvider::GitHub if !has_workflow(root) && has_other_ci(root) => Self::Other,
            SetupProvider::GitHub => Self::GitHubActions,
            SetupProvider::GitLab => Self::GitLab,
            // The name of a GitLab server can say nothing of GitLab
            SetupProvider::Other if root.join(GITLAB_CI).is_file() => Self::GitLab,
            SetupProvider::Other => Self::Other,
        }
    }
}

fn has_workflow(root: &Path) -> bool {
    !yaml_files(&root.join(GITHUB_WORKFLOWS)).is_empty()
}

fn has_other_ci(root: &Path) -> bool {
    OTHER_CIS.iter().any(|file| root.join(file).is_file())
        || !yaml_files(&root.join(BUILDKITE)).is_empty()
}

/// How the baseline of a setup is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Baseline {
    /// By the run of a pull request, whether or not that has ended.
    InCi,
    /// It is done, in any other way.
    Made,
    Open,
}

impl Baseline {
    pub fn new(step: Option<&JsonSetupStep>) -> Self {
        let Some(JsonSetupStep { state, run, .. }) = step else {
            return Self::Open;
        };
        if run.as_ref().is_some_and(|run| run.pull_request.is_some()) {
            Self::InCi
        } else if *state == SetupStepState::Done {
            Self::Made
        } else {
            Self::Open
        }
    }
}

/// What decides how a setup goes on.
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    pub provider: SetupProvider,
    /// None if no git remote leads to a repository.
    pub ci: Option<Ci>,
    /// Whether the person can push to the repository. None when nobody knows.
    pub push: Option<bool>,
    pub has_bare_metal: bool,
    pub baseline: Baseline,
}

impl Facts {
    /// Whether it matters that Docker works on this machine.
    pub fn needs_docker(self) -> bool {
        self.ci.is_some() && self.has_bare_metal && self.baseline == Baseline::Open
    }

    fn file(self, has_docker: bool) -> File {
        match self.ci {
            None => File::Setup,
            Some(Ci::Other) => File::OtherCi,
            Some(Ci::GitLab) => File::GitLab,
            Some(Ci::GitHubActions) if self.push == Some(false) => File::Fork,
            Some(Ci::GitHubActions) if !self.has_bare_metal => File::CiRunner,
            Some(Ci::GitHubActions) => match self.baseline {
                Baseline::Made => File::Setup,
                Baseline::Open if has_docker => File::Setup,
                Baseline::InCi | Baseline::Open => File::CiRunner,
            },
        }
    }
}

/// Whether a Docker daemon answers on this machine before `until`.
pub async fn has_docker(programs: &Programs, until: Instant) -> bool {
    let mut docker = programs.command("docker");
    docker.arg("info");
    succeeds(docker, until).await
}

/// A file of the skill that takes a setup to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum File {
    Setup,
    CiRunner,
    Fork,
    GitLab,
    OtherCi,
}

impl File {
    fn name(self) -> &'static str {
        match self {
            Self::Setup => "setup.md",
            Self::CiRunner => "setup-ci-runner.md",
            Self::Fork => "setup-fork.md",
            Self::GitLab => "setup-gitlab.md",
            Self::OtherCi => "setup-other-ci.md",
        }
    }

    /// Whether the setup of this file can go on with no baseline, which the merge then makes.
    fn can_merge_first(self) -> bool {
        match self {
            Self::Setup | Self::CiRunner => false,
            Self::Fork | Self::GitLab | Self::OtherCi => true,
        }
    }
}

/// How the setup goes on, by the file that says it.
pub struct Workflow<'steps> {
    facts: Facts,
    file: File,
    /// Whether the merge of the pull request makes the baseline.
    is_merged_first: bool,
    /// A page of the console, which has the skill and the docs too.
    console: Url,
    /// How far the setup has come, if the server says it.
    progress: Option<&'steps Progress>,
}

impl<'steps> Workflow<'steps> {
    pub fn new(
        facts: Facts,
        has_docker: bool,
        console: Url,
        progress: Option<&'steps Progress>,
    ) -> Self {
        let file = facts.file(has_docker);
        // An agent whose pull request has run has left the baseline out
        let has_run = has_run(progress);
        Self {
            is_merged_first: file.can_merge_first()
                && facts.baseline == Baseline::Open
                && (!facts.has_bare_metal || !has_docker || has_run),
            facts,
            file,
            console,
            progress,
        }
    }

    pub fn progress(&self) -> Option<&'steps Progress> {
        self.progress
    }

    fn step(&self, name: SetupStepName) -> Option<&JsonSetupStep> {
        self.progress?.step(name)
    }

    /// The address of the file that the agent follows.
    pub fn docs(&self) -> Url {
        self.address(self.file)
    }

    /// Whether a job of the CI can have CI access. Without it nobody gives any, and links nothing.
    pub fn has_ci_access(&self) -> bool {
        self.file != File::OtherCi
    }

    /// Whether the person cannot store a key on GitHub, so that the setup is somebody else's.
    pub fn needs_push(&self) -> bool {
        self.facts.provider == SetupProvider::GitHub && self.facts.push == Some(false)
    }

    /// What the person does for a key that is not there, or the agent if the person cannot.
    pub fn key(&self) -> String {
        if self.needs_push() {
            return "Somebody who can push to the repository has to store the key, so they have to do the setup. Tell the person, and stop.".to_owned();
        }
        let command = "Press Create key at setup_url, and run the command that the page shows in your own terminal.";
        match self.facts.provider {
            // The command stores the key where only GitHub Actions finds it
            SetupProvider::GitHub if self.has_ci_access() => format!(
                "{command} {THEN_TELL} Without `gh`, store the key on GitHub, in the repository's Settings, under Secrets and variables, Actions, as BENCHER_API_KEY."
            ),
            SetupProvider::GitLab => format!("{command} {THEN_TELL}"),
            SetupProvider::GitHub | SetupProvider::Other => format!(
                "Press Create key at setup_url, and store the key as BENCHER_API_KEY in the secrets of your CI. {THEN_TELL}"
            ),
        }
    }

    /// What the agent does for a baseline that is not done.
    pub fn baseline(&self) -> String {
        let docs = self.docs();
        let again = if self.is_merged_first {
            "push the fix in a pull request".to_owned()
        } else {
            format!("do step 6 of {docs} again")
        };
        if let Some(fix) = self.fix(SetupStepName::Baseline, &again) {
            return fix;
        }
        if self.is_merged_first {
            return if has_run(self.progress) {
                "The merge makes the baseline. Once the job of the pull request has passed, ask the person to merge it, and stop.".to_owned()
            } else {
                format!("The merge makes the baseline. Read {docs} and follow it.")
            };
        }
        match self.file {
            File::CiRunner if !self.facts.has_bare_metal => format!(
                "This server has no Bare Metal, so your CI's own runner makes the baseline. Read {docs} and follow its way for a CI runner, up to the end of its step 6."
            ),
            File::CiRunner if self.facts.baseline == Baseline::Open => format!(
                "Docker does not answer on this machine, so CI makes the baseline. If the person can start Docker, ask them, and run this command again. If not, read {docs} and follow its way for Bare Metal, up to the end of its step 6."
            ),
            File::Setup | File::CiRunner | File::Fork | File::GitLab | File::OtherCi => {
                format!("Read {docs} and follow it, up to the end of its step 6.")
            },
        }
    }

    /// What the agent does for a pull request that has no result.
    pub fn pull_request(&self) -> String {
        if let Some(fix) = self.fix(SetupStepName::PullRequest, "push again") {
            return fix;
        }
        let docs = self.docs();
        let steps = format!(
            "Do step 3 of {docs}, which goes on with the branch. Take the options of the harness, as its step 4 says. Then do its steps 7 and 8."
        );
        let refused = match (self.facts.provider, self.facts.push) {
            (SetupProvider::GitHub, Some(_)) => None,
            // A fork's pull request needs GitHub Actions
            (SetupProvider::GitHub, None) if self.has_ci_access() => Some(format!(
                "If GitHub refuses the push, read {}, and go on with its step 7.",
                self.address(File::Fork)
            )),
            (SetupProvider::GitHub | SetupProvider::GitLab | SetupProvider::Other, _) => Some(
                "If the push is refused, somebody who can push has to do the setup.".to_owned(),
            ),
        };
        let merged = self.file.can_merge_first().then(|| {
            "If its jobs are on the default branch already, open another pull request from a new branch, with an empty commit, and Bencher checks that one.".to_owned()
        });
        [Some(steps), refused, merged]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What the agent does for a pull request that has no check.
    pub fn checked(&self) -> String {
        if self.is_merged_first {
            return AFTER_MERGE.to_owned();
        }
        let checked = self.step(SetupStepName::Checked);
        if has_reason(checked, SetupStepReason::NotCompared) {
            return if self.is_baseline_first() {
                "The pull request ran, and nothing was compared. Give its run the testbed, the measure, and the metric of the baseline, and `--start-point` with the base branch. Then push again."
            } else {
                "The pull request ran before the baseline was there. If it is merged, open another one from a new branch, with an empty commit. If not, push an empty commit to it. Bencher checks that run."
            }
            .to_owned();
        }
        if self.facts.push == Some(false) {
            return AFTER_MERGE.to_owned();
        }
        format!("Wait for the check, as step 8 of {} says.", self.docs())
    }

    /// The cause of a run that failed or measured nothing, and what comes after the fix.
    fn fix(&self, step: SetupStepName, then: &str) -> Option<String> {
        let step = self.step(step);
        if let Some(error) = step?.error.as_deref() {
            let page = self.page(&format!("/docs/reference/errors/{error}/"));
            return Some(format!(
                "The newest run failed with {error}. Read {page}, fix the cause, and {then}."
            ));
        }
        has_reason(step, SetupStepReason::NoResults).then(|| {
            format!(
                "The newest run has no results. Check the benchmark filter, the adapter, the measure, and what the image prints. Then {then}."
            )
        })
    }

    /// Whether the baseline was there when the pull request ended.
    fn is_baseline_first(&self) -> bool {
        let end = |name| self.step(name).and_then(|step| step.time);
        let baseline = self.step(SetupStepName::Baseline);
        baseline.is_some_and(|step| step.state == SetupStepState::Done)
            && end(SetupStepName::Baseline)
                .zip(end(SetupStepName::PullRequest))
                .is_none_or(|(baseline, pull_request)| {
                    baseline.timestamp() <= pull_request.timestamp()
                })
    }

    fn address(&self, file: File) -> Url {
        self.page(&format!("{SKILL}{}", file.name()))
    }

    fn page(&self, path: &str) -> Url {
        let mut page = self.console.clone();
        page.set_path(path);
        page.set_query(None);
        page.set_fragment(None);
        page
    }
}

/// Whether a pull request of the setup has run.
fn has_run(progress: Option<&Progress>) -> bool {
    progress
        .and_then(|progress| progress.step(SetupStepName::PullRequest))
        .is_some_and(|step| step.run.is_some())
}

fn has_reason(step: Option<&JsonSetupStep>, reason: SetupStepReason) -> bool {
    step.is_some_and(|step| step.reason == Some(reason))
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use bencher_json::project::setup::{JsonSetupStep, SetupProvider};
    use serde_json::{Value, json};
    #[cfg(unix)]
    use tokio::time::{Duration, Instant, pause};

    #[cfg(unix)]
    use super::has_docker;
    use super::{Baseline, Ci, Facts, Workflow, provider};
    use crate::bencher::sub::init::output::Progress;
    #[cfg(unix)]
    use crate::bencher::sub::init::test_checkout::{beside, stand_ins};

    macro_rules! skill_file {
        ($file:literal) => {
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../plugins/bencher/skills/bencher/",
                $file
            ))
        };
    }

    const SETUP_URL: &str = "https://bencher.dev/console/projects/widgets/setup?from=cli#key";
    const SKILL: &str = "https://bencher.dev/.well-known/agent-skills/bencher/";
    const RUN: &str = "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e01";
    const EACH_CI: [Option<Ci>; 4] = [
        None,
        Some(Ci::GitHubActions),
        Some(Ci::GitLab),
        Some(Ci::Other),
    ];
    const EACH_PUSH: [Option<bool>; 3] = [Some(true), Some(false), None];
    const EACH_BASELINE: [Baseline; 3] = [Baseline::InCi, Baseline::Made, Baseline::Open];

    /// A GitHub repository that the person can push to, on a server with bare metal.
    const MAIN: Facts = Facts {
        provider: SetupProvider::GitHub,
        ci: Some(Ci::GitHubActions),
        push: Some(true),
        has_bare_metal: true,
        baseline: Baseline::Open,
    };

    fn docs(facts: Facts, has_docker: bool) -> String {
        let setup_url = SETUP_URL.parse().unwrap();
        let workflow = Workflow::new(facts, has_docker, setup_url, None);
        workflow.docs().to_string()
    }

    /// What the server says of these steps.
    fn progress(steps: &[(&str, Value)]) -> Progress {
        let steps = steps.iter().map(|(name, said)| {
            let mut step = said.clone();
            step["step"] = json!(name);
            serde_json::from_value(step).unwrap()
        });
        Progress {
            provider: SetupProvider::GitHub,
            steps: steps.collect(),
            waits: Vec::new(),
        }
    }

    fn baseline_of(step: Value) -> Baseline {
        let step: JsonSetupStep = serde_json::from_value(step).unwrap();
        Baseline::new(Some(&step))
    }

    fn run(pull_request: Option<u32>) -> Value {
        let mut run = json!({ "report": RUN, "version": RUN, "branch": "main" });
        if let Some(number) = pull_request {
            run["pull_request"] = json!(number);
        }
        run
    }

    /// A row of the table: what each fact can be, and the file.
    type Row<'a> = (
        &'a [Option<Ci>],
        &'a [Option<bool>],
        &'a [bool],
        &'a [Baseline],
        &'a [bool],
        &'a str,
    );

    const ANY: &[bool] = &[true, false];
    const CAN_PUSH: &[Option<bool>] = &[Some(true), None];
    const GITHUB: &[Option<Ci>] = &[Some(Ci::GitHubActions)];

    #[rustfmt::skip]
    const TABLE: [Row<'_>; 9] = [
        (&[None], &EACH_PUSH, ANY, &EACH_BASELINE, ANY, "setup.md"),
        (&[Some(Ci::Other)], &EACH_PUSH, ANY, &EACH_BASELINE, ANY, "setup-other-ci.md"),
        (&[Some(Ci::GitLab)], &EACH_PUSH, ANY, &EACH_BASELINE, ANY, "setup-gitlab.md"),
        (GITHUB, &[Some(false)], ANY, &EACH_BASELINE, ANY, "setup-fork.md"),
        (GITHUB, CAN_PUSH, &[false], &EACH_BASELINE, ANY, "setup-ci-runner.md"),
        (GITHUB, CAN_PUSH, &[true], &[Baseline::InCi], ANY, "setup-ci-runner.md"),
        (GITHUB, CAN_PUSH, &[true], &[Baseline::Made], ANY, "setup.md"),
        (GITHUB, CAN_PUSH, &[true], &[Baseline::Open], &[false], "setup-ci-runner.md"),
        (GITHUB, CAN_PUSH, &[true], &[Baseline::Open], &[true], "setup.md"),
    ];

    /// The file of each row that these facts fit.
    fn files(facts: Facts, has_docker: bool) -> Vec<&'static str> {
        TABLE
            .iter()
            .filter(|(ci, push, bare_metal, baseline, docker, _)| {
                ci.contains(&facts.ci)
                    && push.contains(&facts.push)
                    && bare_metal.contains(&facts.has_bare_metal)
                    && baseline.contains(&facts.baseline)
                    && docker.contains(&has_docker)
            })
            .map(|(.., file)| *file)
            .collect()
    }

    fn each_setup() -> impl Iterator<Item = Facts> {
        EACH_CI.into_iter().flat_map(|ci| {
            EACH_PUSH.into_iter().flat_map(move |push| {
                [true, false].into_iter().flat_map(move |has_bare_metal| {
                    EACH_BASELINE.into_iter().map(move |baseline| Facts {
                        ci,
                        push,
                        has_bare_metal,
                        baseline,
                        ..MAIN
                    })
                })
            })
        })
    }

    // Kills a file that is not the one of the setup, a setup that has none or 2, and a wait for Docker
    // that changes nothing.
    #[test]
    fn each_setup_has_1_file() {
        assert_eq!(each_setup().count(), 72);
        for facts in each_setup() {
            for has_docker in [true, false] {
                let [file] = files(facts, has_docker)[..] else {
                    panic!("{facts:?} {has_docker}");
                };
                assert_eq!(
                    docs(facts, has_docker),
                    format!("{SKILL}{file}"),
                    "{facts:?} {has_docker}"
                );
            }
            let is_needed =
                facts.ci.is_some() && facts.has_bare_metal && facts.baseline == Baseline::Open;
            assert_eq!(facts.needs_docker(), is_needed, "{facts:?}");
            assert!(
                is_needed || docs(facts, true) == docs(facts, false),
                "{facts:?}"
            );
        }
    }

    /// The files of the skill that a setup follows.
    const FILES: [(&str, &str); 5] = [
        ("setup.md", skill_file!("setup.md")),
        ("setup-ci-runner.md", skill_file!("setup-ci-runner.md")),
        ("setup-fork.md", skill_file!("setup-fork.md")),
        ("setup-gitlab.md", skill_file!("setup-gitlab.md")),
        ("setup-other-ci.md", skill_file!("setup-other-ci.md")),
    ];

    /// The numbers behind each `step` or `steps` of a text, such as `steps 7 and 8` or `steps 1 to 6`,
    /// with the word before them, and the 2 words after them.
    fn numbers(text: &str) -> Vec<(&str, Vec<u32>, [&str; 2])> {
        let words = text.split_whitespace().collect::<Vec<_>>();
        let word = |at: usize| words.get(at).copied().unwrap_or_default();
        let number =
            |at: usize| -> Option<u32> { word(at).trim_end_matches(['.', ',']).parse().ok() };
        (0..words.len())
            .filter(|at| ["step", "steps"].contains(&word(*at)))
            .filter_map(|at| {
                let first = number(at + 1)?;
                let (steps, last) = match (word(at + 2), number(at + 3)) {
                    ("and", Some(second)) => (vec![first, second], at + 3),
                    ("to", Some(end)) => ((first..=end).collect(), at + 3),
                    _ => (vec![first], at + 1),
                };
                let before = at.checked_sub(1).map_or("", word);
                Some((before, steps, [word(last + 1), word(last + 2)]))
            })
            .collect()
    }

    /// Whether the file has the step: as a heading of its own, or because it says to do the one of
    /// `setup.md`.
    fn has_step(file: &str, number: u32) -> bool {
        let text = |name: &str| FILES.iter().find(|(file, _)| *file == name).unwrap().1;
        let is_heading = |text: &str| text.contains(&format!("\n## {number}. "));
        let is_done_there = numbers(text(file)).iter().any(|(before, steps, after)| {
            before.eq_ignore_ascii_case("do")
                && steps.contains(&number)
                && after.join(" ").starts_with("of setup.md")
        });
        is_heading(text(file)) || (is_done_there && is_heading(text("setup.md")))
    }

    // Kills an agent that is sent to a file that nobody serves, or to a step that it does not have.
    #[test]
    fn each_file_has_the_steps_that_an_action_names() {
        assert_eq!(
            numbers("Do steps 1 to 3 of setup.md, and its steps 7 and 8."),
            [
                ("Do", vec![1, 2, 3], ["of", "setup.md,"]),
                ("its", vec![7, 8], ["", ""])
            ]
        );
        assert!(!has_step("setup.md", 10));
        let answers = [
            None,
            Some(progress(&[
                (
                    "baseline",
                    json!({ "state": "failed", "error": "job_failed" }),
                ),
                (
                    "pull_request",
                    json!({ "state": "failed", "reason": "no_results" }),
                ),
            ])),
            Some(progress(&[
                ("baseline", done("20", &run(Some(6)))),
                ("pull_request", done("10", &run(Some(7)))),
                (
                    "checked",
                    json!({ "state": "todo", "reason": "not_compared" }),
                ),
            ])),
        ];
        let mut seen = Vec::new();
        for facts in each_setup() {
            for has_docker in [true, false] {
                for answer in &answers {
                    let url = SETUP_URL.parse().unwrap();
                    let workflow = Workflow::new(facts, has_docker, url, answer.as_ref());
                    let docs = workflow.docs().to_string();
                    let own = docs.strip_prefix(SKILL).unwrap();
                    assert!(FILES.iter().any(|(file, _)| *file == own), "{docs}");
                    for action in [
                        workflow.baseline(),
                        workflow.pull_request(),
                        workflow.checked(),
                    ] {
                        // The one that names another file goes on with its steps
                        let (first, other) = action
                            .split_once("If GitHub refuses the push")
                            .unwrap_or((&action, ""));
                        for (file, words) in [(own, first), ("setup-fork.md", other)] {
                            assert_eq!(words.matches(SKILL).count(), words.matches(file).count());
                            for (_, steps, _) in numbers(words) {
                                for step in steps {
                                    assert!(has_step(file, step), "{file} {step}: {action}");
                                    seen.push((file.to_owned(), step));
                                }
                            }
                        }
                    }
                }
            }
        }
        for (file, step) in [
            ("setup.md", 6),
            ("setup-ci-runner.md", 6),
            ("setup-fork.md", 7),
            ("setup-gitlab.md", 8),
            ("setup-other-ci.md", 3),
        ] {
            assert!(seen.contains(&(file.to_owned(), step)), "{file} {step}");
        }
    }

    fn write(root: &Path, file: &str) {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "").unwrap();
    }

    // Kills a machine whose Docker has no daemon that counts as one with Docker, and a run that hangs
    // with it.
    #[cfg(unix)]
    #[tokio::test]
    async fn docker_has_to_answer() {
        const LIMIT: Duration = Duration::from_secs(5);
        for (script, answers) in [("exit 0", true), ("exit 1", false)] {
            let docker = stand_ins(&[("docker", script)]);
            let until = Instant::now() + LIMIT * 12;
            assert_eq!(has_docker(&docker.programs, until).await, answers);
            assert_eq!(docker.calls("docker"), ["info"]);
        }
        let none = stand_ins(&[]).without_others();
        assert!(!has_docker(&none, Instant::now() + LIMIT).await);

        let hangs = stand_ins(&[("docker", "exec sleep 600")]);
        let until = Instant::now() + LIMIT;
        let answers = beside(has_docker(&hangs.programs, until), async |wait| {
            wait.until(|| !hangs.calls("docker").is_empty()).await;
            pause();
        })
        .await;
        assert!(!answers);
    }

    // Kills a repository on GitHub whose old workflow is not seen, one that is sent to GitHub Actions
    // although its CI is another one, and a GitLab server that nobody knows by its name.
    #[test]
    fn the_checkout_says_its_ci() {
        const WORKFLOW: &str = ".github/workflows/bench.yml";
        let others = [
            ".circleci/config.yml",
            ".buildkite/pipeline.yml",
            "Jenkinsfile",
            "azure-pipelines.yml",
            ".travis.yml",
            ".drone.yml",
        ];
        let ci = |provider, files: &[&str]| {
            let checkout = tempfile::tempdir().unwrap();
            for file in files {
                write(checkout.path(), file);
            }
            Ci::new(checkout.path(), provider)
        };
        assert_eq!(ci(SetupProvider::GitHub, &[]), Ci::GitHubActions);
        assert_eq!(ci(SetupProvider::GitHub, &[WORKFLOW]), Ci::GitHubActions);
        for other in others {
            assert_eq!(ci(SetupProvider::GitHub, &[other]), Ci::Other, "{other}");
            assert_eq!(
                ci(SetupProvider::GitHub, &[other, WORKFLOW]),
                Ci::GitHubActions,
                "{other}"
            );
        }
        // Neither has a file that a CI reads
        for file in [".github/workflows/README.md", ".buildkite/hooks/command"] {
            assert_eq!(ci(SetupProvider::GitHub, &[file]), Ci::GitHubActions);
        }
        assert_eq!(
            ci(
                SetupProvider::GitHub,
                &["Jenkinsfile", ".github/workflows/README.md"]
            ),
            Ci::Other
        );
        for files in [&[][..], &["Jenkinsfile"], &[".gitlab-ci.yml"]] {
            assert_eq!(ci(SetupProvider::GitLab, files), Ci::GitLab, "{files:?}");
        }
        for (files, own) in [
            (&[][..], Ci::Other),
            (&["Jenkinsfile"], Ci::Other),
            (&[".gitlab-ci.yml"], Ci::GitLab),
        ] {
            assert_eq!(ci(SetupProvider::Other, files), own, "{files:?}");
        }
    }

    // Kills a server that says no steps and whose repository is then on no host.
    #[test]
    fn the_address_says_the_host_when_the_server_does_not() {
        let setup = |repository: Option<&str>, access: &str| {
            serde_json::from_value(json!({
                "project": {
                    "uuid": RUN,
                    "organization": RUN,
                    "name": "widgets",
                    "slug": "widgets",
                    "visibility": "public",
                    "bmf_version": 1,
                    "created": "2026-12-25T18:00:00Z",
                    "modified": "2026-12-25T18:00:00Z",
                },
                "organization": "acme",
                "repository": repository,
                "approved": "2026-12-25T18:00:00Z",
                "ci": { "access": access, "proven": false, "job": "wait" },
                "url": SETUP_URL,
            }))
            .unwrap()
        };
        for (repository, access, host) in [
            (
                "https://github.com/acme/widgets",
                "key",
                SetupProvider::GitHub,
            ),
            (
                "https://gitlab.com/acme/widgets",
                "key",
                SetupProvider::GitLab,
            ),
            ("https://git.acme.com/widgets", "key", SetupProvider::Other),
            // Only a repository on the server's own GitHub has CI access
            (
                "https://git.acme.com/widgets",
                "granted",
                SetupProvider::GitHub,
            ),
            (
                "https://git.acme.com/widgets",
                "none",
                SetupProvider::GitHub,
            ),
            (
                "https://github.com.acme.dev/w/w",
                "key",
                SetupProvider::Other,
            ),
        ] {
            let url = repository.parse().unwrap();
            assert_eq!(provider(Some(&url), &setup(None, access)), host, "{url}");
            let stored = setup(Some(repository), access);
            assert_eq!(provider(None, &stored), host, "{url}");
        }
        assert_eq!(provider(None, &setup(None, "key")), SetupProvider::Other);
    }

    // Kills an agent that chose the runner of its CI, and is sent back to its own machine by the next
    // run of the command.
    #[test]
    fn a_baseline_in_ci_stays_there() {
        let file = |step: Value| {
            let baseline = baseline_of(step);
            docs(Facts { baseline, ..MAIN }, true).replace(SKILL, "")
        };
        let of =
            |state: &str, run: Value| json!({ "step": "baseline", "state": state, "run": run });
        assert_eq!(Baseline::new(None), Baseline::Open);
        for state in ["todo", "active", "failed", "done"] {
            assert_eq!(
                file(of(state, run(Some(7)))),
                "setup-ci-runner.md",
                "{state}"
            );
            assert_eq!(file(of(state, run(None))), "setup.md", "{state}");
        }
        assert_eq!(baseline_of(of("done", run(None))), Baseline::Made);
        assert_eq!(baseline_of(of("active", run(None))), Baseline::Open);
        // Another pull request ran first, which says nothing of the baseline
        let waits = json!({ "step": "baseline", "state": "todo", "reason": "in_pull_request" });
        assert_eq!(baseline_of(waits), Baseline::Open);
    }

    fn done(time: &str, run: &Value) -> Value {
        json!({ "state": "done", "time": format!("2026-12-25T18:{time}:00Z"), "run": run })
    }

    // The 3 files whose first merge can make the baseline, at each time of such a setup. Kills an
    // agent that is sent to step 6, which it left out, and one that hears of the testbed when only
    // the baseline was missing.
    #[test]
    fn a_merge_makes_the_baseline() {
        let todo = || json!({ "state": "todo" });
        let active = |run: Value| json!({ "state": "active", "run": run });
        let not_compared = || json!({ "state": "todo", "reason": "not_compared" });
        let in_pull_request = || json!({ "state": "todo", "reason": "in_pull_request" });
        let times = [
            [todo(), todo(), todo()],
            [todo(), active(run(Some(7))), todo()],
            [in_pull_request(), done("10", &run(Some(7))), not_compared()],
            [active(run(None)), done("10", &run(Some(7))), not_compared()],
            [
                done("20", &run(None)),
                done("10", &run(Some(7))),
                not_compared(),
            ],
        ];
        let after =
            "Bencher checks the next pull request after the merge. Tell the person, and stop.";
        let merge = "The merge makes the baseline. Once the job of the pull request has passed, ask the person to merge it, and stop.";
        let ran_before = "The pull request ran before the baseline was there. If it is merged, open another one from a new branch, with an empty commit. If not, push an empty commit to it. Bencher checks that run.";
        for (provider, ci, push, file) in [
            (
                SetupProvider::GitHub,
                Ci::GitHubActions,
                Some(false),
                "setup-fork.md",
            ),
            (SetupProvider::GitLab, Ci::GitLab, None, "setup-gitlab.md"),
            (SetupProvider::Other, Ci::Other, None, "setup-other-ci.md"),
        ] {
            for (has_bare_metal, has_docker) in [(true, true), (true, false), (false, false)] {
                for (time, [baseline, pull_request, checked]) in times.iter().enumerate() {
                    let case = format!("{file} {has_bare_metal} {has_docker} {time}");
                    let progress = progress(&[
                        ("baseline", baseline.clone()),
                        ("pull_request", pull_request.clone()),
                        ("checked", checked.clone()),
                    ]);
                    let facts = Facts {
                        provider,
                        ci: Some(ci),
                        push,
                        has_bare_metal,
                        baseline: Baseline::new(progress.steps.first()),
                    };
                    let url = SETUP_URL.parse().unwrap();
                    let workflow = Workflow::new(facts, has_docker, url, Some(&progress));
                    assert_eq!(workflow.docs().as_str(), format!("{SKILL}{file}"), "{case}");
                    let own =
                        format!("Read {SKILL}{file} and follow it, up to the end of its step 6.");
                    let first =
                        format!("The merge makes the baseline. Read {SKILL}{file} and follow it.");
                    let (baseline, checked) = (workflow.baseline(), workflow.checked());
                    if time == 0 && has_docker {
                        assert_eq!(baseline, own, "{case}");
                    } else if time == 0 {
                        assert_eq!(baseline, first, "{case}");
                    } else if time < 4 {
                        assert_eq!(baseline, merge, "{case}");
                    }
                    let is_made = time == 4;
                    if is_made {
                        assert_eq!(checked, ran_before, "{case}");
                    } else if time > 0 || !has_docker || push == Some(false) {
                        assert_eq!(checked, after, "{case}");
                    } else {
                        let step = format!("Wait for the check, as step 8 of {SKILL}{file} says.");
                        assert_eq!(checked, step, "{case}");
                    }
                    assert!(!checked.contains("testbed"), "{case}: {checked}");
                    let pull_request = workflow.pull_request();
                    assert!(
                        pull_request.ends_with("If its jobs are on the default branch already, open another pull request from a new branch, with an empty commit, and Bencher checks that one."),
                        "{case}: {pull_request}"
                    );
                }
            }
        }

        // A pull request that ended after the baseline had something to be compared with
        for (time, is_after) in [("10", false), ("20", true), ("30", true)] {
            let progress = progress(&[
                ("baseline", done("20", &run(None))),
                ("pull_request", done(time, &run(Some(7)))),
                ("checked", not_compared()),
            ]);
            let baseline = Baseline::new(progress.steps.first());
            let facts = Facts { baseline, ..MAIN };
            let workflow = Workflow::new(facts, true, SETUP_URL.parse().unwrap(), Some(&progress));
            let compared = "The pull request ran, and nothing was compared. Give its run the testbed, the measure, and the metric of the baseline, and `--start-point` with the base branch. Then push again.";
            let checked = if is_after { compared } else { ran_before };
            assert_eq!(workflow.checked(), checked, "{time}");
        }
    }

    // Kills an agent that repeats a run of its own machine when only a pull request makes it, and an
    // error whose page is not named.
    #[test]
    fn a_run_that_failed_says_its_fix() {
        let error = "https://bencher.dev/docs/reference/errors/job_timeout/";
        for (facts, file, has_docker, again) in [
            (MAIN, "setup.md", true, None),
            (MAIN, "setup-ci-runner.md", false, None),
            (
                Facts {
                    push: Some(false),
                    ..MAIN
                },
                "setup-fork.md",
                true,
                None,
            ),
            (
                Facts {
                    push: Some(false),
                    ..MAIN
                },
                "setup-fork.md",
                false,
                Some("push the fix in a pull request"),
            ),
        ] {
            let failed = json!({ "state": "failed", "error": "job_timeout" });
            let empty = json!({ "state": "failed", "reason": "no_results" });
            for (said, cause) in [
                (
                    failed,
                    format!("The newest run failed with job_timeout. Read {error}, fix the cause, and "),
                ),
                (
                    empty,
                    "The newest run has no results. Check the benchmark filter, the adapter, the measure, and what the image prints. Then ".to_owned(),
                ),
            ] {
                let progress = progress(&[("baseline", said.clone()), ("pull_request", said)]);
                let workflow =
                    Workflow::new(facts, has_docker, SETUP_URL.parse().unwrap(), Some(&progress));
                let again = again.map_or_else(
                    || format!("do step 6 of {SKILL}{file} again"),
                    ToOwned::to_owned,
                );
                assert_eq!(workflow.baseline(), format!("{cause}{again}."));
                assert_eq!(workflow.pull_request(), format!("{cause}push again."));
            }
        }
    }
}
