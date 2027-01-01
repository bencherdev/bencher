use bencher_valid::{
    BranchName, GitHubOwnerId, GitHubRepositoryId, NonEmpty, PlanLevel, RepositoryUrl,
    ResourceName, SetupAgent, SetupDirectory, SetupRemoteName, is_visible, setup_line,
};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::{collections::HashSet, hash::Hash};

use serde::{Deserialize, Deserializer, Serialize, de};

use crate::{
    OrganizationSlug, OrganizationUuid, ProjectResourceId, ProjectSlug, ProjectUuid,
    project::{
        Visibility,
        ci::JsonSetupCi,
        setup::{SetupProvider, SetupStepName},
    },
};

/// What `bencher init` proposes to set up. Every value is a claim from the caller's machine.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupProposal {
    /// The repositories of the git remotes, the proposed one first. At most 8, each once.
    #[serde(deserialize_with = "repositories")]
    pub repositories: Vec<JsonSetupRemote>,
    /// The default branch, if it is visible text.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "visible_branch"
    )]
    pub default_branch: Option<BranchName>,
    /// The name for a new project: the repository's name, or its directory's if it has no remote.
    /// It is read as one line of visible text.
    #[serde(deserialize_with = "visible_name")]
    pub name: ResourceName,
    /// The directory below the repository's root where the command ran, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<SetupDirectory>,
    /// The project that the command names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectResourceId>,
    /// The projects that the checkout's workflows name. At most 8, each once.
    #[serde(deserialize_with = "entries")]
    pub workflow_projects: Vec<ProjectResourceId>,
    /// The coding agent that ran the command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<SetupAgent>,
}

/// A repository that the git remotes of a checkout lead to.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupRemote {
    pub repository: RepositoryUrl,
    /// The names of the git remotes that lead there. At most 8, each once. The parent of a fork
    /// has none if no remote leads to it.
    #[serde(deserialize_with = "entries")]
    pub remotes: Vec<SetupRemoteName>,
    /// What the GitHub CLI said about it, only for a repository on this server's GitHub.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<JsonSetupGitHub>,
}

/// What the GitHub CLI said about a repository.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupGitHub {
    pub id: GitHubRepositoryId,
    pub owner_id: GitHubOwnerId,
    pub private: bool,
    /// The parent of a fork.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork_of: Option<RepositoryUrl>,
    /// Whether the person can push to the repository, if GitHub said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push: Option<bool>,
}

/// What a person chose for a proposed setup.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupChoice {
    /// The repository, unless the checkout has no remote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositoryUrl>,
    /// An existing project. Then `organization`, `name`, and `visibility` are absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectUuid>,
    /// The organization of a new project. Absent for a person who has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization: Option<OrganizationUuid>,
    /// The name of a new project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<ResourceName>,
    /// The visibility of a new project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
    /// Buy Pro for the organization of a new project first.
    #[serde(default)]
    pub pro: bool,
}

/// What the reader of a proposed setup can choose from.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupOptions {
    /// The repositories, the proposed one first.
    pub repositories: Vec<JsonSetupRepository>,
    /// The organizations of a new project, the best one first, and then the organization of each
    /// project where the reader cannot make another one.
    pub organizations: Vec<JsonSetupOrganization>,
    /// The projects that match and that the reader can manage, the best match first.
    pub projects: Vec<JsonSetupProject>,
    /// The projects that the proposal names and that the reader cannot manage, or that do not
    /// exist.
    pub no_access: Vec<ProjectResourceId>,
    /// The name that a new project gets.
    pub new_name: ResourceName,
    /// What is selected at first.
    pub selected: JsonSetupChoice,
    /// What comes once the setup of a choice that the reader has made is there. Absent before that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<JsonSetupNext>,
    /// A checkout that the reader has paid and whose plan is not recorded yet, also one of another
    /// setup of theirs, or else the one of this setup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<JsonSetupCheckout>,
    /// Whether this server sells plans.
    pub plans: bool,
}

/// What comes after the approval of a setup.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupNext {
    /// Where the setup's repository is, which names some of the steps.
    pub provider: SetupProvider,
    /// The steps that the server expects the setup to have after the approval, in their order.
    pub steps: Vec<SetupStepName>,
}

