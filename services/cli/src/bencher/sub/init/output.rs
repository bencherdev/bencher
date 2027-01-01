//! What `bencher init` prints on standard output: 1 JSON object that says how far the setup is, and
//! who does what next. A field can be added, and never renamed.

use std::iter;

use bencher_json::{
    BENCHER_API_URL, BmfVersion, BranchName, DateTime, JsonProject, JsonProjectSetup,
    OAuthAuthorizationUuid, OAuthSetupState, OrganizationSlug, PlanLevel, ProjectResourceId,
    ProjectSlug, ProjectUuid, RepositoryUrl, ResourceName, SetupDirectory, SetupRemoteName,
    Timeout, UserSlug,
    project::{
        Visibility,
        ci::{JsonSetupCi, SetupCiAccess, SetupCiJob, SetupCiReason},
        setup::{JsonSetupBareMetal, JsonSetupPlan, JsonSetupSummary},
    },
};
use serde::Serialize;
use url::Url;

use super::{Checkout, credential::Credential, thresholds::Thresholds};

/// The docs of the whole setup.
const DOCS: &str = "https://bencher.dev/docs/agents/";
/// The host whose repositories a server can link that says nothing else.
const GITHUB_COM: &str = "https://github.com/";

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
    docs: &'static str,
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
}

#[derive(Debug, Clone, Copy, Serialize)]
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
    /// `repository` is where the checkout's own one is in its proposal, and `projects` are the
    /// setups of that one. `is_found` says that a run which names no project finds this one.
    pub fn new(
        commands: &Commands,
        checkout: &Checkout,
        repository: Option<usize>,
        user: UserSlug,
        setup: JsonProjectSetup,
        mut projects: Vec<ProjectSlug>,
        is_found: bool,
    ) -> Self {
        let default_branch = checkout.default_branch(repository).cloned();
        let repository = repository
            .and_then(|at| checkout.proposal.repositories.get(at))
            .map(|remote| ReadyRepository {
                url: remote.repository.clone(),
                remotes: remote.remotes.clone(),
                default_branch: default_branch.clone(),
                push: remote.github.as_ref().and_then(|github| github.push),
            });
        let steps = steps(commands, repository.as_ref(), &setup);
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
            docs: DOCS,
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
) -> Vec<Step> {
    let slug: &str = setup.project.slug.as_ref();
    let move_to_v1 = is_v0(setup.project.bmf_version).then(|| Step {
        who: Some(Who::Person),
        action: Some(
            "Agree to move the project to Bencher Metric Format version 1, which changepoint thresholds need. The agent then runs this command, and this one again."
                .to_owned(),
        ),
        command: Some(commands.command(
            &format!("bencher project update {slug}"),
            &[("--bmf-version", Some("1"))],
        )),
        ..Step::todo(StepName::BmfVersion)
    });
    let ci = match setup.ci.access {
        SetupCiAccess::Granted => None,
        SetupCiAccess::Key => Some(Step {
            who: Some(Who::Person),
            action: Some(
                "Create the key at setup_url and store it as the CI secret BENCHER_API_KEY."
                    .to_owned(),
            ),
            ..Step::todo(StepName::Key)
        }),
        SetupCiAccess::None => Some(Step {
            who: Some(Who::Person),
            action: Some(ci_action(&setup.ci)),
            url: setup.url.join("connections").ok(),
            ..Step::todo(StepName::CiAccess)
        }),
    };
    let is_linked = setup.ci.job == SetupCiJob::Detach;
    let linked = can_link(repository, setup).then(|| Step {
        done: is_linked,
        who: (!is_linked).then_some(Who::Person),
        action: (!is_linked).then(|| {
            "Install the Bencher GitHub App from setup_url. Do not wait for it.".to_owned()
        }),
        ..Step::todo(StepName::RepositoryLinked)
    });
    move_to_v1
        .into_iter()
        .chain([Step {
            done: true,
            ..Step::todo(StepName::Approved)
        }])
        .chain(ci)
        .chain(linked)
        .chain([
            baseline(commands, setup),
            pull_request(repository),
            checked(repository),
        ])
        .collect()
}

/// Whether the repository can be linked: the server has a GitHub App, and the repository is on the
/// server's GitHub. Only an answer about CI access says that the server's GitHub is another one than
/// github.com.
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

fn baseline(commands: &Commands, setup: &JsonProjectSetup) -> Step {
    let slug: &str = setup.project.slug.as_ref();
    let is_bare_metal = setup.bare_metal.is_some();
    let action = if is_bare_metal {
        "Build an image of the base commit with a Dockerfile of 2 stages that ships only what the benchmarks need to run, tag it with that commit, and run it on bare metal."
    } else {
        "Run the benchmarks of the base commit with `bencher run` and the thresholds in thresholds.base."
    };
    Step {
        who: Some(Who::Agent),
        action: Some(action.to_owned()),
        command: is_bare_metal
            .then(|| commands.command("bencher auth docker", &[("--project", Some(slug))])),
        ..Step::todo(StepName::Baseline)
    }
}

