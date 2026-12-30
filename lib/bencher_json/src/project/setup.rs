use bencher_valid::{
    Boundary, BranchName, DateTime, GitHash, NonEmpty, OAuthDevice, PlanLevel, PullRequestNumber,
    RepositoryUrl, ResourceName, SetupDirectory, Timeout, UserName,
};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use url::Url;

use crate::{
    JsonProject, OrganizationSlug, ProjectKeyUuid, ProjectSlug, ProjectUuid, ReportUuid, SpecSlug,
    VersionUuid, runner::job::known,
};

use super::{ci::JsonSetupCi, console::JsonConsoleJob};

/// A project as a person set it up from a repository, and how the caller's repository stands to it.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonProjectSetup {
    pub project: JsonProject,
    pub organization: OrganizationSlug,
    /// The repository of the project, if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositoryUrl>,
    /// The default branch of the repository, if the approval named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<BranchName>,
    /// The directory of the project below the repository's root, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<SetupDirectory>,
    /// Whether the person who approved the setup can push to the repository, as the GitHub CLI told
    /// them. Absent when nobody knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push: Option<bool>,
    /// The repository that a person approved while another one held the project. It gets the project
    /// once a person changes the repository in the project's Connections.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted: Option<RepositoryUrl>,
    /// How the caller's repository stands to the project. Absent when the caller gives none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookup: Option<SetupLookup>,
    /// When a person last approved the setup.
    pub approved: DateTime,
    /// Absent on a server that sells no plans.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<JsonSetupPlan>,
    /// What a bare metal run needs. Absent on a server that has no runner for one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bare_metal: Option<JsonSetupBareMetal>,
    /// How CI of the caller's repository reaches the project, or that of the project's own when the
    /// caller gives none.
    pub ci: JsonSetupCi,
    /// The setup page of the project in the Bencher Console.
    pub url: Url,
}

/// How a repository stands to a project that has a setup.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupLookup {
    /// The setups of the repository are this one alone.
    Only,
    /// The project names the repository, and the setups of the repository are not this one alone.
    Several,
    /// Another repository holds the project, by its link or its CI access. Only a person can change
    /// that, in the project's Connections.
    Held,
    /// The same, and a person has approved this repository for the project.
    Wanted,
    /// The project names another repository or none, and an approval can change that.
    Other,
}

/// The plan of a project's organization, and what it allows of a bare metal job.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupPlan {
    pub level: PlanLevel,
    /// How long a job can take when it asks for no time, in seconds. Free allows no more.
    pub job_timeout_seconds: Timeout,
    /// How many jobs of the organization run at once. Absent when there is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrent_jobs: Option<u32>,
}

/// What a bare metal run needs.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupBareMetal {
    /// The registry that takes the image, with its port if it has one.
    pub registry: NonEmpty,
    /// The name of the project's image in the registry, with no tag.
    pub image: String,
    /// The platform that the image is for, as Docker names it.
    pub platform: String,
    /// The spec of a run that names none.
    pub spec: SpecSlug,
    /// The testbed of a run that names none.
    pub testbed: ResourceName,
}

/// The setups of a repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetups(pub Vec<JsonSetupSummary>);

crate::from_vec!(JsonSetups[JsonSetupSummary]);

/// One of the setups of a repository.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupSummary {
    pub project: ProjectUuid,
    pub slug: ProjectSlug,
    pub name: ResourceName,
    pub organization: OrganizationSlug,
    /// The directory of the project below the repository's root, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<SetupDirectory>,
    /// When a person last approved the setup.
    pub approved: DateTime,
}

/// How far a project's setup has come.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonProjectSteps {
    /// Absent when nobody has set the project up from a repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<JsonSetupSteps>,
}

