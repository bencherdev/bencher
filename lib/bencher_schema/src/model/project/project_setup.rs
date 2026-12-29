use std::collections::HashSet;

use bencher_github_client::GitHubHost;
use bencher_json::{
    BranchName, DateTime, GitHubActionsIssuer, GitHubOwnerId, GitHubRepositoryId,
    GitHubRepositoryName, ProjectResourceId, RepositoryKey, RepositoryUrl, SetupAgent,
    SetupDirectory,
};
use bencher_rbac::{organization, project};
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, NullableExpressionMethods as _,
    OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
    result::QueryResult,
};
use serde::{Deserialize, Serialize};

use super::{
    ProjectId, QueryProject, ci_access::QueryCiAccess, linked_repository::QueryLinkedRepository,
};
use crate::{
    context::{DbConnection, Rbac},
    macros::sql::lower,
    model::{
        organization::OrganizationId,
        stored_json::StoredJson,
        user::{UserId, auth::AuthUser, oauth::OAuthGrantId},
    },
    schema::{self, project_setup as project_setup_table},
};

/// The setup of a project, as its newest approval left it.
#[derive(
    Debug, Clone, PartialEq, Eq, diesel::Queryable, diesel::Selectable, diesel::Insertable,
)]
#[diesel(table_name = project_setup_table)]
pub struct QueryProjectSetup {
    pub project_id: ProjectId,
    pub repository: Option<RepositoryKey>,
    pub repository_url: Option<RepositoryUrl>,
    pub default_branch: Option<BranchName>,
    pub directory: Option<SetupDirectory>,
    /// Whether the user can push to the repository, which nobody checked, or `None` if nobody
    /// knows.
    pub push: Option<bool>,
    pub agent: Option<SetupAgent>,
    /// Who approved the setup.
    pub user_id: UserId,
    /// The sign-in that the approval made.
    pub grant_id: Option<OAuthGrantId>,
    /// The repository of the newest approval, if another one held the project.
    pub wanted: Option<StoredJson<SetupWanted>>,
    /// When GitHub said that an administrator must approve the GitHub App.
    pub install_requested: Option<DateTime>,
    /// When GitHub said, after that, that the GitHub App can read the repository.
    pub installed: Option<DateTime>,
    pub approved: DateTime,
    pub modified: DateTime,
}

impl QueryProjectSetup {
    pub fn get(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<Option<Self>> {
        schema::project_setup::table
            .filter(schema::project_setup::project_id.eq(project_id))
            .select(Self::as_select())
            .first(conn)
            .optional()
    }

    /// Set up the project, in place of any setup it had.
    pub fn replace(&self, conn: &mut DbConnection) -> QueryResult<usize> {
        diesel::replace_into(schema::project_setup::table)
            .values(self)
            .execute(conn)
    }
}

/// What an approval said of its repository while another one held the project. Nobody checked any
/// of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupWanted {
    pub repository: RepositoryUrl,
    pub repository_id: Option<GitHubRepositoryId>,
    pub owner_id: Option<GitHubOwnerId>,
    pub default_branch: Option<BranchName>,
    pub directory: Option<SetupDirectory>,
    pub push: Option<bool>,
}

/// A repository, as a project names it or as a caller knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRepository {
    pub url: RepositoryUrl,
    /// Its ID on the server's one GitHub. None for one on another host, and when nobody knows it.
    pub id: Option<GitHubRepositoryId>,
}