/// The checkout of a plan that a setup needs.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupCheckout {
    /// The Stripe checkout session.
    pub session: NonEmpty,
    /// The organization that the plan is for.
    pub organization: OrganizationUuid,
    /// Whether the reader has paid, and the subscription has not ended since.
    pub paid: bool,
    /// Whether the organization has a plan.
    pub recorded: bool,
}

/// A repository that a setup can be for.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupRepository {
    pub repository: RepositoryUrl,
    /// The names of the git remotes that lead there.
    pub remotes: Vec<SetupRemoteName>,
    /// Whether it is on this server's GitHub.
    pub github: bool,
    pub visibility: RepositoryVisibility,
    /// Whether an approval can give its CI access without a key.
    pub ci: bool,
}

/// Who can see a repository, as the server itself reads it.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RepositoryVisibility {
    Public,
    Private,
    /// The server cannot read the repository.
    Unknown,
}

/// An organization that a setup can be for.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupOrganization {
    /// Absent for the personal organization that the setup makes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uuid: Option<OrganizationUuid>,
    pub name: ResourceName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<OrganizationSlug>,
    /// Whether the reader can make a project here.
    pub create: bool,
    /// Absent on a server that sells no plans.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanLevel>,
    pub private: SetupPrivate,
    /// Whether the plan that the reader can buy starts with a free trial.
    pub trial: bool,
}

/// Whether an organization can have a private project.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupPrivate {
    /// It can have one now.
    Available,
    /// It can once the reader buys a plan for it.
    Upgrade,
    /// It has a plan that is not active, as when a payment failed, so nobody can buy another one.
    Inactive,
    /// It cannot, and the reader cannot change that here.
    Unavailable,
}

/// An existing project that a setup can be for.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupProject {
    pub uuid: ProjectUuid,
    pub name: ResourceName,
    pub slug: ProjectSlug,
    pub organization: OrganizationUuid,
    pub visibility: Visibility,
    /// The repository of the project, if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositoryUrl>,
    pub matched: SetupMatch,
    /// How CI of the proposed repository reaches the project.
    pub ci: JsonSetupCi,
    /// The repositories of the options whose CI gets access to the project without a key, if an
    /// approval is for both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ci_repositories: Option<Vec<RepositoryUrl>>,
}

/// Why a project matches a proposed setup.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupMatch {
    /// The command names the project.
    Flag,
    /// The project's repository is one of the proposed ones.
    Repository,
    /// A workflow of the checkout names the project, and its repository is another one, or none.
    Workflow,
}

/// The project that a person chose for a setup.
#[derive(Debug, Clone)]
pub enum SetupTarget {
    Existing(ProjectUuid),
    New {
        /// `None` for a person who has no organization.
        organization: Option<OrganizationUuid>,
        name: ResourceName,
        visibility: Visibility,
    },
}

/// Why the server refuses to set up what a person approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupRefusalReason {
    /// The project was deleted.
    ProjectGone,
    /// The organization was deleted.
    OrganizationGone,
    /// The person has lost the role that the setup needs.
    RoleLost,
    /// The organization, or the person, has reached a limit for something new.
    CreationLimit,
    /// Another approval of the same setup made the project with the other visibility.
    OtherVisibility,
    /// The organization has no plan or license that the setup needs.
    PlanEnded,
}

#[derive(Debug, thiserror::Error)]
pub enum SetupTargetError {
    #[error("The setup names an existing project and also describes a new one")]
    ExistingAndNew,
    #[error("The setup of a new project has no name")]
    NoName,
    #[error("The setup of a new project has no visibility")]
    NoVisibility,
}

impl JsonSetupProposal {
    /// The most bytes of a proposal in the request that carries it.
    pub const MAX_LEN: usize = 4096;
    /// The most entries in each list of a proposal.
    pub const MAX_ENTRIES: usize = 8;
}