/// The steps of a project's setup, and what the setup page shows beside them.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupSteps {
    /// The server's time, which each age counts from.
    pub now: DateTime,
    /// The setup's own repository, if it has one. While another repository holds the project, only
    /// a user who can manage the project sees it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositoryUrl>,
    pub provider: SetupProvider,
    /// Whether the repository is on the server's GitHub, also on a server with no GitHub App. Only
    /// such a repository can get CI access.
    pub server_github: bool,
    /// The default branch of the repository, if the approval named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<BranchName>,
    /// Whether the person who approved the setup can push to the repository. Absent when nobody
    /// knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push: Option<bool>,
    /// The device that the Bencher CLI signed in on for the approval.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<OAuthDevice>,
    /// How CI of the repository reaches the project. Its reason and its repository are only for a
    /// user who can manage the project.
    pub ci: JsonSetupCi,
    /// The repository that a person approved while another one held the project, for a user who can
    /// manage the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted: Option<RepositoryUrl>,
    /// The steps in the order of the setup page.
    #[serde(deserialize_with = "known_steps")]
    pub steps: Vec<JsonSetupStep>,
    /// When the setup last heard from the person's agent or from CI.
    pub last_request: DateTime,
    /// Whether that is five minutes ago or more, and somebody should look after the agent.
    pub quiet: bool,
    /// The project key that the setup made, while it works, for a user who can manage the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<JsonSetupKey>,
    /// The newest run whose bare metal job ran out of its time, for a user who can manage the
    /// project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<JsonSetupLimit>,
    /// What the workflows of the repository still have to change, for a user who can manage the
    /// project.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known"
    )]
    pub change: Option<SetupChange>,
    /// When a pull request was first compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<DateTime>,
    /// Who closed the steps, if a person did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<JsonSetupClosed>,
}

/// Where the repository of a setup is.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupProvider {
    /// On github.com, or on the server's GitHub.
    #[serde(rename = "github")]
    GitHub,
    /// On a host with a name of GitLab.
    #[serde(rename = "gitlab")]
    GitLab,
    /// On another host, or nowhere.
    #[serde(other)]
    Other,
}

/// Reads the steps whose names this version knows, so one that a later server adds hides no other.
fn known_steps<'de, D>(deserializer: D) -> Result<Vec<JsonSetupStep>, D::Error>
where
    D: Deserializer<'de>,
{
    Vec::<serde_json::Value>::deserialize(deserializer)?
        .into_iter()
        .filter(|step| {
            step.get("step")
                .is_some_and(|name| SetupStepName::deserialize(name).is_ok())
        })
        .map(|step| serde_json::from_value(step).map_err(D::Error::custom))
        .collect()
}

/// Reads a state that this version does not know as the one that says the least.
fn known_state<'de, D>(deserializer: D) -> Result<SetupStepState, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(known(deserializer)?.unwrap_or(SetupStepState::Todo))
}

/// One step of a setup.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupStep {
    pub step: SetupStepName,
    #[serde(deserialize_with = "known_state")]
    pub state: SetupStepState,
    /// Why the step has this state. The CI access of the setup says why its own step is there.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known"
    )]
    pub reason: Option<SetupStepReason>,
    /// Since when the step has this state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<DateTime>,
    /// The run that the state is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<JsonSetupRun>,
    /// The code of the error that the step failed with. The code of a refused request is only for a
    /// user who can manage the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupStepName {
    /// A person approved the setup.
    Approved,
    /// CI has a key.
    Key,
    /// CI needs a person to give it access again.
    CiAccess,
    /// The GitHub App can post to the repository.
    RepositoryLinked,
    /// The base branch has a result.
    Baseline,
    /// A pull request has a result.
    PullRequest,
    /// A result of a pull request was compared with the baseline.
    Checked,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupStepState {
    /// Another step comes first.
    Todo,
    Active,
    /// A person who can manage the project must act.
    Person,
    /// Somebody else must act.
    Waiting,
    Failed,
    Done,
}

/// Why a step has its state.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupStepReason {
    /// Key: the setup has no key that works, and CI has shown no other one.
    NotCreated,
    /// Key: no report has come with it yet.
    Created,
    /// Key: the CI access came before anything used the key.
    Replaced,
    /// Repository: no link, and nothing says that the GitHub App is there.
    NotLinked,
    /// Repository: an administrator must approve the GitHub App.
    Administrator,
    /// Repository: the GitHub App can read it, and nobody has linked it.
    Installed,
    /// Repository: the GitHub App no longer holds the linked repository, or is suspended.
    Disconnected,
    /// Repository: the person who approved the setup cannot push to it.
    NeedsPush,
    /// Baseline: it comes with the run of a pull request.
    InPullRequest,
    /// Baseline and pull request: the run ended with no result.
    NoResults,
    /// Pull request: it comes from a fork, whose jobs have no access.
    FromFork,
    /// Checked: the pull request that sets the benchmarks up must be merged first.
    AfterMerge,
    /// Checked: the run of the pull request had nothing to compare its results with.
    NotCompared,
}

