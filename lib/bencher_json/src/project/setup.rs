use bencher_valid::{
    BranchName, DateTime, NonEmpty, PlanLevel, RepositoryUrl, ResourceName, SetupDirectory, Timeout,
};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{JsonProject, OrganizationSlug, ProjectSlug, ProjectUuid, SpecSlug};

use super::ci::JsonSetupCi;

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
