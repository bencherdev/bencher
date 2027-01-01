//! What `bencher init` prints on standard output: 1 JSON object that says how far the setup is, and
//! who does what next. A field can be added, and never renamed.

use std::iter;

use bencher_json::{
    BENCHER_API_URL, BmfVersion, BranchName, DateTime, JsonProject, JsonProjectSetup,
    OAuthAuthorizationUuid, OAuthSetupState, OrganizationSlug, PlanLevel, ProjectResourceId,
    ProjectSlug, ProjectUuid, ReportUuid, RepositoryUrl, ResourceName, SetupDirectory,
    SetupRemoteName, Timeout, UserSlug,
    project::{
        Visibility,
        ci::{JsonSetupCi, SetupCiAccess, SetupCiJob, SetupCiReason},
        setup::{
            JsonSetupBareMetal, JsonSetupPlan, JsonSetupRun, JsonSetupStep, JsonSetupSummary,
            SetupProvider, SetupStepName, SetupStepReason, SetupStepState,
        },
    },
};
use serde::Serialize;
use url::Url;

use super::{
    Checkout,
    credential::Credential,
    signed_in::Found,
    thresholds::Thresholds,
    workflow::{GITHUB_COM, THEN_TELL, Workflow},
};

/// What an agent does about a run that has not ended, with the command that waits for its job.
const WAIT_FOR_JOB: &str =
    "The run of this step has not ended. Wait for it with this command, and start no other one.";
/// What an agent does about a run that has not ended and has no job.
const WAIT_FOR_RUN: &str = "The run of this step has not ended. Start no other one, and run `bencher init` again in a moment.";
/// What a person does with a key that no run has used yet.
const KEY_CREATED: &str = "The key is there. Store it as the CI secret BENCHER_API_KEY, if it is not stored yet. This step is done once a run in CI uses it. Make a new key at setup_url only if this one is lost. Then tell your agent, which pushes no workflow before.";
/// What a person does about a GitHub App that is there already.
const INSTALLED: &str =
    "The Bencher GitHub App is there. Link the repository at setup_url. Do not wait for it.";
/// What a person does about a GitHub App that they cannot install themselves.
const ADMINISTRATOR: &str = "An administrator of the repository's organization must approve the Bencher GitHub App on GitHub. Do not wait for it.";
/// What a person does about a GitHub App that GitHub has suspended.
const SUSPENDED: &str =
    "The Bencher GitHub App is suspended. Restore it on GitHub from setup_url. Do not wait for it.";
/// What a person does about a GitHub App that lost the repository.
const DISCONNECTED: &str = "The Bencher GitHub App no longer has the repository. Install it for the repository again from setup_url. Do not wait for it.";
/// What a person does about a repository that they cannot push to.
const NEEDS_PUSH: &str = "Somebody who can push to the repository links it at setup_url. Invite them to the Bencher organization if they are not in it. Do not wait for it.";
/// What an agent asks for before a setup of no repository can go on.
const NO_REPOSITORY: &str = "No git remote leads to a repository on a host. Ask the person for its address, run `git remote add origin <address>`, and run this command again.";
/// What an agent asks for before it compares a pull request with a branch that nobody knows.
const NO_DEFAULT_BRANCH: &str = "Nobody recorded the default branch, so ask the person for it. A wrong name gives no error, and Bencher then compares nothing.";

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Said {
    /// The page is open, and this run waits no longer.
    Waiting(Waits),
    /// Somebody has to open the page, which shows a code.
    Approve(Waits),
    /// The repository has several projects, and nothing names one.
    ChooseProject(Choose),
    Ready(Box<Ready>),
}

#[derive(Debug, Serialize)]
pub struct Waits {
    pub host: String,
    pub repository: Option<RepositoryUrl>,
    pub request: OAuthSetupState,
    pub approve_url: Url,
    pub expires_at: DateTime,
    pub workflow_projects: Vec<WorkflowProject>,
    pub next: Next,
}

/// A project that the repository's workflows name.
#[derive(Debug, Serialize)]
pub struct WorkflowProject {
    pub project: ProjectResourceId,
    pub access: Access,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Manage,
    /// The person cannot manage it. Nothing says whether it exists.
    None,
    /// The CLI is not signed in, or the server did not say.
    Unknown,
}

#[derive(Debug, Serialize)]
pub struct Next {
    pub who: Who,
    pub action: String,
    pub command: String,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    Agent,
    Person,
}

#[derive(Debug, Serialize)]
pub struct Choose {
    host: String,
    repository: RepositoryUrl,
    projects: Vec<Choice>,
    next: Next,
}

#[derive(Debug, Serialize)]
struct Choice {
    slug: ProjectSlug,
    name: ResourceName,
    organization: OrganizationSlug,
    directory: Option<SetupDirectory>,
}

#[derive(Debug, Serialize)]
pub struct Ready {
    host: String,
    user: UserSlug,
    credential: Credential,
    project: ReadyProject,
    /// Every project that is set up from the repository.
    projects: Vec<ProjectSlug>,
    repository: Option<ReadyRepository>,
    plan: Option<Plan>,
    bare_metal: Option<JsonSetupBareMetal>,
    ci: Ci,
    thresholds: Thresholds,
    /// Goes on with this setup.
    command: String,
    setup_url: Url,
    /// The file of the Bencher skill that the agent follows to finish the setup.
    docs: Url,
    steps: Vec<Step>,
    /// The request that this setup finishes, which stays in the file until the setup is printed.
    #[serde(skip)]
    request: Option<OAuthAuthorizationUuid>,
}

#[derive(Debug, Serialize)]
struct ReadyProject {
    slug: ProjectSlug,
    uuid: ProjectUuid,
    name: ResourceName,
    organization: OrganizationSlug,
    visibility: Visibility,
    bmf_version: BmfVersion,
}

/// The checkout's own repository, which can be another one than the project's.
#[derive(Debug, Serialize)]
struct ReadyRepository {
    url: RepositoryUrl,
    remotes: Vec<SetupRemoteName>,
    default_branch: Option<BranchName>,
    push: Option<bool>,
}

#[derive(Debug, Serialize)]
struct Plan {
    level: PlanLevel,
    job_timeout_seconds: Timeout,
    concurrent_jobs: Option<u32>,
}

#[derive(Debug, Serialize)]
struct Ci {
    access: SetupCiAccess,
    reason: Option<SetupCiReason>,
    repository: Option<String>,
    proven: bool,
    job: SetupCiJob,
}

#[derive(Debug, Serialize)]
struct Step {
    #[serde(rename = "step")]
    name: StepName,
    done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    who: Option<Who>,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<Url>,
    /// Why the step is not done, as the setup page says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<SetupStepReason>,
    /// The code of the error that the step failed with, whose page in the docs says what to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The steps in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum StepName {
    BmfVersion,
    Approved,
    Key,
    CiAccess,
    RepositoryLinked,
    Baseline,
    PullRequest,
    Checked,
}

impl StepName {
    /// The step of the setup page that this one is, if the page says more of it than that it is there.
    fn of_page(self) -> Option<SetupStepName> {
        match self {
            Self::Key => Some(SetupStepName::Key),
            Self::CiAccess => Some(SetupStepName::CiAccess),
            Self::RepositoryLinked => Some(SetupStepName::RepositoryLinked),
            Self::Baseline => Some(SetupStepName::Baseline),
            Self::PullRequest => Some(SetupStepName::PullRequest),
            Self::Checked => Some(SetupStepName::Checked),
            Self::BmfVersion | Self::Approved => None,
        }
    }
}

