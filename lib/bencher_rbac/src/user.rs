use std::collections::HashMap;

use oso::PolarClass;

use crate::{Organization, Project};

// TODO once it supported by PolarClass, switch over to UUIDs as the HashMap keys
#[derive(Debug, Clone, PolarClass)]
pub struct User {
    #[polar(attribute)]
    pub admin: bool,
    #[polar(attribute)]
    pub locked: bool,
    #[polar(attribute)]
    pub organizations: OrganizationRoles,
    #[polar(attribute)]
    pub projects: ProjectRoles,
}

impl User {
    /// The user with no role but the one in the organization, which is all that the policy reads of
    /// them there.
    #[must_use]
    pub fn in_organization(&self, organization: &Organization) -> Self {
        Self {
            admin: self.admin,
            locked: self.locked,
            organizations: only(&self.organizations, &organization.id),
            projects: ProjectRoles::new(),
        }
    }

    /// The user with no role but those in the project and in its organization, which is all that the
    /// policy reads of them there.
    #[must_use]
    pub fn in_project(&self, project: &Project) -> Self {
        Self {
            admin: self.admin,
            locked: self.locked,
            organizations: only(&self.organizations, &project.organization_id),
            projects: only(&self.projects, &project.id),
        }
    }
}

fn only<Role>(roles: &HashMap<String, Role>, id: &str) -> HashMap<String, Role>
where
    Role: Copy,
{
    roles
        .get_key_value(id)
        .map(|(id, role)| (id.clone(), *role))
        .into_iter()
        .collect()
}

pub type OrganizationRoles = HashMap<String, crate::organization::Role>;
pub type ProjectRoles = HashMap<String, crate::project::Role>;
