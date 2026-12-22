use oso::{ClassBuilder, Oso, PolarClass as _};

pub mod organization;
pub mod project;
pub mod server;
pub mod user;

pub use organization::Organization;
pub use project::Project;
pub use server::Server;
pub use user::User;

const VIEW_PERM: &str = "view";
const CREATE_PERM: &str = "create";
const EDIT_PERM: &str = "edit";
const DELETE_PERM: &str = "delete";
const MANAGE_PERM: &str = "manage";

const VIEW_ROLE_PERM: &str = "view_role";
const CREATE_ROLE_PERM: &str = "create_role";
const EDIT_ROLE_PERM: &str = "edit_role";
const DELETE_ROLE_PERM: &str = "delete_role";

pub const POLAR: &str = include_str!("../bencher.polar");

pub fn init_rbac() -> Result<Oso, Box<oso::OsoError>> {
    let mut oso = Oso::new();
    oso.register_class(User::get_polar_class())?;
    oso.register_class(ClassBuilder::with_constructor(|| Server).build())?;
    oso.register_class(
        Organization::get_polar_class_builder()
            .set_constructor(|id| Organization { id })
            .build(),
    )?;
    oso.register_class(Project::get_polar_class())?;
    oso.load_str(POLAR)?;
    Ok(oso)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use oso::Oso;

    use super::{Organization, Project, Server, User, init_rbac};
    use crate::organization::{Permission as OrgPerm, Role as OrgRole};
    use crate::project::{Permission as ProjPerm, Role as ProjRole};
    use crate::server::Permission as SvrPerm;

    /// The organizations and their projects a user may hold roles in: `A`, which owns `a`,
    /// and `B`, which owns `b`.
    const ORGANIZATIONS: [&str; 2] = ["A", "B"];
    const PROJECTS: [(&str, &str); 2] = [("a", "A"), ("b", "B")];

    const ORG_PERMISSIONS: [OrgPerm; 9] = [
        OrgPerm::View,
        OrgPerm::Create,
        OrgPerm::Edit,
        OrgPerm::Delete,
        OrgPerm::Manage,
        OrgPerm::ViewRole,
        OrgPerm::CreateRole,
        OrgPerm::EditRole,
        OrgPerm::DeleteRole,
    ];
    const PROJ_PERMISSIONS: [ProjPerm; 9] = [
        ProjPerm::View,
        ProjPerm::Create,
        ProjPerm::Edit,
        ProjPerm::Delete,
        ProjPerm::Manage,
        ProjPerm::ViewRole,
        ProjPerm::CreateRole,
        ProjPerm::EditRole,
        ProjPerm::DeleteRole,
    ];

    /// A user's standing, kept apart from the `User` the policy reads so the expected answers
    /// come from this alone. The rules below restate `bencher.polar`, which is their spec: the
    /// Viewer and Developer project roles cannot be assigned through the API yet, so no other
    /// document states them.
    #[derive(Debug, Clone)]
    struct Standing {
        admin: bool,
        locked: bool,
        organizations: [Option<OrgRole>; 2],
        projects: [Option<ProjRole>; 2],
    }

    impl Standing {
        fn user(&self) -> User {
            User {
                admin: self.admin,
                locked: self.locked,
                organizations: ORGANIZATIONS
                    .iter()
                    .zip(self.organizations)
                    .filter_map(|(id, role)| role.map(|role| ((*id).to_owned(), role)))
                    .collect::<HashMap<_, _>>(),
                projects: PROJECTS
                    .iter()
                    .zip(self.projects)
                    .filter_map(|((id, _), role)| role.map(|role| ((*id).to_owned(), role)))
                    .collect::<HashMap<_, _>>(),
            }
        }

        /// An unlocked admin holds every permission on every organization and project.
        fn is_admin(&self) -> bool {
            self.admin && !self.locked
        }

        /// The organization rules: a member views the organization and its
        /// roles, and a leader may do anything in it.
        fn may_in_organization(&self, org: usize, permission: OrgPerm) -> bool {
            self.is_admin()
                || match self.organizations[org] {
                    Some(OrgRole::Leader) => true,
                    Some(OrgRole::Member) => {
                        matches!(permission, OrgPerm::View | OrgPerm::ViewRole)
                    },
                    None => false,
                }
        }

        /// The project rules: the leader of the organization that owns the project
        /// may do anything in it; otherwise a viewer views it and its roles, a developer also
        /// creates, edits, and deletes, and a maintainer also manages it and its roles. An
        /// organization member holds nothing in its projects by that alone.
        fn may_in_project(&self, project: usize, permission: ProjPerm) -> bool {
            let rank = |role: ProjRole| match role {
                ProjRole::Viewer => 1,
                ProjRole::Developer => 2,
                ProjRole::Maintainer => 3,
            };
            let needed = match permission {
                ProjPerm::View | ProjPerm::ViewRole => 1,
                ProjPerm::Create | ProjPerm::Edit | ProjPerm::Delete => 2,
                ProjPerm::Manage
                | ProjPerm::CreateRole
                | ProjPerm::EditRole
                | ProjPerm::DeleteRole => 3,
            };
            self.is_admin()
                || matches!(self.organizations[project], Some(OrgRole::Leader))
                || self.projects[project].is_some_and(|role| rank(role) >= needed)
        }

        /// A user may start a session unless locked, and only an unlocked admin administers
        /// the server. The lock is its own rule: the policy denies a locked user only these
        /// and admin power, and keeps a locked user's roles, while authentication (`auth.rs`
        /// in `bencher_schema`) refuses a locked user's sessions, keys, and tokens before any check.
        fn may_on_server(&self, permission: SvrPerm) -> bool {
            match permission {
                SvrPerm::Session => !self.locked,
                SvrPerm::Administer => self.is_admin(),
            }
        }
    }

    /// Every pair of roles in one organization and its project.
    fn role_pairs() -> impl Iterator<Item = (Option<OrgRole>, Option<ProjRole>)> {
        [None, Some(OrgRole::Member), Some(OrgRole::Leader)]
            .into_iter()
            .flat_map(|org_role| {
                [
                    None,
                    Some(ProjRole::Viewer),
                    Some(ProjRole::Developer),
                    Some(ProjRole::Maintainer),
                ]
                .map(|proj_role| (org_role, proj_role))
            })
    }

    /// Every admin, lock, and pair of roles in `A` and `a`, with no role in `B` and `b` and
    /// with the highest ones, then every other pair of roles in `B` and `b` alone.
    fn standings() -> Vec<Standing> {
        let mut standings = Vec::new();
        for (admin, locked) in [(false, false), (false, true), (true, false), (true, true)] {
            for (org_a, project_a) in role_pairs() {
                for (org_b, project_b) in [
                    (None, None),
                    (Some(OrgRole::Leader), Some(ProjRole::Maintainer)),
                ] {
                    standings.push(Standing {
                        admin,
                        locked,
                        organizations: [org_a, org_b],
                        projects: [project_a, project_b],
                    });
                }
            }
        }
        for (org_b, project_b) in role_pairs() {
            if !matches!(
                (org_b, project_b),
                (None, None) | (Some(OrgRole::Leader), Some(ProjRole::Maintainer))
            ) {
                standings.push(Standing {
                    admin: false,
                    locked: false,
                    organizations: [None, org_b],
                    projects: [None, project_b],
                });
            }
        }
        standings
    }

    // Every permission on organization `A`, project `a`, and the server. A role in `B` is a role
    // in another organization, and the policy treats `A` and `B` alike.
    #[test]
    fn policy_allows_exactly_the_documented_roles() {
        let oso = init_rbac().expect("Failed to initialize RBAC");
        for standing in standings() {
            let user = standing.user();
            let (project, organization) = PROJECTS[0];
            for permission in ORG_PERMISSIONS {
                assert_allowed(
                    &oso,
                    &user,
                    permission,
                    Organization {
                        id: organization.to_owned(),
                    },
                    standing.may_in_organization(0, permission),
                );
            }
            for permission in PROJ_PERMISSIONS {
                assert_allowed(
                    &oso,
                    &user,
                    permission,
                    Project {
                        id: project.to_owned(),
                        organization_id: organization.to_owned(),
                    },
                    standing.may_in_project(0, permission),
                );
            }
            for permission in [SvrPerm::Session, SvrPerm::Administer] {
                assert_allowed(
                    &oso,
                    &user,
                    permission,
                    Server,
                    standing.may_on_server(permission),
                );
            }
        }
    }

    fn assert_allowed<P, R>(oso: &Oso, user: &User, permission: P, resource: R, expected: bool)
    where
        P: oso::ToPolar + Copy + std::fmt::Display,
        R: oso::ToPolar + std::fmt::Debug,
    {
        let described = format!("{permission} on {resource:?} for {user:?}");
        assert_eq!(
            oso.is_allowed(user.clone(), permission, resource).unwrap(),
            expected,
            "{described}"
        );
    }

    // The names roles are stored under.
    #[test]
    fn roles_parse_from_their_stored_names() {
        for name in ["member", "leader"] {
            assert_eq!(name.parse::<OrgRole>().unwrap().to_string(), name);
        }
        for name in ["viewer", "developer", "maintainer"] {
            assert_eq!(name.parse::<ProjRole>().unwrap().to_string(), name);
        }
        "owner".parse::<OrgRole>().unwrap_err();
        "owner".parse::<ProjRole>().unwrap_err();
    }
}