/// How far the server says that a setup has come.
pub struct Progress {
    pub provider: SetupProvider,
    pub steps: Vec<JsonSetupStep>,
    /// The command that waits for the job of each run that has not ended.
    pub waits: Vec<(ReportUuid, String)>,
}

impl Progress {
    pub fn step(&self, name: SetupStepName) -> Option<&JsonSetupStep> {
        self.steps.iter().find(|step| step.step == name)
    }

    fn of(&self, name: StepName) -> Option<&JsonSetupStep> {
        self.step(name.of_page()?)
    }

    fn wait(&self, run: &JsonSetupRun) -> Option<String> {
        self.waits
            .iter()
            .find(|(report, _)| *report == run.report)
            .map(|(_, command)| command.clone())
    }
}

impl Said {
    /// Whether the setup can go on, and nobody has to act first.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    /// The setup, which finishes the request.
    pub fn of_request(mut self, request: OAuthAuthorizationUuid) -> Self {
        if let Self::Ready(ready) = &mut self {
            ready.request = Some(request);
        }
        self
    }

    /// The request that is over once this is printed.
    pub fn finished(&self) -> Option<OAuthAuthorizationUuid> {
        match self {
            Self::Ready(ready) => ready.request,
            Self::Waiting(_) | Self::Approve(_) | Self::ChooseProject(_) => None,
        }
    }
}

/// The host in the commands that the CLI prints: absent for Bencher Cloud, which is the default.
#[derive(Debug, Clone)]
pub struct Commands {
    host: String,
    is_cloud: bool,
}