impl JsonSetupChoice {
    /// The project of this choice, which is an existing one or a new one, never both.
    pub fn target(&self) -> Result<SetupTarget, SetupTargetError> {
        let Self {
            repository: _,
            project,
            organization,
            name,
            visibility,
            pro,
        } = self;
        if let Some(project) = project {
            return if organization.is_none() && name.is_none() && visibility.is_none() && !pro {
                Ok(SetupTarget::Existing(*project))
            } else {
                Err(SetupTargetError::ExistingAndNew)
            };
        }
        Ok(SetupTarget::New {
            organization: *organization,
            name: name.clone().ok_or(SetupTargetError::NoName)?,
            visibility: visibility.ok_or(SetupTargetError::NoVisibility)?,
        })
    }
}

fn repositories<'de, D>(deserializer: D) -> Result<Vec<JsonSetupRemote>, D::Error>
where
    D: Deserializer<'de>,
{
    entries_by(deserializer, |remote: &JsonSetupRemote| {
        remote.repository.key()
    })
}

/// The branch has to be the exact one, so one that is not what it looks like is refused.
fn visible_branch<'de, D>(deserializer: D) -> Result<Option<BranchName>, D::Error>
where
    D: Deserializer<'de>,
{
    let branch = Option::<BranchName>::deserialize(deserializer)?;
    if branch
        .as_ref()
        .is_none_or(|branch| is_visible(branch.as_ref()))
    {
        Ok(branch)
    } else {
        Err(de::Error::custom("expected a branch of visible text"))
    }
}

/// The person can edit the name, so what nobody sees of it is dropped before it is judged.
fn visible_name<'de, D>(deserializer: D) -> Result<ResourceName, D::Error>
where
    D: Deserializer<'de>,
{
    let name = String::deserialize(deserializer)?;
    setup_line(&name).parse().map_err(de::Error::custom)
}

fn entries<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Clone + Eq + Hash,
{
    entries_by(deserializer, T::clone)
}