/// A run of a setup's own repository.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupRun {
    pub report: ReportUuid,
    pub version: VersionUuid,
    pub branch: BranchName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<GitHash>,
    /// The number of the pull request or merge request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequestNumber>,
    /// The page of the pull request or merge request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<Url>,
    /// The bare metal job of the run, until its results are in.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known"
    )]
    pub job: Option<JsonConsoleJob>,
    /// The active alerts of the run that was compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alerts: Option<u32>,
    /// The boundary that all of its thresholds share, if each is a percentage test, such as 0.05.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boundary: Option<Boundary>,
}

/// The project key that a setup made.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupKey {
    pub uuid: ProjectKeyUuid,
    pub creation: DateTime,
    /// When a report last came with the key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_report: Option<DateTime>,
}

/// A run of a setup's own repository whose bare metal job ran out of its time.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupLimit {
    pub version: VersionUuid,
    /// How long the job could take, in seconds.
    pub timeout: Timeout,
}

/// What the workflows of a setup's repository still have to change.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupChange {
    /// The repository has CI access, and its jobs still use the key.
    DropKey,
    /// Bencher can post to the repository, and its jobs still wait for the results.
    Detach,
}

/// Who closed the steps of a setup.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupClosed {
    pub at: DateTime,
    pub user: UserName,
}

/// Close the steps of a project's setup for everyone, or reopen them.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUpdateProjectSetup {
    pub closed: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{JsonSetupSteps, SetupProvider, SetupStepName, SetupStepState};

    fn answer() -> Value {
        json!({
            "now": "2026-12-25T18:30:00Z",
            "provider": "github",
            "server_github": true,
            "ci": { "access": "none", "reason": "removed", "proven": false, "job": "wait" },
            "steps": [
                { "step": "key", "state": "active", "reason": "created" },
                {
                    "step": "baseline",
                    "state": "active",
                    "run": {
                        "report": "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e0f",
                        "version": "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e0f",
                        "branch": "main",
                        "job": { "status": "running", "created": 1_766_687_400_000i64 },
                    },
                },
            ],
            "last_request": "2026-12-25T18:30:00Z",
            "quiet": false,
            "change": "detach",
        })
    }

    // Kills an answer of a later server that this version cannot read at all for 1 word in it, and one
    // that drops a word which this version knows.
    #[test]
    fn the_steps_of_a_later_server_read() {
        let same: JsonSetupSteps = serde_json::from_value(answer()).unwrap();
        assert_eq!(serde_json::to_value(same).unwrap(), answer());

        let with = |path: &str| -> JsonSetupSteps {
            let mut answer = answer();
            *answer.pointer_mut(path).unwrap() = json!("a_later_word");
            serde_json::from_value(answer).unwrap()
        };
        assert_eq!(with("/provider").provider, SetupProvider::Other);
        assert_eq!(with("/ci/reason").ci.reason, None);
        assert_eq!(with("/change").change, None);
        assert_eq!(with("/steps/0/reason").steps[0].reason, None);
        assert_eq!(with("/steps/0/state").steps[0].state, SetupStepState::Todo);
        let run = with("/steps/1/run/job/status").steps[1].run.clone();
        assert!(run.is_some_and(|run| run.job.is_none()));
        let [baseline] = &with("/steps/0/step").steps[..] else {
            panic!("a step is lost, or 1 with no name is there");
        };
        assert_eq!(baseline.step, SetupStepName::Baseline);
        assert!(baseline.run.is_some());

        let mut broken = answer();
        broken["steps"][0]["time"] = json!("noon");
        serde_json::from_value::<JsonSetupSteps>(broken).unwrap_err();
    }
}