impl Commands {
    pub fn new(host: &Url, host_key: &str) -> Self {
        Self {
            host: host_key.to_owned(),
            is_cloud: *host == *BENCHER_API_URL,
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// `command`, with the host if it needs one, and with the flags that have a value.
    pub fn command(&self, command: &str, flags: &[(&str, Option<&str>)]) -> String {
        let host = (!self.is_cloud).then_some(self.host.as_str());
        iter::once(&("--host", host))
            .chain(flags)
            .filter_map(|(flag, value)| Some((flag, (*value)?)))
            .fold(command.to_owned(), |command, (flag, value)| {
                format!("{command} {flag} {value}")
            })
    }

    pub fn init(&self, project: Option<&str>) -> String {
        self.command("bencher init", &[("--project", project)])
    }
}

/// What the page's reader hears when this run ends before the approval.
pub fn waiting(commands: &Commands, project: Option<&str>, projects: &[WorkflowProject]) -> Next {
    let again = "Run this command again. The person approves the setup in the browser.";
    let action = match invite(projects) {
        Invite::Needed(names) => format!(
            "This repository's workflows name {names}, which the person cannot manage. They ask its team for an invite, or set up a new project in the browser. {again}"
        ),
        Invite::Maybe(names) => format!(
            "This repository's workflows name {names}. If the page shows No access for it, the person asks its team for an invite. {again}"
        ),
        Invite::NotNeeded => again.to_owned(),
    };
    Next {
        who: Who::Agent,
        action,
        command: commands.init(project),
    }
}

/// What the person hears who has to open the page.
pub fn approve(commands: &Commands, project: Option<&str>, projects: &[WorkflowProject]) -> Next {
    let open = "Open approve_url in a browser on any machine, approve the setup, and run this command with the code that the page shows.";
    let action = match invite(projects) {
        Invite::Needed(names) => format!(
            "This repository's workflows name {names}, which you cannot manage. Ask its team for an invite, and then open approve_url. To set up a new project instead, open approve_url now, approve it, and run this command with the code that the page shows."
        ),
        Invite::Maybe(names) => format!(
            "This repository's workflows name {names}. {open} If the page shows No access for it, ask its team for an invite first."
        ),
        Invite::NotNeeded => open.to_owned(),
    };
    Next {
        who: Who::Person,
        action,
        command: commands.command(
            "bencher init",
            &[("--project", project), ("--code", Some("<code>"))],
        ),
    }
}

/// Whether the person needs an invite to a project that the workflows name.
enum Invite {
    Needed(String),
    Maybe(String),
    NotNeeded,
}

fn invite(projects: &[WorkflowProject]) -> Invite {
    let with = |access: Access| {
        let names = projects
            .iter()
            .filter(|project| project.access == access)
            .map(|project| project.project.to_string())
            .collect::<Vec<_>>();
        match names.as_slice() {
            [] => None,
            [name] => Some(format!("the project {name}")),
            names => Some(format!("the projects {}", names.join(", "))),
        }
    };
    if let Some(names) = with(Access::None) {
        Invite::Needed(names)
    } else if let Some(names) = with(Access::Unknown) {
        Invite::Maybe(names)
    } else {
        Invite::NotNeeded
    }
}

impl Choose {
    pub fn new(
        commands: &Commands,
        repository: RepositoryUrl,
        setups: Vec<JsonSetupSummary>,
    ) -> Self {
        Self {
            host: commands.host.clone(),
            repository,
            projects: setups
                .into_iter()
                .map(
                    |JsonSetupSummary {
                         slug,
                         name,
                         organization,
                         directory,
                         ..
                     }| Choice {
                        slug,
                        name,
                        organization,
                        directory,
                    },
                )
                .collect(),
            next: Next {
                who: Who::Agent,
                action:
                    "Run this command for one of these projects, or with a new name to add one."
                        .to_owned(),
                command: commands.init(Some("<slug>")),
            },
        }
    }
}

impl Ready {
    /// `projects` are the setups of the checkout's own repository. `is_found` says that a run which
    /// names no project finds this one.
    pub fn new(
        commands: &Commands,
        checkout: &Checkout,
        found: Found,
        user: UserSlug,
        mut projects: Vec<ProjectSlug>,
        is_found: bool,
        workflow: &Workflow<'_>,
    ) -> Self {
        let Found { setup, repository } = found;
        let default_branch = checkout.default_branch(repository).cloned();
        let repository = repository
            .and_then(|at| checkout.proposal.repositories.get(at))
            .map(|remote| ReadyRepository {
                url: remote.repository.clone(),
                remotes: remote.remotes.clone(),
                default_branch: default_branch.clone(),
                push: remote.github.as_ref().and_then(|github| github.push),
            });
        let mut steps = steps(commands, repository.as_ref(), &setup, workflow);
        if let Some(step) = steps.iter_mut().find(|step| step.is_for_agent()) {
            step.first(repository.as_ref());
        }
        let JsonProjectSetup {
            project,
            organization,
            plan,
            bare_metal,
            ci,
            url,
            ..
        } = setup;
        let JsonProject {
            slug,
            uuid,
            name,
            visibility,
            bmf_version,
            ..
        } = project;
        if !projects.contains(&slug) {
            projects.push(slug.clone());
        }
        let named = (!is_found).then_some(slug.as_ref());
        let mut thresholds = Thresholds::new(default_branch.as_ref());
        if is_v0(bmf_version) {
            thresholds.base = &[];
        }
        Self {
            host: commands.host.clone(),
            user,
            credential: Credential::SignIn,
            command: commands.init(named),
            project: ReadyProject {
                slug,
                uuid,
                name,
                organization,
                visibility,
                bmf_version,
            },
            projects,
            repository,
            plan: plan.map(Into::into),
            bare_metal,
            ci: ci.into(),
            thresholds,
            setup_url: url,
            docs: workflow.docs(),
            steps,
            request: None,
        }
    }

    /// The setup, whose other commands sign in with this credential.
    pub fn with(self, credential: Credential) -> Self {
        Self { credential, ..self }
    }
}

impl From<JsonSetupPlan> for Plan {
    fn from(plan: JsonSetupPlan) -> Self {
        let JsonSetupPlan {
            level,
            job_timeout_seconds,
            concurrent_jobs,
        } = plan;
        Self {
            level,
            job_timeout_seconds,
            concurrent_jobs,
        }
    }
}

impl From<JsonSetupCi> for Ci {
    fn from(ci: JsonSetupCi) -> Self {
        let JsonSetupCi {
            access,
            reason,
            repository,
            proven,
            job,
        } = ci;
        Self {
            access,
            reason,
            repository: repository.map(|repository| repository.to_string()),
            proven,
            job,
        }
    }
}

fn is_v0(bmf_version: BmfVersion) -> bool {
    bmf_version == BmfVersion::V0
}

/// What is done, and who does the rest, in its order.
fn steps(
    commands: &Commands,
    repository: Option<&ReadyRepository>,
    setup: &JsonProjectSetup,
    workflow: &Workflow<'_>,
) -> Vec<Step> {
    let progress = workflow.progress();
    // Only the server knows whether CI uses a key in place of an access that has ended, and which
    // repositories it can link
    let is_there = |name, guess| progress.map_or(guess, |progress| progress.step(name).is_some());
    let has_key = is_there(
        SetupStepName::Key,
        setup.ci.access == SetupCiAccess::Key && repository.is_some(),
    );
    let needs_access = is_there(
        SetupStepName::CiAccess,
        setup.ci.access == SetupCiAccess::None,
    );
    let has_link = is_there(SetupStepName::RepositoryLinked, can_link(repository, setup));
    [
        is_v0(setup.project.bmf_version).then(|| move_to_v1(commands, setup)),
        Some(Step {
            done: true,
            ..Step::todo(StepName::Approved)
        }),
        has_key.then(|| key(workflow)),
        (needs_access && workflow.has_ci_access()).then(|| ci_access(setup)),
        (has_link && workflow.has_ci_access())
            .then(|| repository_linked(setup.ci.job, setup.ci.reason)),
        Some(Step::of_agent(StepName::Baseline, workflow.baseline())),
        Some(Step::of_agent(
            StepName::PullRequest,
            workflow.pull_request(),
        )),
        Some(Step::of_agent(StepName::Checked, workflow.checked())),
    ]
    .into_iter()
    .flatten()
    .map(|step| match progress {
        Some(progress) => step.at(progress),
        None => step,
    })
    .collect()
}

fn move_to_v1(commands: &Commands, setup: &JsonProjectSetup) -> Step {
    let slug: &str = setup.project.slug.as_ref();
    let again = commands.init(None);
    let after_no = commands.init(Some("<new name>"));
    Step {
        who: Some(Who::Person),
        action: Some(format!(
            "Agree to move the project to Bencher Metric Format version 1, which its thresholds need. Only a server admin can undo it, and a threshold that checks `value` can stop checking. After a yes, the agent runs this command and `{again}` again, before anything else. After a no, it runs `{after_no}`."
        )),
        command: Some(commands.command(
            &format!("bencher project update {slug}"),
            &[("--bmf-version", Some("1"))],
        )),
        ..Step::todo(StepName::BmfVersion)
    }
}

fn key(workflow: &Workflow<'_>) -> Step {
    let who = if workflow.needs_push() {
        Who::Agent
    } else {
        Who::Person
    };
    Step {
        who: Some(who),
        action: Some(workflow.key()),
        ..Step::todo(StepName::Key)
    }
}

fn ci_access(setup: &JsonProjectSetup) -> Step {
    Step {
        who: Some(Who::Person),
        action: Some(format!("{} {THEN_TELL}", ci_action(&setup.ci))),
        url: setup.url.join("connections").ok(),
        ..Step::todo(StepName::CiAccess)
    }
}

/// The link of the repository, which is there once a job of the checkout does not have to wait.
fn repository_linked(job: SetupCiJob, reason: Option<SetupCiReason>) -> Step {
    if job == SetupCiJob::Detach {
        return Step {
            done: true,
            ..Step::todo(StepName::RepositoryLinked)
        };
    }
    let action = if reason == Some(SetupCiReason::OtherRepository) {
        "Link this repository at setup_url once it is the repository of the project. Do not wait for it."
    } else {
        "Install the Bencher GitHub App from setup_url. Do not wait for it."
    };
    Step {
        who: Some(Who::Person),
        action: Some(action.to_owned()),
        ..Step::todo(StepName::RepositoryLinked)
    }
}

/// Whether the repository can be linked, as far as a setup says that has no steps of the server: the
/// server has a GitHub App, and the repository seems to be on the server's GitHub. Only an answer
/// about CI access says that this is another one than github.com.
fn can_link(repository: Option<&ReadyRepository>, setup: &JsonProjectSetup) -> bool {
    setup.project.github_link.is_some()
        && repository.is_some_and(|repository| {
            setup.ci.access != SetupCiAccess::Key
                || setup.ci.job == SetupCiJob::Detach
                || repository.url.as_ref().starts_with(GITHUB_COM)
        })
}

/// What the person does before a job of the repository gets a token.
fn ci_action(ci: &JsonSetupCi) -> String {
    let holder = ci
        .repository
        .as_ref()
        .map_or_else(|| "Another repository".to_owned(), ToString::to_string);
    match ci.reason {
        Some(SetupCiReason::OtherRepository) => format!(
            "{holder} holds the CI access of this project. Change the repository at url, or use a key."
        ),
        Some(SetupCiReason::Suspended) => {
            "The Bencher GitHub App is suspended. Restore it on GitHub, or use a key.".to_owned()
        },
        Some(SetupCiReason::Renamed) => {
            "The repository has a new name on GitHub, so its jobs get no token yet. Grant the CI access at url, which shows the new name, or use a key."
                .to_owned()
        },
        Some(SetupCiReason::Unused) => {
            "No job used the CI access in time, so it has ended. Grant it again at url, or use a key."
                .to_owned()
        },
        Some(SetupCiReason::Removed) => {
            "The CI access was removed. Grant it again at url, or use a key.".to_owned()
        },
        Some(SetupCiReason::Uninstalled) => {
            "The Bencher GitHub App no longer has the repository, so the CI access has ended. Grant it again at url, or use a key."
                .to_owned()
        },
        Some(SetupCiReason::OwnerChanged) => {
            "The repository has another owner now, so the CI access has ended. Grant it again at url, or use a key."
                .to_owned()
        },
        None => "Grant the CI access at url, or use a key.".to_owned(),
    }
}

/// What a person does about a step that has this reason, unless the step says it already.
fn action_for(reason: SetupStepReason, state: SetupStepState) -> Option<&'static str> {
    match reason {
        SetupStepReason::Created => Some(KEY_CREATED),
        SetupStepReason::Installed => Some(INSTALLED),
        SetupStepReason::Administrator => Some(ADMINISTRATOR),
        SetupStepReason::Disconnected if state == SetupStepState::Waiting => Some(SUSPENDED),
        SetupStepReason::Disconnected => Some(DISCONNECTED),
        SetupStepReason::NeedsPush => Some(NEEDS_PUSH),
        SetupStepReason::NotCreated
        | SetupStepReason::Replaced
        | SetupStepReason::NotLinked
        | SetupStepReason::InPullRequest
        | SetupStepReason::NoResults
        | SetupStepReason::NotCompared
        | SetupStepReason::FromFork
        | SetupStepReason::AfterMerge => None,
    }
}

impl Step {
    /// The step as the server says that it stands.
    fn at(self, progress: &Progress) -> Self {
        let Some(JsonSetupStep {
            state,
            reason,
            run,
            error,
            ..
        }) = progress.of(self.name)
        else {
            return self;
        };
        if self.name == StepName::RepositoryLinked {
            // Only the CLI knows whether a job of the checkout has to wait
            if self.done || *state == SetupStepState::Done {
                return self;
            }
        } else if *state == SetupStepState::Done {
            return Self {
                done: true,
                ..Self::todo(self.name)
            };
        }
        let step = Self {
            reason: *reason,
            error: error.clone(),
            ..self
        };
        if let Some(run) = run
            && *state == SetupStepState::Active
        {
            let command = progress.wait(run);
            let action = if command.is_some() {
                WAIT_FOR_JOB
            } else {
                WAIT_FOR_RUN
            };
            return Self {
                action: Some(action.to_owned()),
                command,
                ..step
            };
        }
        match reason.and_then(|reason| action_for(reason, *state)) {
            Some(action) if !step.is_for_agent() => Self {
                action: Some(action.to_owned()),
                ..step
            },
            Some(_) | None => step,
        }
    }