impl ProjectRepository {
    /// The repository that the project names: that of its live CI access, or else of its link, or
    /// else of the access that stopped last, or else of its setup.
    ///
    /// An access that stopped before the setup was approved says nothing, since the person has
    /// approved a repository after it. An access of another GitHub names a repository that this
    /// server does not know, so there is none.
    pub fn of(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        let of_access = |access: QueryCiAccess| {
            (access.issuer == *issuer)
                .then(|| Self::on_github(host, &access.full_name, access.repository_id))
                .flatten()
        };
        let (live, stopped) = match QueryCiAccess::newest(conn, project_id)? {
            Some(access) if access.is_live(now) => (Some(access), None),
            newest => (None, newest),
        };
        if let Some(access) = live {
            return Ok(of_access(access));
        }
        if let Some(link) = QueryLinkedRepository::get(conn, project_id)? {
            return Ok(Self::on_github(host, &link.full_name, link.repository_id));
        }
        let setup = QueryProjectSetup::get(conn, project_id)?;
        let stopped = stopped.filter(|access| {
            setup.as_ref().is_none_or(|setup| {
                access
                    .stop()
                    .is_some_and(|stop| stop.timestamp() >= setup.approved.timestamp())
            })
        });
        Ok(if let Some(access) = stopped {
            of_access(access)
        } else {
            setup
                .and_then(|setup| setup.repository_url)
                .map(|url| Self { url, id: None })
        })
    }

    fn on_github(
        host: &GitHubHost,
        full_name: &GitHubRepositoryName,
        id: GitHubRepositoryId,
    ) -> Option<Self> {
        github_url(host, full_name).map(|url| Self { url, id: Some(id) })
    }

    /// Whether both are 1 repository. A rename keeps the ID, and a new repository can take the old
    /// name, so 2 IDs decide whatever the names are.
    pub fn is(&self, other: &Self) -> bool {
        self.id.zip(other.id).map_or_else(
            || self.url.key() == other.url.key(),
            |(id, other)| id == other,
        )
    }

    /// The projects of `managed` that name this repository, by their names.
    pub fn projects(
        &self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        managed: &ManagedProjects,
        now: DateTime,
    ) -> QueryResult<Vec<QueryProject>> {
        // The name counts only while the ID is not known.
        let name = self
            .id
            .is_none()
            .then(|| github_name(host, &self.url))
            .flatten()
            .map(|name| name.to_string().to_ascii_lowercase());
        let by_access = schema::ci_access::table
            .filter(schema::ci_access::issuer.eq(issuer))
            .filter(
                schema::ci_access::repository_id
                    .nullable()
                    .eq(self.id)
                    .or(lower(schema::ci_access::full_name).nullable().eq(&name)),
            )
            .select(schema::ci_access::project_id);
        let by_link = schema::linked_repository::table
            .filter(
                schema::linked_repository::repository_id
                    .nullable()
                    .eq(self.id)
                    .or(lower(schema::linked_repository::full_name)
                        .nullable()
                        .eq(&name)),
            )
            .select(schema::linked_repository::project_id);
        let by_setup = schema::project_setup::table
            .filter(schema::project_setup::repository.eq(self.url.key()))
            .select(schema::project_setup::project_id);
        let mentions = schema::project::table
            .filter(schema::project::deleted.is_null())
            .filter(
                schema::project::id
                    .eq_any(by_access)
                    .or(schema::project::id.eq_any(by_link))
                    .or(schema::project::id.eq_any(by_setup)),
            )
            .order((schema::project::name, schema::project::id))
            .load::<QueryProject>(conn)?;

        // Not in the query, whose time would then tell the reader that somebody else's project
        // mentions the repository. A row that mentions it is not always the one that decides.
        let mut named = Vec::new();
        for project in mentions {
            if managed.has(&project)
                && Self::of(conn, host, issuer, project.id, now)?
                    .is_some_and(|repository| repository.is(self))
            {
                named.push(project);
            }
        }
        Ok(named)
    }
}

/// The projects that a reader can manage by a role of their own: every one of the organizations that
/// they manage, and those that they maintain.
///
/// A server admin manages every project by that right alone, so theirs are made from the reader
/// without it.
#[derive(Debug)]
pub struct ManagedProjects {
    organizations: HashSet<OrganizationId>,
    projects: HashSet<ProjectId>,
}

impl ManagedProjects {
    pub fn new(rbac: &Rbac, reader: &AuthUser) -> Self {
        Self {
            organizations: reader
                .organizations(rbac, organization::Permission::Manage)
                .into_iter()
                .collect(),
            projects: reader
                .projects(rbac, project::Permission::Manage)
                .into_iter()
                .collect(),
        }
    }

