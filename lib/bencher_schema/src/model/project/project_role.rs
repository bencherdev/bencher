use bencher_json::{
    DateTime,
    project::{ProjectPermission, ProjectRole},
};

use crate::{model::user::UserId, schema::project_role as project_role_table};

use super::ProjectId;

crate::macros::typed_id::typed_id!(ProjectRoleId);

#[derive(diesel::Queryable)]
pub struct QueryProjectRole {
    pub id: ProjectRoleId,
    pub user_id: UserId,
    pub project_id: ProjectId,
    pub role: ProjectRole,
    pub created: DateTime,
    pub modified: DateTime,
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = project_role_table)]
pub struct InsertProjectRole {
    pub user_id: UserId,
    pub project_id: ProjectId,
    pub role: ProjectRole,
    pub created: DateTime,
    pub modified: DateTime,
}

pub enum Permission {
    View,
    Create,
    Edit,
    Delete,
    Manage,
    ViewRole,
    CreateRole,
    EditRole,
    DeleteRole,
}

impl From<ProjectPermission> for Permission {
    fn from(permission: ProjectPermission) -> Self {
        match permission {
            ProjectPermission::View => Self::View,
            ProjectPermission::Create => Self::Create,
            ProjectPermission::Edit => Self::Edit,
            ProjectPermission::Delete => Self::Delete,
            ProjectPermission::Manage => Self::Manage,
            ProjectPermission::ViewRole => Self::ViewRole,
            ProjectPermission::CreateRole => Self::CreateRole,
            ProjectPermission::EditRole => Self::EditRole,
            ProjectPermission::DeleteRole => Self::DeleteRole,
        }
    }
}

impl From<Permission> for bencher_rbac::project::Permission {
    fn from(permission: Permission) -> Self {
        match permission {
            Permission::View => Self::View,
            Permission::Create => Self::Create,
            Permission::Edit => Self::Edit,
            Permission::Delete => Self::Delete,
            Permission::Manage => Self::Manage,
            Permission::ViewRole => Self::ViewRole,
            Permission::CreateRole => Self::CreateRole,
            Permission::EditRole => Self::EditRole,
            Permission::DeleteRole => Self::DeleteRole,
        }
    }
}

#[cfg(test)]
mod tests {
    use diesel::{QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _};
    use diesel_migrations::MigrationHarness as _;

    use crate::{context::DbConnection, schema, test_util::setup_test_db};

    const MEMBER_PROJECT_ROLE_MIGRATION: &str = "20261230100000";

    // Kills a migration that keeps the role of a user outside the project's organization, such as one
    // who left it, who belongs to another one, or who is a server admin, that takes a member's role,
    // on a deleted project or of a locked user too, or that touches a membership.
    #[test]
    fn migration_keeps_a_project_role_only_for_a_member_of_its_organization() {
        let mut conn = setup_test_db();
        conn.batch_execute(
            "WITH seed(id, slug, admin, locked) AS (
                VALUES (1, 'leader', 0, 0), (2, 'member', 0, 0), (3, 'locked', 0, 1),
                    (4, 'former', 0, 0), (5, 'elsewhere', 0, 0), (6, 'admin', 1, 0)
            )
            INSERT INTO user (id, uuid, name, slug, email, time_zone, digest, digest_hour,
                    digest_through, usage_alert, admin, locked, created, modified)
                SELECT id, printf('00000000-0000-4000-8000-%012d', id), slug, slug,
                    slug || '@example.com', 'UTC', 0, 0, 0, 0, admin, locked, 0, 0
                FROM seed;
            WITH seed(id, slug, deleted) AS (
                VALUES (1, 'here', NULL), (2, 'other', NULL), (3, 'deleted-organization', 1)
            )
            INSERT INTO organization (id, uuid, name, slug, created, modified, deleted)
                SELECT id, printf('00000000-0000-4000-9000-%012d', id), slug, slug, 0, 0, deleted
                FROM seed;
            WITH seed(id, organization_id, slug, deleted) AS (
                VALUES (1, 1, 'live', NULL), (2, 1, 'deleted', 1), (3, 2, 'others', NULL),
                    (4, 3, 'gone', 1)
            )
            INSERT INTO project (id, uuid, organization_id, name, slug, visibility, created, modified,
                    deleted)
                SELECT id, printf('00000000-0000-4000-a000-%012d', id), organization_id, slug, slug,
                    0, 0, 0, deleted
                FROM seed;
            INSERT INTO organization_role (user_id, organization_id, role, created, modified)
                VALUES (1, 1, 'leader', 0, 0), (2, 1, 'member', 0, 0), (3, 1, 'member', 0, 0),
                    (5, 2, 'leader', 0, 0), (2, 3, 'leader', 0, 0);
            INSERT INTO project_role (user_id, project_id, role, created, modified)
                VALUES (2, 1, 'maintainer', 0, 0), (2, 2, 'viewer', 0, 0), (2, 4, 'maintainer', 0, 0),
                    (3, 1, 'developer', 0, 0), (4, 1, 'maintainer', 0, 0), (4, 2, 'viewer', 0, 0),
                    (5, 1, 'maintainer', 0, 0), (5, 3, 'maintainer', 0, 0), (6, 1, 'maintainer', 0, 0);",
        )
        .unwrap();
        let memberships = memberships(&mut conn);

        // The second time, there is nothing left to delete.
        for _ in 0..2 {
            revert_to_before_the_migration(&mut conn);
            crate::run_migrations(&mut conn).unwrap();

            assert_eq!(
                project_roles(&mut conn),
                [
                    ("member", "live"),
                    ("member", "deleted"),
                    ("member", "gone"),
                    ("locked", "live"),
                    ("elsewhere", "others"),
                ]
                .map(|(user, project)| (user.to_owned(), project.to_owned()))
            );
            assert_eq!(self::memberships(&mut conn), memberships);
        }
    }

    fn revert_to_before_the_migration(conn: &mut DbConnection) {
        conn.batch_execute("PRAGMA foreign_keys = OFF").unwrap();
        loop {
            let version = conn.revert_last_migration(crate::MIGRATIONS).unwrap();
            if version.to_string() == MEMBER_PROJECT_ROLE_MIGRATION {
                break;
            }
        }
        conn.batch_execute("PRAGMA foreign_keys = ON").unwrap();
    }

    /// Each user with a project role, and its project.
    fn project_roles(conn: &mut DbConnection) -> Vec<(String, String)> {
        schema::project_role::table
            .inner_join(schema::user::table)
            .inner_join(schema::project::table)
            .order(schema::project_role::id)
            .select((schema::user::slug, schema::project::slug))
            .load(conn)
            .unwrap()
    }

    /// Each user with an organization role, its organization, and the role.
    fn memberships(conn: &mut DbConnection) -> Vec<(String, String, String)> {
        schema::organization_role::table
            .inner_join(schema::user::table)
            .inner_join(schema::organization::table)
            .order(schema::organization_role::id)
            .select((
                schema::user::slug,
                schema::organization::slug,
                schema::organization_role::role,
            ))
            .load(conn)
            .unwrap()
    }
}
