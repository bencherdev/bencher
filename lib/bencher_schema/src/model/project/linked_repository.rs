use bencher_github_client::{GitHubHost, GitHubInstallationChange};
use bencher_json::{
    DateTime, GitHubInstallationId, GitHubRepositoryId, GitHubRepositoryName,
    project::{
        ci::CiAccessEnd,
        github::{JsonLinkedRepository, LinkedRepositoryReason, LinkedRepositoryStatus},
    },
};
use diesel::{
    Connection as _, ExpressionMethods as _, OptionalExtension as _, QueryDsl as _,
    RunQueryDsl as _, SelectableHelper as _, dsl::Eq, result::QueryResult,
};
use dropshot::HttpError;

use super::{ProjectId, ci_access::QueryCiAccess, project_setup::QueryProjectSetup};
use crate::{
    context::DbConnection,
    model::user::{QueryUser, UserId},
    schema::{self, linked_repository as linked_repository_table},
};

/// A delivery can name every repository an organization has, so each write binds at most this
/// many, well under SQLite's limit on bound parameters.
pub(super) const REPOSITORY_BATCH: usize = 1024;

/// A project's one GitHub repository, which Bencher posts a detached run's check and comment to.
#[derive(Debug, Clone, diesel::Queryable, diesel::Selectable, diesel::Insertable)]
#[diesel(table_name = linked_repository_table)]
pub struct QueryLinkedRepository {
    pub project_id: ProjectId,
    pub installation_id: GitHubInstallationId,
    pub repository_id: GitHubRepositoryId,
    pub full_name: GitHubRepositoryName,
    pub status: LinkedRepositoryStatus,
    pub reason: Option<LinkedRepositoryReason>,
    pub user_id: UserId,
    pub linked: DateTime,
}

impl QueryLinkedRepository {
    /// A connected link that `user` made to the repository just now.
    pub fn connected(
        project_id: ProjectId,
        installation_id: GitHubInstallationId,
        repository_id: GitHubRepositoryId,
        full_name: GitHubRepositoryName,
        user_id: UserId,
        now: DateTime,
    ) -> Self {
        Self {
            project_id,
            installation_id,
            repository_id,
            full_name,
            status: LinkedRepositoryStatus::Connected,
            reason: None,
            user_id,
            linked: now,
        }
    }