    fn is_for_agent(&self) -> bool {
        !self.done && matches!(self.who, Some(Who::Agent))
    }

    /// What is missing before the agent's first step can go on comes before its action.
    fn first(&mut self, repository: Option<&ReadyRepository>) {
        let Some(ReadyRepository {
            url,
            remotes,
            default_branch,
            ..
        }) = repository
        else {
            self.action = Some(NO_REPOSITORY.to_owned());
            self.command = None;
            return;
        };
        let remote = remotes.is_empty().then(|| {
            format!("Run `git remote add upstream {url}` first, and use `upstream` as the remote.")
        });
        let branch = default_branch
            .is_none()
            .then(|| NO_DEFAULT_BRANCH.to_owned());
        let actions = [remote, branch, self.action.take()];
        self.action = Some(actions.into_iter().flatten().collect::<Vec<_>>().join(" "));
    }

    fn of_agent(name: StepName, action: String) -> Self {
        Self {
            who: Some(Who::Agent),
            action: Some(action),
            ..Self::todo(name)
        }
    }

    fn todo(name: StepName) -> Self {
        Self {
            name,
            done: false,
            who: None,
            action: None,
            command: None,
            url: None,
            reason: None,
            error: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        BENCHER_API_URL, JsonProjectSetup, ProjectSlug,
        project::setup::{JsonSetupSteps, SetupProvider, SetupStepName},
    };
    use serde_json::{Value, json};

    use super::{Access, Commands, Progress, Ready, Said, WorkflowProject, approve, waiting};
    use crate::{
        auth::oauth::host_key,
        bencher::sub::init::{
            Checkout,
            signed_in::Found,
            workflow::{Baseline, Ci, Facts, Workflow},
        },
    };

    const REPOSITORY: &str = "https://github.com/acme/widgets";
    /// A report whose bare metal job has not ended, and the command that waits for it.
    const RUN: &str = "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e01";
    const WAIT: &str = "bencher run --project widgets --job 0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e02";
    const SKILL: &str = "https://bencher.dev/.well-known/agent-skills/bencher/";
    const THEN_TELL: &str = "Then tell your agent, which pushes no workflow before.";
    /// Where a setup of GitHub Actions is, on a machine with Docker.
    const GITHUB: Place = Place {
        provider: SetupProvider::GitHub,
        ci: Ci::GitHubActions,
        has_docker: true,
    };

    #[derive(Clone, Copy)]
    struct Place {
        provider: SetupProvider,
        ci: Ci,
        has_docker: bool,
    }

    fn cloud() -> Commands {
        Commands {
            host: "https://api.bencher.dev".to_owned(),
            is_cloud: true,
        }
    }

    fn checkout(push: Option<bool>, default_branch: Option<&str>) -> Checkout {
        let proposal = json!({
            "repositories": [{
                "repository": REPOSITORY,
                "remotes": ["upstream"],
                "github": { "id": 1, "owner_id": 9, "private": false, "push": push },
            }],
            "default_branch": default_branch,
            "name": "widgets",
            "workflow_projects": [],
        });
        Checkout {
            root: "/home/ada/widgets".into(),
            proposal: serde_json::from_value(proposal).unwrap(),
            default_branches: vec![default_branch.map(|branch| branch.parse().unwrap())],
        }
    }

    /// A setup on Free, whose repository is not linked yet.
    fn setup() -> Value {
        json!({
            "project": {
                "uuid": "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e0f",
                "organization": "00000000-0000-4000-8000-000000000001",
                "name": "widgets",
                "slug": "widgets",
                "url": null,
                "github_link": "unlinked",
                "visibility": "public",
                "bmf_version": 1,
                "created": "2026-12-25T18:00:00Z",
                "modified": "2026-12-25T18:00:00Z",
                "claimed": "2026-12-25T18:00:00Z",
            },
            "organization": "acme",
            "repository": REPOSITORY,
            "lookup": "only",
            "approved": "2026-12-25T18:00:00Z",
            "plan": { "level": "free", "job_timeout_seconds": 300, "concurrent_jobs": 1 },
            "bare_metal": {
                "registry": "registry.bencher.dev",
                "image": "registry.bencher.dev/widgets",
                "platform": "linux/amd64",
                "spec": "intel-v1",
                "testbed": "intel-v1",
            },
            "ci": {
                "access": "granted",
                "repository": "acme/widgets",
                "proven": false,
                "job": "wait",
            },
            "url": "https://bencher.dev/console/projects/widgets/setup",
        })
    }

    /// The setup with each value at its path.
    fn setup_with(changes: &[(&str, Value)]) -> Value {
        let mut setup = setup();
        for (path, value) in changes {
            let (parent, field) = path.rsplit_once('/').unwrap();
            let parent = setup.pointer_mut(parent).unwrap().as_object_mut().unwrap();
            parent.insert((*field).to_owned(), value.clone());
        }
        setup
    }

    fn ready_of(checkout: &Checkout, setup: &Value) -> Value {
        ready_at(checkout, setup, None)
    }

    /// The setup of a server that says how far it has come: the name of each step, and what else it
    /// says of it.
    fn ready_at(checkout: &Checkout, setup: &Value, progress: Option<&[(&str, Value)]>) -> Value {
        ready_in(GITHUB, &cloud(), checkout, setup, progress)
    }

    fn ready_in(
        place: Place,
        commands: &Commands,
        checkout: &Checkout,
        setup: &Value,
        progress: Option<&[(&str, Value)]>,
    ) -> Value {
        let progress = progress.map(|steps| {
            let steps = steps.iter().map(|(name, said)| {
                let mut step = said.clone();
                step["step"] = json!(name);
                step
            });
            let progress = json!({
                "now": "2026-12-25T18:30:00Z",
                "provider": place.provider,
                "server_github": true,
                "ci": setup["ci"],
                "steps": steps.collect::<Vec<_>>(),
                "last_request": "2026-12-25T18:30:00Z",
                "quiet": false,
            });
            let JsonSetupSteps {
                provider, steps, ..
            } = serde_json::from_value(progress).unwrap();
            Progress {
                provider,
                steps,
                waits: vec![(RUN.parse().unwrap(), WAIT.to_owned())],
            }
        });
        let setup: JsonProjectSetup = serde_json::from_value(setup.clone()).unwrap();
        let progress = progress.as_ref();
        let remote = checkout.proposal.repositories.first();
        let facts = Facts {
            provider: place.provider,
            ci: remote.map(|_| place.ci),
            push: remote.and_then(|remote| remote.github.as_ref()?.push),
            has_bare_metal: setup.bare_metal.is_some(),
            baseline: Baseline::new(
                progress.and_then(|progress| progress.step(SetupStepName::Baseline)),
            ),
        };
        let workflow = Workflow::new(facts, place.has_docker, setup.url.clone(), progress);
        let projects: Vec<ProjectSlug> = vec!["widgets".parse().unwrap()];
        let found = Found {
            setup,
            repository: remote.map(|_| 0),
        };
        let user = "ada".parse().unwrap();
        let ready = Ready::new(commands, checkout, found, user, projects, true, &workflow);
        serde_json::to_value(Said::Ready(Box::new(ready))).unwrap()
    }

    fn ready(changes: &[(&str, Value)]) -> Value {
        ready_of(&checkout(Some(true), Some("main")), &setup_with(changes))
    }

    fn steps(ready: &Value) -> Vec<&str> {
        let steps = ready["steps"].as_array().unwrap().iter();
        steps.map(|step| step["step"].as_str().unwrap()).collect()
    }

    fn action<'ready>(ready: &'ready Value, name: &str) -> &'ready str {
        step(ready, name)["action"].as_str().unwrap()
    }

