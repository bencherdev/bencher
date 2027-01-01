//! What the console's shell shows for a project, served in one request.

use bencher_valid::ResourceName;
#[cfg(feature = "plus")]
use bencher_valid::{GitHubRepositoryName, Url};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{JsonProject, OrganizationSlug, OrganizationUuid};

#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleProject {
    pub project: JsonProject,
    /// The full name of the project's linked GitHub repository, connected or disconnected.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repository: Option<GitHubRepositoryName>,
    /// The web page of the project's linked GitHub repository, on the server's GitHub.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repository_url: Option<Url>,
    pub organization: JsonConsoleOrganization,
    /// What the signed in reader may do with the project.
    pub permissions: JsonConsolePermissions,
    /// Whether the signed in reader has a role in the project or its organization. A server admin
    /// has every permission without one.
    pub member: bool,
    /// The active alerts the Alerts list shows by default.
    pub active_alerts: u32,
    /// The active changepoints the Changepoints list shows by default.
    pub active_changepoints: u32,
    /// The project's pinned plots, which Plots lists.
    pub plots: u32,
    /// Whether the project has a setup whose steps the reader still follows: nobody has closed
    /// them, and no pull request was compared. A server without Bencher Plus sends nothing.
    #[cfg(feature = "plus")]
    #[serde(default)]
    pub setup_open: bool,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleOrganization {
    pub uuid: OrganizationUuid,
    pub name: ResourceName,
    pub slug: OrganizationSlug,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each permission is granted independently"
)]
pub struct JsonConsolePermissions {
    pub view: bool,
    pub create: bool,
    pub edit: bool,
    pub delete: bool,
    pub manage: bool,
}