    pub fn get(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<Option<Self>> {
        schema::linked_repository::table
            .filter(schema::linked_repository::project_id.eq(project_id))
            .select(Self::as_select())
            .first(conn)
            .optional()
    }

    /// The project's link, if it is connected and so can mint an installation token.
    pub fn get_connected(
        conn: &mut DbConnection,
        project_id: ProjectId,
    ) -> QueryResult<Option<Self>> {
        schema::linked_repository::table
            .filter(schema::linked_repository::project_id.eq(project_id))
            .filter(schema::linked_repository::status.eq(LinkedRepositoryStatus::Connected))
            .select(Self::as_select())
            .first(conn)
            .optional()
    }

    /// Every project with a connected link.
    pub fn connected_projects(conn: &mut DbConnection) -> QueryResult<Vec<ProjectId>> {
        schema::linked_repository::table
            .filter(schema::linked_repository::status.eq(LinkedRepositoryStatus::Connected))
            .order(schema::linked_repository::project_id)
            .select(schema::linked_repository::project_id)
            .load(conn)
    }

    /// Every project with a connected link through the installation.
    pub fn connected_in(
        conn: &mut DbConnection,
        installation: GitHubInstallationId,
    ) -> QueryResult<Vec<ProjectId>> {
        schema::linked_repository::table
            .filter(schema::linked_repository::installation_id.eq(installation))
            .filter(schema::linked_repository::status.eq(LinkedRepositoryStatus::Connected))
            .order(schema::linked_repository::project_id)
            .select(schema::linked_repository::project_id)
            .load(conn)
    }

    pub fn is_connected(&self) -> bool {
        self.status == LinkedRepositoryStatus::Connected
    }

    /// Whether the link waits for a suspended GitHub App.
    pub fn is_suspended(&self) -> bool {
        self.status == LinkedRepositoryStatus::Disconnected
            && self.reason == Some(LinkedRepositoryReason::Suspended)
    }

    /// Link the project, in place of any link it had.
    pub fn replace(&self, conn: &mut DbConnection) -> QueryResult<usize> {
        diesel::replace_into(schema::linked_repository::table)
            .values(self)
            .execute(conn)
    }

    /// Unlink the project, whose CI access goes on with no proof. The caller wraps this in a
    /// transaction.
    pub fn delete(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<usize> {
        QueryCiAccess::disprove(conn, project_id)?;
        diesel::delete(
            schema::linked_repository::table
                .filter(schema::linked_repository::project_id.eq(project_id)),
        )
        .execute(conn)
    }

    /// Keep the repository's current full name, which a mint for this link returned, also for the
    /// project's setup. A link replaced since is left alone. Both writes are 1 transaction, so another
    /// process with the database is waited for once.
    pub fn write_full_name(
        &self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        full_name: &GitHubRepositoryName,
    ) -> QueryResult<bool> {
        conn.transaction(|conn| {
            let updated = diesel::update(
                schema::linked_repository::table
                    .filter(schema::linked_repository::project_id.eq(self.project_id))
                    .filter(schema::linked_repository::installation_id.eq(self.installation_id))
                    .filter(schema::linked_repository::repository_id.eq(self.repository_id)),
            )
            .set(schema::linked_repository::full_name.eq(full_name))
            .execute(conn)?;
            QueryProjectSetup::name(conn, host, self.project_id, self.repository_id, full_name);
            Ok(updated > 0)
        })
    }

    /// Disconnect this link for a mint that GitHub refused, and end the CI access of its
    /// repository. A link replaced or disconnected since is left alone. The caller wraps this in a
    /// transaction.
    pub fn disconnect(
        &self,
        conn: &mut DbConnection,
        reason: LinkedRepositoryReason,
        now: DateTime,
    ) -> QueryResult<bool> {
        let updated = diesel::update(
            schema::linked_repository::table
                .filter(schema::linked_repository::project_id.eq(self.project_id))
                .filter(schema::linked_repository::installation_id.eq(self.installation_id))
                .filter(schema::linked_repository::repository_id.eq(self.repository_id))
                .filter(schema::linked_repository::status.eq(LinkedRepositoryStatus::Connected)),
        )
        .set(disconnected(reason))
        .execute(conn)?;
        if updated > 0 {
            QueryCiAccess::uninstall(conn, self, now)?;
        }
        Ok(updated > 0)
    }

    /// Connect this link through the installation that holds its repository now, which a lookup
    /// after a refused mint found, and return it moved. A link replaced since is left alone.
    pub fn move_to(
        &self,
        conn: &mut DbConnection,
        installation: GitHubInstallationId,
    ) -> QueryResult<Option<Self>> {
        let moved = diesel::update(
            schema::linked_repository::table
                .filter(schema::linked_repository::project_id.eq(self.project_id))
                .filter(schema::linked_repository::installation_id.eq(self.installation_id))
                .filter(schema::linked_repository::repository_id.eq(self.repository_id)),
        )
        .set(connected(installation))
        .execute(conn)?;
        Ok((moved > 0).then(|| Self {
            installation_id: installation,
            status: LinkedRepositoryStatus::Connected,
            reason: None,
            ..self.clone()
        }))
    }

    /// Bring every link a webhook delivery names up to date, the CI access of its repository, and
    /// what each setup of it says of the app.
    /// Each write sets an end state, so a duplicate of the latest delivery changes nothing.
    pub fn apply(
        conn: &mut DbConnection,
        change: &GitHubInstallationChange,
        now: DateTime,
    ) -> QueryResult<()> {
        match change {
            GitHubInstallationChange::Uninstalled {
                installation,
                repositories,
            } => {
                end_accesses(conn, *installation, None, now)?;
                // Uninstalling ends any other reason too, so a later unsuspend reconnects nothing.
                diesel::update(
                    schema::linked_repository::table
                        .filter(schema::linked_repository::installation_id.eq(installation)),
                )
                .set(disconnected(LinkedRepositoryReason::Uninstalled))
                .execute(conn)?;
                QueryProjectSetup::uninstall(conn, repositories, now)?;
            },
            GitHubInstallationChange::Suspended {
                installation,
                repositories,
            } => {
                // A link already disconnected keeps its reason, so unsuspending does not reconnect it.
                diesel::update(
                    schema::linked_repository::table
                        .filter(schema::linked_repository::installation_id.eq(installation))
                        .filter(
                            schema::linked_repository::status.eq(LinkedRepositoryStatus::Connected),
                        ),
                )
                .set(disconnected(LinkedRepositoryReason::Suspended))
                .execute(conn)?;
                QueryProjectSetup::uninstall(conn, repositories, now)?;
            },
            GitHubInstallationChange::Unsuspended {
                installation,
                repositories,
            } => {
                // GitHub's delivery may name no repositories, so the links the suspension
                // disconnected reconnect by installation.
                diesel::update(
                    schema::linked_repository::table
                        .filter(schema::linked_repository::installation_id.eq(installation))
                        .filter(
                            schema::linked_repository::reason.eq(LinkedRepositoryReason::Suspended),
                        ),
                )
                .set(connected(*installation))
                .execute(conn)?;
                reconnect(conn, *installation, repositories, now)?;
                QueryProjectSetup::install(conn, repositories, now)?;
            },
            GitHubInstallationChange::Removed {
                installation,
                repositories,
            } => {
                end_accesses(conn, *installation, Some(repositories), now)?;
                for batch in repositories.chunks(REPOSITORY_BATCH) {
                    diesel::update(
                        schema::linked_repository::table
                            .filter(schema::linked_repository::installation_id.eq(installation))
                            .filter(schema::linked_repository::repository_id.eq_any(batch)),
                    )
                    .set(disconnected(LinkedRepositoryReason::Removed))
                    .execute(conn)?;
                }
                QueryProjectSetup::uninstall(conn, repositories, now)?;
            },
            GitHubInstallationChange::Added {
                installation,
                repositories,
            } => {
                reconnect(conn, *installation, repositories, now)?;
                QueryProjectSetup::install(conn, repositories, now)?;
            },
        }
        Ok(())
    }

    pub fn into_json(self, conn: &mut DbConnection) -> Result<JsonLinkedRepository, HttpError> {
        let Self {
            project_id: _,
            installation_id: _,
            repository_id: _,
            full_name,
            status,
            reason,
            user_id,
            linked,
        } = self;
        Ok(JsonLinkedRepository {
            full_name,
            status,
            reason,
            user: QueryUser::get(conn, user_id)?.into_pub_json(),
            linked,
        })
    }
}

/// End the CI access of each repository that the installation loses, or of every one of its
/// repositories for none. Only a link that this loss disconnects ends one, so an old delivery that
/// comes again ends no access that a person gave since.
fn end_accesses(
    conn: &mut DbConnection,
    installation: GitHubInstallationId,
    repositories: Option<&[GitHubRepositoryId]>,
    now: DateTime,
) -> QueryResult<()> {
    for (access, link) in QueryCiAccess::linked_in(conn, installation)? {
        if (link.is_connected() || link.is_suspended())
            && repositories.is_none_or(|lost| lost.contains(&link.repository_id))
        {
            access.end(conn, CiAccessEnd::Uninstalled, now)?;
        }
    }
    Ok(())
}

/// Connect every link to one of the repositories through the installation that now holds it,
/// whatever its status, since a repository is in one installation of the app at a time. A link that
/// is connected again can prove a CI access.
fn reconnect(
    conn: &mut DbConnection,
    installation: GitHubInstallationId,
    repositories: &[GitHubRepositoryId],
    now: DateTime,
) -> QueryResult<()> {
    for batch in repositories.chunks(REPOSITORY_BATCH) {
        diesel::update(
            schema::linked_repository::table
                .filter(schema::linked_repository::repository_id.eq_any(batch)),
        )
        .set(connected(installation))
        .execute(conn)?;
    }
    QueryCiAccess::prove_in(conn, installation, now)
}

fn connected(
    installation: GitHubInstallationId,
) -> (
    SetStatus,
    Eq<schema::linked_repository::installation_id, GitHubInstallationId>,
) {
    (
        (
            schema::linked_repository::status.eq(LinkedRepositoryStatus::Connected),
            schema::linked_repository::reason.eq(None),
        ),
        schema::linked_repository::installation_id.eq(installation),
    )
}

fn disconnected(reason: LinkedRepositoryReason) -> SetStatus {
    (
        schema::linked_repository::status.eq(LinkedRepositoryStatus::Disconnected),
        schema::linked_repository::reason.eq(Some(reason)),
    )
}

type SetStatus = (
    Eq<schema::linked_repository::status, LinkedRepositoryStatus>,
    Eq<schema::linked_repository::reason, Option<LinkedRepositoryReason>>,
);