    fn step<'ready>(ready: &'ready Value, name: &str) -> &'ready Value {
        let mut steps = ready["steps"].as_array().unwrap().iter();
        steps.find(|step| step["step"] == name).unwrap()
    }

    // Kills a printed command that names the default host, and one that leaves out any other.
    #[test]
    fn a_command_names_no_host_for_bencher_cloud() {
        let other = "https://api.bencher.example".parse().unwrap();
        for (host, command) in [
            (&*BENCHER_API_URL, "bencher init --project widgets"),
            (
                &other,
                "bencher init --host https://api.bencher.example --project widgets",
            ),
        ] {
            let commands = Commands::new(host, &host_key(host));
            assert_eq!(commands.init(Some("widgets")), command);
        }
    }

    #[test]
    fn a_setup_says_what_an_agent_needs() {
        let mut ready = ready(&[]);
        let thresholds = ready.as_object_mut().unwrap().remove("thresholds").unwrap();
        assert_eq!(
            thresholds["pull_request"]["always"],
            json!(["--start-point", "main", "--start-point-reset"])
        );
        assert_eq!(
            ready,
            json!({
                "state": "ready",
                "host": "https://api.bencher.dev",
                "user": "ada",
                "credential": { "kind": "sign_in" },
                "project": {
                    "slug": "widgets",
                    "uuid": "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e0f",
                    "name": "widgets",
                    "organization": "acme",
                    "visibility": "public",
                    "bmf_version": 1,
                },
                "projects": ["widgets"],
                "repository": {
                    "url": REPOSITORY,
                    "remotes": ["upstream"],
                    "default_branch": "main",
                    "push": true,
                },
                "plan": { "level": "free", "job_timeout_seconds": 300, "concurrent_jobs": 1 },
                "bare_metal": {
                    "registry": "registry.bencher.dev",
                    "image": "registry.bencher.dev/widgets",
                    "platform": "linux/amd64",
                    "spec": "intel-v1",
                    "testbed": "intel-v1",
                },
                "ci": {
                    "access": "granted",
                    "reason": null,
                    "repository": "acme/widgets",
                    "proven": false,
                    "job": "wait",
                },
                "command": "bencher init",
                "setup_url": "https://bencher.dev/console/projects/widgets/setup",
                "docs": format!("{SKILL}setup.md"),
                "steps": [
                    { "step": "approved", "done": true },
                    {
                        "step": "repository_linked", "done": false, "who": "person",
                        "action": "Install the Bencher GitHub App from setup_url. Do not wait for it.",
                    },
                    {
                        "step": "baseline", "done": false, "who": "agent",
                        "action": format!("Read {SKILL}setup.md and follow it, up to the end of its step 6."),
                    },
                    {
                        "step": "pull_request", "done": false, "who": "agent",
                        "action": format!("Do step 3 of {SKILL}setup.md, which goes on with the branch. Take the options of the harness, as its step 4 says. Then do its steps 7 and 8."),
                    },
                    {
                        "step": "checked", "done": false, "who": "agent",
                        "action": format!("Wait for the check, as step 8 of {SKILL}setup.md says."),
                    },
                ],
            })
        );
    }

    // Kills a step that is there for a server that cannot do it, one that is missing, and one that
    // is not in its order.
    #[test]
    fn each_kind_of_setup_has_its_steps() {
        let rest = ["baseline", "pull_request", "checked"];
        let no_app = ("/project/github_link", Value::Null);
        let key = ("/ci/access", json!("key"));
        for (changes, first) in [
            (vec![], &["approved", "repository_linked"][..]),
            (vec![no_app.clone()], &["approved"]),
            (vec![key.clone()], &["approved", "key", "repository_linked"]),
            (vec![key, no_app], &["approved", "key"]),
            (
                vec![
                    ("/ci/access", json!("none")),
                    ("/ci/reason", json!("removed")),
                ],
                &["approved", "ci_access", "repository_linked"],
            ),
            (
                vec![("/project/bmf_version", json!(0))],
                &["bmf_version", "approved", "repository_linked"],
            ),
        ] {
            let ready = ready(&changes);
            assert_eq!(steps(&ready), [first, &rest].concat(), "{changes:?}");
        }

        let linked = ready(&[("/ci/job", json!("detach"))]);
        assert_eq!(
            step(&linked, "repository_linked"),
            &json!({ "step": "repository_linked", "done": true })
        );
        let old = ready(&[("/project/bmf_version", json!(0))]);
        assert_eq!(old["thresholds"]["base"], json!([]));
        assert_eq!(
            step(&old, "bmf_version"),
            &json!({
                "step": "bmf_version", "done": false, "who": "person",
                "action": "Agree to move the project to Bencher Metric Format version 1, which its thresholds need. Only a server admin can undo it, and a threshold that checks `value` can stop checking. After a yes, the agent runs this command and `bencher init` again, before anything else. After a no, it runs `bencher init --project <new name>`.",
                "command": "bencher project update widgets --bmf-version 1",
            })
        );
        let no_runner = ready(&[("/bare_metal", Value::Null), ("/plan", Value::Null)]);
        assert_eq!(no_runner["bare_metal"], Value::Null);
        assert_eq!(no_runner["plan"], Value::Null);
        assert_eq!(
            action(&no_runner, "baseline"),
            format!(
                "This server has no Bare Metal, so your CI's own runner makes the baseline. Read {SKILL}setup-ci-runner.md and follow its way for a CI runner, up to the end of its step 6."
            )
        );

        // On another host, nobody can link the repository
        let mut elsewhere = checkout(None, None);
        elsewhere.proposal.repositories[0].repository =
            "https://git.example.com/acme/widgets".parse().unwrap();
        let elsewhere_with_key = setup_with(&[("/ci/access", json!("key"))]);
        let ready = ready_of(&elsewhere, &elsewhere_with_key);
        assert_eq!(steps(&ready), [&["approved", "key"][..], &rest].concat());

        // Once there is a repository, its CI may need no key
        let mut nowhere = checkout(None, None);
        nowhere.proposal.repositories.clear();
        let ready = ready_of(&nowhere, &elsewhere_with_key);
        assert_eq!(steps(&ready), [&["approved"][..], &rest].concat());
    }

    #[test]
    fn each_reason_leads_to_connections() {
        for (reason, word) in [
            ("other_repository", "acme/widgets holds the CI access"),
            ("suspended", "suspended"),
            ("renamed", "a new name on GitHub"),
            ("unused", "in time"),
            ("removed", "removed"),
            ("uninstalled", "no longer has the repository"),
            ("owner_changed", "another owner"),
        ] {
            let ready = ready(&[("/ci/access", json!("none")), ("/ci/reason", json!(reason))]);
            assert_eq!(ready["ci"]["reason"], reason);
            let step = step(&ready, "ci_access");
            assert_eq!(
                step["url"],
                "https://bencher.dev/console/projects/widgets/connections"
            );
            let action = step["action"].as_str().unwrap();
            assert!(
                action.contains(word) && action.contains("a key") && action.ends_with(THEN_TELL),
                "{action}"
            );
        }
    }

    // Kills a pull request that compares nothing without a word, one whose branch goes where the person
    // cannot push, one that brings GitHub Actions to a repository with another CI, and a check that
    // nothing brings.
    #[test]
    fn a_pull_request_says_where_it_goes() {
        let after =
            "Bencher checks the next pull request after the merge. Tell the person, and stop.";
        for (push, file) in [
            (Some(true), "setup.md"),
            (Some(false), "setup-fork.md"),
            (None, "setup.md"),
        ] {
            let ready = ready_of(&checkout(push, Some("main")), &setup());
            assert_eq!(ready["repository"]["push"], json!(push));
            assert_eq!(ready["docs"], format!("{SKILL}{file}"));
            let steps = format!(
                "Do step 3 of {SKILL}{file}, which goes on with the branch. Take the options of the harness, as its step 4 says. Then do its steps 7 and 8."
            );
            let more = match push {
                Some(true) => String::new(),
                Some(false) => " If its jobs are on the default branch already, open another pull request from a new branch, with an empty commit, and Bencher checks that one.".to_owned(),
                None => format!(" If GitHub refuses the push, read {SKILL}setup-fork.md, and go on with its step 7."),
            };
            assert_eq!(
                action(&ready, "pull_request"),
                format!("{steps}{more}"),
                "{push:?}"
            );
            let wait = format!("Wait for the check, as step 8 of {SKILL}{file} says.");
            let checked = if push == Some(false) { after } else { &wait };
            assert_eq!(action(&ready, "checked"), checked, "{push:?}");
        }
        for (provider, ci, file) in [
            (SetupProvider::GitLab, Ci::GitLab, "setup-gitlab.md"),
            (SetupProvider::Other, Ci::Other, "setup-other-ci.md"),
            (SetupProvider::GitHub, Ci::Other, "setup-other-ci.md"),
        ] {
            let place = Place {
                provider,
                ci,
                has_docker: true,
            };
            let ready = ready_in(
                place,
                &cloud(),
                &checkout(None, Some("main")),
                &setup(),
                None,
            );
            assert_eq!(ready["docs"], format!("{SKILL}{file}"));
            assert_eq!(
                action(&ready, "pull_request"),
                format!(
                    "Do step 3 of {SKILL}{file}, which goes on with the branch. Take the options of the harness, as its step 4 says. Then do its steps 7 and 8. If the push is refused, somebody who can push has to do the setup. If its jobs are on the default branch already, open another pull request from a new branch, with an empty commit, and Bencher checks that one."
                )
            );
        }
    }

    // Kills a person who is told to start Docker for a server that needs none, and an agent that has
    // no way on when Docker does not answer.
    #[test]
    fn a_machine_without_docker_leaves_the_baseline_to_ci() {
        let place = Place {
            has_docker: false,
            ..GITHUB
        };
        let checkout = checkout(Some(true), Some("main"));
        let ready = ready_in(place, &cloud(), &checkout, &setup(), None);
        assert_eq!(ready["docs"], format!("{SKILL}setup-ci-runner.md"));
        assert_eq!(
            action(&ready, "baseline"),
            format!(
                "Docker does not answer on this machine, so CI makes the baseline. If the person can start Docker, ask them, and run this command again. If not, read {SKILL}setup-ci-runner.md and follow its way for Bare Metal, up to the end of its step 6."
            )
        );
    }

    // Kills an agent that goes on with no remote, or with a base branch that nobody knows, and one that
    // hears of it at each step.
    #[test]
    fn the_first_step_says_what_is_missing() {
        let remote = format!(
            "Run `git remote add upstream {REPOSITORY}` first, and use `upstream` as the remote."
        );
        let branch = "Nobody recorded the default branch, so ask the person for it. A wrong name gives no error, and Bencher then compares nothing.";
        let agent = ["baseline", "pull_request", "checked"];
        let done = json!({ "state": "done", "time": "2026-12-25T18:20:00Z" });
        for has_baseline in [false, true] {
            let progress = [("baseline", done.clone())];
            let progress = has_baseline.then_some(&progress[..]);
            let first = usize::from(has_baseline);
            for (has_remote, has_branch) in
                [(true, true), (true, false), (false, true), (false, false)]
            {
                let whole = checkout(Some(true), Some("main"));
                let mut lacking = checkout(Some(true), has_branch.then_some("main"));
                if !has_remote {
                    lacking.proposal.repositories[0].remotes.clear();
                }
                let whole = ready_at(&whole, &setup(), progress);
                let ready = ready_at(&lacking, &setup(), progress);
                let missing = [(has_remote, remote.as_str()), (has_branch, branch)]
                    .into_iter()
                    .filter(|(is_there, _)| !is_there)
                    .map(|(_, words)| words)
                    .collect::<Vec<_>>();
                for (at, name) in agent.iter().enumerate().skip(first) {
                    let own = [action(&whole, name)];
                    let before = if at == first { &missing[..] } else { &[] };
                    let words = [before, &own].concat().join(" ");
                    assert_eq!(action(&ready, name), words, "{name}");
                }
            }

            let mut nowhere = checkout(None, None);
            nowhere.proposal.repositories.clear();
            let ready = ready_at(&nowhere, &setup(), progress);
            assert_eq!(ready["repository"], Value::Null);
            assert_eq!(ready["docs"], format!("{SKILL}setup.md"));
            assert_eq!(
                action(&ready, agent[first]),
                "No git remote leads to a repository on a host. Ask the person for its address, run `git remote add origin <address>`, and run this command again."
            );
            assert!(!action(&ready, agent[first + 1]).contains("git remote"));
        }
    }

    // Kills a key that goes where the CI does not look, one that nobody can store, and an agent that
    // pushes a job before its key is there.
    #[test]
    fn a_key_goes_where_the_ci_looks() {
        let command = "Press Create key at setup_url, and run the command that the page shows in your own terminal. Then tell your agent, which pushes no workflow before.";
        let secrets = "Press Create key at setup_url, and store the key as BENCHER_API_KEY in the secrets of your CI. Then tell your agent, which pushes no workflow before.";
        let github = format!(
            "{command} Without `gh`, store the key on GitHub, in the repository's Settings, under Secrets and variables, Actions, as BENCHER_API_KEY."
        );
        let somebody = "Somebody who can push to the repository has to store the key, so they have to do the setup. Tell the person, and stop.";
        let setup = setup_with(&[("/ci/access", json!("key"))]);
        for (provider, ci, push, who, words) in [
            (
                SetupProvider::GitHub,
                Ci::GitHubActions,
                Some(true),
                "person",
                github.as_str(),
            ),
            (
                SetupProvider::GitHub,
                Ci::GitHubActions,
                None,
                "person",
                &github,
            ),
            (
                SetupProvider::GitHub,
                Ci::GitHubActions,
                Some(false),
                "agent",
                somebody,
            ),
            (
                SetupProvider::GitHub,
                Ci::Other,
                Some(false),
                "agent",
                somebody,
            ),
            // The command would store it where only GitHub Actions looks
            (
                SetupProvider::GitHub,
                Ci::Other,
                Some(true),
                "person",
                secrets,
            ),
            (SetupProvider::GitLab, Ci::GitLab, None, "person", command),
            (SetupProvider::Other, Ci::GitLab, None, "person", secrets),
            (SetupProvider::Other, Ci::Other, None, "person", secrets),
        ] {
            let place = Place {
                provider,
                ci,
                has_docker: true,
            };
            let checkout = checkout(push, Some("main"));
            let ready = ready_in(place, &cloud(), &checkout, &setup, None);
            let key = step(&ready, "key");
            assert_eq!(key["who"], who, "{provider:?} {ci:?} {push:?}");
            assert_eq!(key["action"], words, "{provider:?} {ci:?} {push:?}");
            // Nobody gives CI access to a CI that cannot use it, or links its repository
            let own = steps(&ready);
            assert_eq!(own.contains(&"repository_linked"), ci != Ci::Other);
        }
        let none = setup_with(&[("/ci/access", json!("none"))]);
        let circleci = Place {
            ci: Ci::Other,
            ..GITHUB
        };
        let checkout = checkout(Some(true), Some("main"));
        let ready = ready_in(circleci, &cloud(), &checkout, &none, None);
        assert_eq!(
            steps(&ready),
            ["approved", "baseline", "pull_request", "checked"]
        );
    }

    // Kills an address of Bencher Cloud in the setup of another server.
    #[test]
    fn each_address_is_on_the_server_of_the_setup() {
        let own = Commands {
            host: "https://api.acme.dev".to_owned(),
            is_cloud: false,
        };
        let console = "https://bencher.acme.dev";
        let url = json!(format!("{console}/console/projects/widgets/setup"));
        let failed = json!({ "state": "failed", "error": "job_timeout" });
        for (push, file) in [(None, "setup.md"), (Some(false), "setup-fork.md")] {
            let checkout = checkout(push, Some("main"));
            for progress in [None, Some(&[("baseline", failed.clone())][..])] {
                let there = setup_with(&[
                    ("/url", url.clone()),
                    ("/project/bmf_version", json!(0)),
                    ("/ci/access", json!("none")),
                ]);
                let here = setup_with(&[
                    ("/project/bmf_version", json!(0)),
                    ("/ci/access", json!("none")),
                ]);
                let there = ready_in(GITHUB, &own, &checkout, &there, progress);
                let here = ready_in(GITHUB, &cloud(), &checkout, &here, progress);
                assert_eq!(
                    there["docs"],
                    format!("{console}/.well-known/agent-skills/bencher/{file}")
                );
                let moved = here
                    .to_string()
                    .replace("https://api.bencher.dev", "https://api.acme.dev")
                    .replace("https://bencher.dev", console)
                    .replace("bencher init", "bencher init --host https://api.acme.dev")
                    .replace(
                        "bencher project update widgets",
                        "bencher project update widgets --host https://api.acme.dev",
                    );
                assert_eq!(there.to_string(), moved);
            }
        }
    }

    // Kills a finished setup that still asks somebody for something.
    #[test]
    fn a_finished_setup_asks_for_nothing() {
        let done = json!({ "state": "done", "time": "2026-12-25T18:20:00Z" });
        let names = [
            "key",
            "repository_linked",
            "baseline",
            "pull_request",
            "checked",
        ];
        let progress = names.map(|name| (name, done.clone()));
        let setup = setup_with(&[("/ci/access", json!("key")), ("/ci/job", json!("detach"))]);
        let lacking = checkout(None, None);
        let ready = ready_at(&lacking, &setup, Some(&progress));
        for name in [&["approved"], &names[..]].concat() {
            assert_eq!(step(&ready, name), &json!({ "step": name, "done": true }));
        }
        assert_eq!(ready["steps"].as_array().unwrap().len(), 6);
    }

    // Kills a step that is done and still says what to do, one of another name that ends this one, and
    // a step that only says that it is not done when the server knows why.
    #[test]
    fn a_step_stands_where_the_server_says() {
        let checkout = checkout(Some(true), Some("main"));
        let key = setup_with(&[("/ci/access", json!("key"))]);
        let at = |name: &str, said: Value| {
            let progress = [("approved", json!({ "state": "done" })), (name, said)];
            let ready = ready_at(&checkout, &key, Some(&progress));
            for other in steps(&ready) {
                let is_done = step(&ready, other)["done"] == true;
                assert!(!is_done || other == name || other == "approved", "{other}");
            }
            step(&ready, name).clone()
        };
        let before = ready_of(&checkout, &key);
        for name in ["key", "baseline", "pull_request", "checked"] {
            let done = json!({ "state": "done", "time": "2026-12-25T18:20:00Z" });
            assert_eq!(at(name, done), json!({ "step": name, "done": true }));
            for state in ["todo", "active", "person", "waiting"] {
                let said = at(name, json!({ "state": state }));
                assert_eq!(&said, step(&before, name), "{state}");
            }
            let said = at(name, json!({ "state": "failed", "error": "job_timeout" }));
            let mut failed = step(&before, name).clone();
            failed["error"] = json!("job_timeout");
            if matches!(name, "baseline" | "pull_request") {
                let fix = "The newest run failed with job_timeout. Read https://bencher.dev/docs/reference/errors/job_timeout/, fix the cause, and ";
                let action = said["action"].as_str().unwrap();
                assert!(action.starts_with(fix), "{action}");
                failed["action"] = said["action"].clone();
            }
            assert_eq!(said, failed);
        }
        // Only the CLI knows whether the job of the checkout has to wait
        let linked = at("repository_linked", json!({ "state": "done" }));
        assert_eq!(&linked, step(&before, "repository_linked"));

        for (name, reason, words) in [
            ("key", "not_created", &["Press Create key"][..]),
            (
                "key",
                "created",
                &[
                    "Store it",
                    "BENCHER_API_KEY",
                    "only if this one is lost",
                    THEN_TELL,
                ],
            ),
            ("repository_linked", "not_linked", &["Install"]),
            ("repository_linked", "installed", &["Link the repository"]),
            ("repository_linked", "administrator", &["must approve"]),
            ("repository_linked", "needs_push", &["Invite"]),
            (
                "baseline",
                "no_results",
                &["filter", "adapter", "measure", "what the image prints"],
            ),
            ("baseline", "in_pull_request", &["Read ", "step 6"]),
            (
                "pull_request",
                "no_results",
                &["filter", "adapter", "measure", "what the image prints"],
            ),
            (
                "checked",
                "not_compared",
                &["ran before the baseline was there"],
            ),
        ] {
            let said = at(name, json!({ "state": "active", "reason": reason }));
            assert_eq!(said["reason"], reason);
            assert_eq!(said["done"], false);
            assert_eq!(said["who"], step(&before, name)["who"]);
            let action = said["action"].as_str().unwrap();
            for word in words {
                assert!(action.contains(word), "{word} in {action}");
            }
            assert_eq!(said["command"], step(&before, name)["command"]);
        }
        let linked = setup_with(&[("/ci/job", json!("detach"))]);
        let person = json!({ "state": "person", "reason": "not_linked" });
        let linked = ready_at(&checkout, &linked, Some(&[("repository_linked", person)]));
        assert_eq!(
            step(&linked, "repository_linked"),
            &json!({ "step": "repository_linked", "done": true })
        );
        for (state, word) in [("person", "Install it"), ("waiting", "Restore it")] {
            let said = json!({ "state": state, "reason": "disconnected" });
            let action = at("repository_linked", said)["action"].to_string();
            assert!(action.contains(word), "{action}");
        }
    }

    // Kills a second job beside one that has not ended, a command that waits for nothing, and a run
    // that has ended and is waited for.
    #[test]
    fn a_run_that_has_not_ended_is_waited_for() {
        let checkout = checkout(Some(true), Some("main"));
        let run = |report: &str| json!({ "report": report, "version": RUN, "branch": "main" });
        let at = |name: &str, said: Value| {
            let ready = ready_at(&checkout, &setup(), Some(&[(name, said)]));
            step(&ready, name).clone()
        };
        for name in ["baseline", "pull_request"] {
            for reason in [None, Some("in_pull_request")] {
                let mut active = json!({ "state": "active", "run": run(RUN) });
                if let Some(reason) = reason {
                    active["reason"] = json!(reason);
                }
                let said = at(name, active);
                assert_eq!(
                    (&said["done"], &said["who"], &said["command"]),
                    (&json!(false), &json!("agent"), &json!(WAIT))
                );
                let action = said["action"].as_str().unwrap();
                assert!(action.contains("has not ended. Wait for it"), "{action}");
            }

            // The server names no job for this one
            let other = run("0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e03");
            let said = at(name, json!({ "state": "active", "run": other }));
            assert_eq!(said["command"], Value::Null);
            let action = said["action"].as_str().unwrap();
            assert!(action.contains("run `bencher init` again"), "{action}");

            let failed = json!({ "state": "failed", "error": "job_failed", "run": run(RUN) });
            let action = at(name, failed)["action"].to_string();
            assert!(!action.contains("has not ended"), "{action}");
        }
    }

    // Kills a person who is asked again for an access that a key has replaced, or for a key that is
    // there, and one who does not hear of a key that they still have to store.
    #[test]
    fn the_server_says_how_ci_gets_in() {
        let checkout = checkout(Some(true), Some("main"));
        let ended = setup_with(&[
            ("/ci/access", json!("none")),
            ("/ci/reason", json!("removed")),
        ]);
        let key = setup_with(&[("/ci/access", json!("key"))]);
        let person = || json!({ "state": "person" });
        let created = || json!({ "state": "active", "reason": "created" });
        let done = || json!({ "state": "done" });
        // The jobs that the agent writes sign in with the CI access, with a runner and without one
        let replaced = || json!({ "state": "done", "reason": "replaced" });
        let no_runner = setup_with(&[("/bare_metal", Value::Null)]);
        let rest = ["baseline", "pull_request", "checked"];
        for (setup, progress, first) in [
            (&ended, vec![("ci_access", person())], &["ci_access"][..]),
            (
                &ended,
                vec![("key", created()), ("ci_access", person())],
                &["key", "ci_access"],
            ),
            (&ended, vec![("key", done())], &["key"]),
            (&setup(), vec![("key", done())], &["key"]),
            (&setup(), vec![("key", replaced())], &["key"]),
            (&no_runner, vec![("key", replaced())], &["key"]),
            (&setup(), vec![], &[]),
            (&key, vec![("key", created())], &["key"]),
        ] {
            let ready = ready_at(&checkout, setup, Some(&progress));
            assert_eq!(steps(&ready), [&["approved"], first, &rest].concat());
            for (name, said) in progress {
                let step = step(&ready, name);
                assert_eq!(step["done"], said["state"] == "done", "{name}");
                assert_eq!(step["action"].is_null(), said["state"] == "done", "{name}");
            }
        }

        // The key comes after the approval, wherever that is
        let old = setup_with(&[("/project/bmf_version", json!(0))]);
        let ready = ready_at(&checkout, &old, Some(&[("key", done())]));
        assert_eq!(steps(&ready)[..3], ["bmf_version", "approved", "key"]);
    }

    // Kills a person who is asked to link a repository that the server cannot link, and one who does
    // not hear of the link that the setup page asks for.
    #[test]
    fn the_server_says_which_repository_it_links() {
        let hub = checkout(None, None);
        let mut enterprise = checkout(None, None);
        enterprise.proposal.repositories[0].repository =
            "https://github.acme.example/acme/widgets".parse().unwrap();
        let mut nowhere = checkout(None, None);
        nowhere.proposal.repositories.clear();

        let key = ("key", json!({ "state": "active", "reason": "created" }));
        let linked = (
            "repository_linked",
            json!({ "state": "person", "reason": "not_linked" }),
        );
        let with_key = setup_with(&[("/ci/access", json!("key"))]);
        let rest = ["baseline", "pull_request", "checked"];
        for (checkout, setup, progress, first) in [
            (&hub, &with_key, vec![key.clone()], &["key"][..]),
            (&hub, &setup(), vec![], &[]),
            (
                &enterprise,
                &with_key,
                vec![key.clone(), linked.clone()],
                &["key", "repository_linked"],
            ),
            (
                &nowhere,
                &setup(),
                vec![linked.clone()],
                &["repository_linked"],
            ),
            (
                &nowhere,
                &setup(),
                vec![linked.clone(), key.clone()],
                &["key", "repository_linked"],
            ),
        ] {
            let ready = ready_at(checkout, setup, Some(&progress));
            assert_eq!(steps(&ready), [&["approved"], first, &rest].concat());
        }

        // The step says the same as one that was there
        for changes in [
            vec![],
            vec![("/ci/job", json!("detach"))],
            vec![
                ("/ci/access", json!("none")),
                ("/ci/reason", json!("other_repository")),
            ],
        ] {
            let setup = setup_with(&changes);
            let todo = json!({ "state": "todo" });
            let of = |checkout| {
                let ready = ready_at(
                    checkout,
                    &setup,
                    Some(&[("repository_linked", todo.clone())]),
                );
                step(&ready, "repository_linked").clone()
            };
            let before = ready_of(&hub, &setup);
            assert_eq!(&of(&nowhere), step(&before, "repository_linked"));
            assert_eq!(of(&hub), of(&nowhere));
        }
    }

    // Kills a person who is sent to install the app for a repository that the page cannot link yet.
    #[test]
    fn a_repository_is_linked_after_the_change() {
        let held = ready(&[
            ("/ci/access", json!("none")),
            ("/ci/reason", json!("other_repository")),
        ]);
        let action = step(&held, "repository_linked")["action"].to_string();
        assert!(
            action.contains("once it is the repository of the project"),
            "{action}"
        );
    }

    #[test]
    fn a_command_names_the_host_and_the_project() {
        assert_eq!(cloud().init(None), "bencher init");
        let own = Commands {
            host: "https://bencher.acme.dev".to_owned(),
            is_cloud: false,
        };
        assert_eq!(
            own.init(Some("widgets")),
            "bencher init --host https://bencher.acme.dev --project widgets"
        );
    }

    #[test]
    fn an_action_names_the_projects_that_need_an_invite() {
        let projects = |accesses: &[Access]| {
            let projects = accesses.iter().zip(["gateway", "parser"]);
            projects
                .map(|(access, project)| WorkflowProject {
                    project: project.parse().unwrap(),
                    access: *access,
                })
                .collect::<Vec<_>>()
        };
        for (accesses, names) in [
            (&[][..], None),
            (&[Access::Manage, Access::Manage], None),
            (&[Access::Manage, Access::None], Some("the project parser")),
            (
                &[Access::None, Access::Unknown],
                Some("the project gateway"),
            ),
            (
                &[Access::Unknown, Access::Unknown],
                Some("the projects gateway, parser"),
            ),
        ] {
            let projects = projects(accesses);
            for next in [
                waiting(&cloud(), None, &projects),
                approve(&cloud(), None, &projects),
            ] {
                assert_eq!(next.action.contains("invite"), names.is_some());
                if let Some(names) = names {
                    let named = format!("workflows name {names}");
                    assert!(next.action.contains(&named), "{}", next.action);
                }
            }
        }
        let next = approve(&cloud(), Some("parser"), &[]);
        assert_eq!(next.command, "bencher init --project parser --code <code>");
    }
}