    /// The project, if it is one of these. One that is not costs no more to look up than one that
    /// does not exist, so the time of the answer does not tell them apart.
    pub fn find(
        &self,
        conn: &mut DbConnection,
        project: &ProjectResourceId,
    ) -> QueryResult<Option<QueryProject>> {
        let found = schema::project::table
            .filter(QueryProject::eq_resource_id(project))
            .filter(schema::project::deleted.is_null())
            .first::<QueryProject>(conn)
            .optional()?;
        Ok(found.filter(|project| self.has(project)))
    }

    fn has(&self, project: &QueryProject) -> bool {
        self.organizations.contains(&project.organization_id) || self.projects.contains(&project.id)
    }
}

/// The name of the repository, if it is on the server's one GitHub.
pub fn github_name(host: &GitHubHost, repository: &RepositoryUrl) -> Option<GitHubRepositoryName> {
    host.repository_name(&repository.to_string().parse().ok()?)
}

/// The repository with this name on the server's one GitHub.
pub fn github_url(host: &GitHubHost, name: &GitHubRepositoryName) -> Option<RepositoryUrl> {
    RepositoryUrl::from_remote(host.repository(name).as_str())
}

#[cfg(test)]
mod tests {
    use bencher_github_client::GitHubHost;
    use bencher_json::{
        DateTime, GitHubActionsIssuer, GitHubRepositoryId, GitHubRepositoryName, RepositoryUrl,
        project::{
            ci::CiAccessEnd,
            github::{LinkedRepositoryReason, LinkedRepositoryStatus},
        },
    };
    use bencher_rbac::init_rbac;
    use chrono::TimeDelta;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SqliteConnection};
    use pretty_assertions::assert_eq;

    use super::{ManagedProjects, ProjectRepository, QueryProjectSetup, SetupWanted};
    use crate::{
        macros::sql::last_insert_rowid,
        model::{
            project::{
                ProjectId,
                ci_access::{CiAccessId, CiGrant, InsertCiAccess},
                linked_repository::QueryLinkedRepository,
            },
            stored_json::StoredJson,
            user::{QueryUser, UserId, auth::AuthUser, oauth::OAuthGrantId},
        },
        schema,
        test_util::{create_base_entities, create_user, setup_test_db},
    };

    /// A setup that says as little as one can.
    fn least(project_id: ProjectId, user_id: UserId) -> QueryProjectSetup {
        QueryProjectSetup {
            project_id,
            repository: None,
            repository_url: None,
            default_branch: None,
            directory: None,
            push: None,
            agent: None,
            user_id,
            grant_id: None,
            wanted: None,
            install_requested: None,
            installed: None,
            approved: DateTime::TEST,
            modified: DateTime::TEST,
        }
    }

    fn create_grant(conn: &mut SqliteConnection, user_id: UserId) -> OAuthGrantId {
        diesel::insert_into(schema::oauth_grant::table)
            .values((
                schema::oauth_grant::uuid.eq("00000000-0000-0000-0000-000000000004"),
                schema::oauth_grant::user_id.eq(user_id),
                schema::oauth_grant::client_id.eq("bencher_cli"),
                schema::oauth_grant::client_name.eq("Bencher CLI"),
                schema::oauth_grant::scope.eq("user"),
                schema::oauth_grant::resource.eq("http://localhost:6610"),
                schema::oauth_grant::created.eq(DateTime::TEST),
                schema::oauth_grant::modified.eq(DateTime::TEST),
                schema::oauth_grant::expiration.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        schema::oauth_grant::table
            .select(schema::oauth_grant::id)
            .first(conn)
            .unwrap()
    }

    #[test]
    fn a_setup_reads_back_the_repository_that_waits() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let least = least(project_id, user_id);
        let unknown = SetupWanted {
            repository: "https://git.example.com/acme/widgets".parse().unwrap(),
            repository_id: None,
            owner_id: None,
            default_branch: None,
            directory: None,
            push: None,
        };
        let known = SetupWanted {
            repository: "https://github.com/acme/widgets".parse().unwrap(),
            repository_id: Some(1.try_into().unwrap()),
            owner_id: Some(2.try_into().unwrap()),
            default_branch: Some("main".parse().unwrap()),
            directory: Some("services/gateway".parse().unwrap()),
            push: Some(false),
        };

        for wanted in [None, Some(unknown), Some(known)] {
            let written = QueryProjectSetup {
                wanted: wanted.map(StoredJson),
                ..least.clone()
            };
            written.replace(&mut conn).unwrap();
            assert_eq!(
                QueryProjectSetup::get(&mut conn, project_id).unwrap(),
                Some(written)
            );
        }
    }

    #[test]
    fn a_setup_outlives_its_sign_in_and_goes_with_its_project() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let least = least(project_id, user_id);
        QueryProjectSetup {
            grant_id: Some(create_grant(&mut conn, user_id)),
            ..least.clone()
        }
        .replace(&mut conn)
        .unwrap();

        diesel::delete(schema::oauth_grant::table)
            .execute(&mut conn)
            .unwrap();
        assert_eq!(
            QueryProjectSetup::get(&mut conn, project_id).unwrap(),
            Some(least)
        );

        diesel::delete(schema::project::table.filter(schema::project::id.eq(project_id)))
            .execute(&mut conn)
            .unwrap();
        assert_eq!(QueryProjectSetup::get(&mut conn, project_id).unwrap(), None);
    }

    const GITHUB: &str = "https://token.actions.githubusercontent.com";
    const OTHER_GITHUB: &str = "https://github.example.com/_services/token";
    /// When the person approved the setup, long after the accesses began.
    const APPROVED: DateTime = DateTime::TEST;

    fn days(days: i64) -> DateTime {
        APPROVED + TimeDelta::days(days)
    }

    fn just_before(time: DateTime) -> DateTime {
        time - TimeDelta::seconds(1)
    }

    /// An access of `acme/access`, whose ID is 1.
    #[derive(Clone, Copy)]
    struct Access {
        issuer: &'static str,
        created: DateTime,
        last_used: Option<DateTime>,
        ended: Option<DateTime>,
    }

    impl Access {
        const USED: Self = Self {
            issuer: GITHUB,
            created: APPROVED,
            last_used: Some(APPROVED),
            ended: None,
        };

        fn ended(ended: DateTime) -> Self {
            Self {
                ended: Some(ended),
                ..Self::USED
            }
        }

        fn unused(created: DateTime) -> Self {
            Self {
                created,
                last_used: None,
                ..Self::USED
            }
        }

        fn insert(self, conn: &mut SqliteConnection, project_id: ProjectId, user_id: UserId) {
            let Self {
                issuer,
                created,
                last_used,
                ended,
            } = self;
            let grant = CiGrant {
                user_id,
                issuer: issuer.parse().unwrap(),
                repository_id: id(1),
                owner_id: 9.try_into().unwrap(),
                full_name: name("acme/access"),
            };
            diesel::insert_into(schema::ci_access::table)
                .values(InsertCiAccess::new(project_id, grant, None, created))
                .execute(conn)
                .unwrap();
            let access: CiAccessId = diesel::select(last_insert_rowid())
                .get_result(conn)
                .unwrap();
            diesel::update(schema::ci_access::table.find(access))
                .set((
                    schema::ci_access::last_used.eq(last_used),
                    schema::ci_access::ended.eq(ended),
                    schema::ci_access::end_reason.eq(ended.map(|_| CiAccessEnd::Removed)),
                ))
                .execute(conn)
                .unwrap();
        }
    }

    fn id(id: u64) -> GitHubRepositoryId {
        id.try_into().unwrap()
    }

    fn name(name: &str) -> GitHubRepositoryName {
        name.parse().unwrap()
    }

    fn url(url: &str) -> RepositoryUrl {
        url.parse().unwrap()
    }

    fn repository(repository: &str, repository_id: Option<u64>) -> ProjectRepository {
        ProjectRepository {
            url: url(repository),
            id: repository_id.map(id),
        }
    }

    fn issuer(issuer: &str) -> GitHubActionsIssuer {
        issuer.parse().unwrap()
    }

    /// A setup of `acme/setup`.
    fn approved(project_id: ProjectId, user_id: UserId) -> QueryProjectSetup {
        let repository = url("https://github.com/acme/setup");
        QueryProjectSetup {
            repository: Some(repository.key()),
            repository_url: Some(repository),
            ..least(project_id, user_id)
        }
    }

    /// A link to `acme/link`, whose ID is 2, as an uninstall of the app leaves it.
    fn dead_link(project_id: ProjectId, user_id: UserId) -> QueryLinkedRepository {
        QueryLinkedRepository {
            status: LinkedRepositoryStatus::Disconnected,
            reason: Some(LinkedRepositoryReason::Uninstalled),
            ..QueryLinkedRepository::connected(
                project_id,
                2048.try_into().unwrap(),
                id(2),
                name("acme/link"),
                user_id,
                APPROVED,
            )
        }
    }

    /// The repository that a project with these rows names, 2 days after the approval.
    fn named(access: Option<Access>, has_link: bool, has_setup: bool) -> Option<ProjectRepository> {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        if let Some(access) = access {
            access.insert(&mut conn, project_id, user_id);
        }
        if has_link {
            dead_link(project_id, user_id).replace(&mut conn).unwrap();
        }
        if has_setup {
            approved(project_id, user_id).replace(&mut conn).unwrap();
        }
        ProjectRepository::of(
            &mut conn,
            &GitHubHost::default(),
            &issuer(GITHUB),
            project_id,
            days(2),
        )
        .unwrap()
    }

    // Kills each source that comes before its turn, an access that ended before the approval and
    // still speaks for the project, and one of another GitHub that is read as one of this GitHub.
    #[test]
    fn a_project_names_the_repository_that_holds_it_or_that_a_person_approved_last() {
        let by_access = Some(repository("https://github.com/acme/access", Some(1)));
        let by_link = Some(repository("https://github.com/acme/link", Some(2)));
        let by_setup = Some(repository("https://github.com/acme/setup", None));
        let elsewhere = Access {
            issuer: OTHER_GITHUB,
            ..Access::USED
        };
        let unused_before = Access::unused(just_before(days(-7)));
        for (case, access, has_link, has_setup, expected) in [
            ("nothing", None, false, false, &None),
            ("a setup", None, false, true, &by_setup),
            ("a link", None, true, true, &by_link),
            ("a live access", Some(Access::USED), true, true, &by_access),
            (
                "an ended one",
                Some(Access::ended(days(1))),
                true,
                true,
                &by_link,
            ),
            (
                "no link",
                Some(Access::ended(days(1))),
                false,
                true,
                &by_access,
            ),
            (
                "at once",
                Some(Access::ended(APPROVED)),
                false,
                true,
                &by_access,
            ),
            (
                "an access from before",
                Some(Access::ended(just_before(APPROVED))),
                false,
                true,
                &by_setup,
            ),
            (
                "the same with no setup",
                Some(Access::ended(just_before(APPROVED))),
                false,
                false,
                &by_access,
            ),
            (
                "an unused access that ran out at the approval",
                Some(Access::unused(days(-7))),
                false,
                true,
                &by_access,
            ),
            (
                "one from before",
                Some(unused_before),
                false,
                true,
                &by_setup,
            ),
            (
                "the same, removed after the approval",
                Some(Access {
                    ended: Some(days(1)),
                    ..unused_before
                }),
                false,
                true,
                &by_setup,
            ),
            ("a live one elsewhere", Some(elsewhere), true, true, &None),
            (
                "an ended one elsewhere",
                Some(Access {
                    ended: Some(days(1)),
                    ..elsewhere
                }),
                false,
                true,
                &None,
            ),
        ] {
            assert_eq!(&named(access, has_link, has_setup), expected, "{case}");
        }
    }

    // Kills a setup of a checkout with no remote that names a repository.
    #[test]
    fn a_setup_with_no_repository_names_none() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        least(project_id, user_id).replace(&mut conn).unwrap();
        let named = ProjectRepository::of(
            &mut conn,
            &GitHubHost::default(),
            &issuer(GITHUB),
            project_id,
            APPROVED,
        );
        assert_eq!(named.unwrap(), None);
    }

    // Kills a renamed repository that is not found by its ID, a new repository with the old name
    // that is, a row found although another one decides, and a project of somebody else, or a deleted
    // one.
    #[test]
    fn a_repository_finds_its_projects_by_its_id_first() {
        const SETUP: &str = "https://github.com/Acme/Setup";

        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let entities = create_base_entities(&mut conn);
        let project_id = entities.project_id;
        approved(project_id, user_id).replace(&mut conn).unwrap();
        let rbac = init_rbac().unwrap().into();
        let found = |conn: &mut SqliteConnection, url: &str, repository_id: Option<u64>| {
            let query_user = schema::user::table
                .filter(schema::user::id.eq(user_id))
                .first::<QueryUser>(conn)
                .unwrap();
            let reader = AuthUser::load(conn, query_user).unwrap();
            let projects = repository(url, repository_id)
                .projects(
                    conn,
                    &GitHubHost::default(),
                    &issuer(GITHUB),
                    &ManagedProjects::new(&rbac, &reader),
                    days(2),
                )
                .unwrap();
            projects
                .into_iter()
                .map(|project| project.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(found(&mut conn, SETUP, None), [], "somebody else's");

        diesel::insert_into(schema::organization_role::table)
            .values((
                schema::organization_role::user_id.eq(user_id),
                schema::organization_role::organization_id.eq(entities.organization_id),
                schema::organization_role::role.eq("leader"),
                schema::organization_role::created.eq(DateTime::TEST),
                schema::organization_role::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .unwrap();
        // The setup has no ID, so its name decides
        assert_eq!(found(&mut conn, SETUP, None), [project_id]);
        assert_eq!(found(&mut conn, SETUP, Some(7)), [project_id]);
        assert_eq!(found(&mut conn, "https://github.com/acme/other", None), []);

        for (repository, repository_id) in [
            ("https://github.com/acme/link", 2),
            ("https://github.com/acme/access", 1),
        ] {
            if repository_id == 2 {
                dead_link(project_id, user_id).replace(&mut conn).unwrap();
            } else {
                Access::USED.insert(&mut conn, project_id, user_id);
            }
            let renamed = "https://github.com/acme/renamed";
            for (caller, caller_id, is_found) in [
                (repository, None, true),
                (&*repository.replace("acme", "ACME"), None, true),
                (repository, Some(repository_id), true),
                (renamed, Some(repository_id), true),
                (renamed, None, false),
                // A new repository with the name of this one
                (repository, Some(7), false),
                // The same path on another host
                (
                    &*repository.replace("github.com", "git.example.com"),
                    None,
                    false,
                ),
            ] {
                assert_eq!(
                    found(&mut conn, caller, caller_id),
                    if is_found {
                        vec![project_id]
                    } else {
                        Vec::new()
                    },
                    "{caller} {caller_id:?}"
                );
            }
            // The setup's row still has this name, and does not decide
            assert_eq!(found(&mut conn, SETUP, None), [], "{repository}");
        }

        diesel::update(schema::project::table)
            .set(schema::project::deleted.eq(Some(DateTime::TEST)))
            .execute(&mut conn)
            .unwrap();
        for (repository, repository_id) in [
            ("https://github.com/acme/link", 2),
            ("https://github.com/acme/access", 1),
        ] {
            assert_eq!(found(&mut conn, repository, Some(repository_id)), []);
        }
    }
}