/// A list of at most [`JsonSetupProposal::MAX_ENTRIES`], each with its own key.
fn entries_by<'de, D, T, K>(deserializer: D, key: impl Fn(&T) -> K) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
    K: Eq + Hash,
{
    let entries = Vec::<T>::deserialize(deserializer)?;
    if entries.len() > JsonSetupProposal::MAX_ENTRIES {
        return Err(de::Error::custom(format_args!(
            "expected at most {} entries, got {}",
            JsonSetupProposal::MAX_ENTRIES,
            entries.len()
        )));
    }
    if entries.iter().map(key).collect::<HashSet<_>>().len() < entries.len() {
        return Err(de::Error::custom("expected each entry once"));
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    use super::{JsonSetupChoice, JsonSetupProposal, SetupTarget, SetupTargetError};
    use crate::project::Visibility;

    const PROJECT: &str = "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e0f";
    const ORGANIZATION: &str = "6f0c1c1e-3f0a-4a53-9d0c-0d7a3f1f2b10";

    fn proposal() -> Value {
        json!({
            "repositories": [
                {
                    "repository": "https://github.com/acme/widgets",
                    "remotes": ["upstream"],
                    "github": { "id": 1, "owner_id": 2, "private": false, "push": false },
                },
                {
                    "repository": "https://github.com/ada/widgets",
                    "remotes": ["origin", "fork"],
                    "github": {
                        "id": 3,
                        "owner_id": 4,
                        "private": false,
                        "fork_of": "https://github.com/acme/widgets",
                        "push": true,
                    },
                },
            ],
            "default_branch": "main",
            "name": "widgets",
            "directory": "services/gateway",
            "project": "widgets",
            "workflow_projects": ["widgets", PROJECT],
            "agent": "claude-code",
        })
    }

    fn parse(proposal: Value) -> Result<JsonSetupProposal, serde_json::Error> {
        serde_json::from_value(proposal)
    }

    /// The proposal with `value` in place of the value at `pointer`.
    fn with(pointer: &str, value: Value) -> Value {
        let mut proposal = proposal();
        *proposal.pointer_mut(pointer).unwrap() = value;
        proposal
    }

    fn repositories(names: impl IntoIterator<Item = String>) -> Value {
        names
            .into_iter()
            .map(
                |name| json!({ "repository": format!("https://github.com/{name}"), "remotes": [] }),
            )
            .collect()
    }

    fn slugs(count: usize) -> Value {
        (0..count).map(|index| format!("name-{index}")).collect()
    }

    #[test]
    fn proposal_reads_back_what_it_writes() {
        for written in [
            proposal(),
            // GitHub did not say whether the person can push
            with(
                "/repositories/0/github",
                json!({ "id": 1, "owner_id": 2, "private": false }),
            ),
            // A checkout with no remote, which no agent set up
            json!({ "repositories": [], "name": "widgets", "workflow_projects": [] }),
        ] {
            let read = parse(written.clone()).unwrap();
            assert_eq!(serde_json::to_value(&read).unwrap(), written);
        }
    }

    #[test]
    fn proposal_ignores_an_unknown_field() {
        let mut later = proposal();
        for pointer in ["", "/repositories/0", "/repositories/0/github"] {
            later
                .pointer_mut(pointer)
                .and_then(Value::as_object_mut)
                .unwrap()
                .insert("later".to_owned(), json!({ "field": true }));
        }
        assert_eq!(parse(later).unwrap(), parse(proposal()).unwrap());
    }

    #[test]
    fn proposal_refuses_a_ninth_repository() {
        let count = |count: usize| repositories((0..count).map(|index| format!("acme/{index}")));

        assert_eq!(
            parse(with("/repositories", count(8)))
                .unwrap()
                .repositories
                .len(),
            8
        );
        parse(with("/repositories", count(9))).unwrap_err();
    }

    #[test]
    fn proposal_refuses_a_ninth_name() {
        for pointer in ["/workflow_projects", "/repositories/0/remotes"] {
            parse(with(pointer, slugs(8))).unwrap();
            parse(with(pointer, slugs(9))).unwrap_err();
        }
    }

    #[test]
    fn proposal_names_each_thing_once() {
        // The same repository, by its key
        let twice = ["acme/widgets", "Acme/Widgets"].map(ToOwned::to_owned);
        parse(with("/repositories", repositories(twice))).unwrap_err();
        for pointer in ["/workflow_projects", "/repositories/0/remotes"] {
            parse(with(pointer, json!(["widgets", "gadgets"]))).unwrap();
            parse(with(pointer, json!(["widgets", "widgets"]))).unwrap_err();
        }
    }

    fn choice(choice: Value) -> JsonSetupChoice {
        serde_json::from_value(choice).unwrap()
    }

    #[test]
    fn choice_is_new_or_existing_never_both() {
        let existing = choice(json!({ "project": PROJECT })).target().unwrap();
        assert!(
            matches!(existing, SetupTarget::Existing(project) if project == PROJECT.parse().unwrap()),
            "{existing:?}"
        );

        let new = json!({
            "organization": ORGANIZATION,
            "name": "widgets",
            "visibility": "private",
        });
        let SetupTarget::New {
            organization,
            name,
            visibility: Visibility::Private,
        } = choice(new.clone()).target().unwrap()
        else {
            panic!("the choice is a new private project");
        };
        assert_eq!(organization, Some(ORGANIZATION.parse().unwrap()));
        assert_eq!(name.as_ref(), "widgets");

        let mut paid = new;
        paid["pro"] = json!(true);
        for (field, value) in paid.as_object().unwrap() {
            let both = json!({ "project": PROJECT, field: value });
            assert!(
                matches!(choice(both).target(), Err(SetupTargetError::ExistingAndNew)),
                "{field}"
            );
        }
    }

    #[test]
    fn a_new_project_needs_a_name_and_a_visibility() {
        let no_organization = json!({ "name": "widgets", "visibility": "public" });
        assert!(matches!(
            choice(no_organization).target(),
            Ok(SetupTarget::New {
                organization: None,
                visibility: Visibility::Public,
                ..
            })
        ));
        assert!(matches!(
            choice(json!({ "visibility": "public" })).target(),
            Err(SetupTargetError::NoName)
        ));
        assert!(matches!(
            choice(json!({ "name": "widgets" })).target(),
            Err(SetupTargetError::NoVisibility)
        ));
    }
}