fn pull_request(repository: Option<&ReadyRepository>) -> Step {
    let branch = repository
        .is_none_or(|repository| repository.default_branch.is_none())
        .then_some(
            "Put the pull request's base branch in place of <base branch> in thresholds.pull_request.always. A wrong name gives no error: Bencher then compares nothing.",
        );
    let push = match repository.map(|repository| repository.push) {
        Some(Some(false)) => {
            Some("Push the branch to the person's fork, and open the pull request from there.")
        },
        Some(None) => Some(
            "Push the branch to the repository, and to the person's fork if that is refused. The check of a pull request from a fork comes after the merge.",
        ),
        Some(Some(true)) | None => None,
    };
    let action = [branch, push].into_iter().flatten().collect::<Vec<_>>();
    Step {
        who: Some(Who::Agent),
        action: (!action.is_empty()).then(|| action.join(" ")),
        ..Step::todo(StepName::PullRequest)
    }
}

fn checked(repository: Option<&ReadyRepository>) -> Step {
    let is_from_fork = repository.is_some_and(|repository| repository.push == Some(false));
    Step {
        who: Some(Who::Agent),
        action: is_from_fork.then(|| {
            "The job of a pull request from a fork has no access, so the check comes after the merge."
                .to_owned()
        }),
        ..Step::todo(StepName::Checked)
    }
}

impl Step {
    fn todo(name: StepName) -> Self {
        Self {
            name,
            done: false,
            who: None,
            action: None,
            command: None,
            url: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{BENCHER_API_URL, JsonProjectSetup, ProjectSlug};
    use serde_json::{Value, json};

    use super::{Access, Commands, Ready, Said, WorkflowProject, approve, waiting};
    use crate::{auth::oauth::host_key, bencher::sub::init::Checkout};

    const REPOSITORY: &str = "https://github.com/acme/widgets";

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
        let setup: JsonProjectSetup = serde_json::from_value(setup.clone()).unwrap();
        let projects: Vec<ProjectSlug> = vec!["widgets".parse().unwrap()];
        let user = "ada".parse().unwrap();
        let ready = Ready::new(&cloud(), checkout, Some(0), user, setup, projects, true);
        serde_json::to_value(Said::Ready(Box::new(ready))).unwrap()
    }

    fn ready(changes: &[(&str, Value)]) -> Value {
        ready_of(&checkout(Some(true), Some("main")), &setup_with(changes))
    }

    fn steps(ready: &Value) -> Vec<&str> {
        let steps = ready["steps"].as_array().unwrap().iter();
        steps.map(|step| step["step"].as_str().unwrap()).collect()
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
                "docs": "https://bencher.dev/docs/agents/",
                "steps": [
                    { "step": "approved", "done": true },
                    {
                        "step": "repository_linked", "done": false, "who": "person",
                        "action": "Install the Bencher GitHub App from setup_url. Do not wait for it.",
                    },
                    {
                        "step": "baseline", "done": false, "who": "agent",
                        "action": "Build an image of the base commit with a Dockerfile of 2 stages that ships only what the benchmarks need to run, tag it with that commit, and run it on bare metal.",
                        "command": "bencher auth docker --project widgets",
                    },
                    { "step": "pull_request", "done": false, "who": "agent" },
                    { "step": "checked", "done": false, "who": "agent" },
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
            step(&old, "bmf_version")["command"],
            "bencher project update widgets --bmf-version 1"
        );
        let no_runner = ready(&[("/bare_metal", Value::Null), ("/plan", Value::Null)]);
        assert_eq!(no_runner["bare_metal"], Value::Null);
        assert_eq!(no_runner["plan"], Value::Null);
        assert_eq!(step(&no_runner, "baseline")["command"], Value::Null);

        // On another host, nobody can link the repository
        let mut elsewhere = checkout(None, None);
        elsewhere.proposal.repositories[0].repository =
            "https://git.example.com/acme/widgets".parse().unwrap();
        let ready = ready_of(&elsewhere, &setup_with(&[("/ci/access", json!("key"))]));
        assert_eq!(steps(&ready), [&["approved", "key"][..], &rest].concat());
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
                action.contains(word) && action.contains("a key"),
                "{action}"
            );
        }
    }

    // Kills a pull request that compares nothing without a word, and a branch that goes where the
    // person cannot push.
    #[test]
    fn a_pull_request_says_what_nobody_knows() {
        let base = "in place of <base branch>";
        for (push, branch, pull_request, checked) in [
            (Some(true), Some("main"), &[][..], false),
            (Some(true), None, &[base], false),
            (
                Some(false),
                Some("main"),
                &["open the pull request from there"],
                true,
            ),
            (None, Some("main"), &["if that is refused"], false),
            (None, None, &[base, "if that is refused"], false),
        ] {
            let ready = ready_of(&checkout(push, branch), &setup());
            assert_eq!(ready["repository"]["push"], json!(push));
            assert_eq!(ready["repository"]["default_branch"], json!(branch));
            let action = &step(&ready, "pull_request")["action"];
            assert_eq!(action.is_null(), pull_request.is_empty(), "{action}");
            for words in pull_request {
                assert!(action.as_str().unwrap().contains(words), "{action}");
            }
            let has_action = !step(&ready, "checked")["action"].is_null();
            assert_eq!(has_action, checked, "{push:?}");
        }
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
