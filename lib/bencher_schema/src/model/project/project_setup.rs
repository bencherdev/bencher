use std::{cmp::Reverse, collections::HashSet};

use bencher_github_client::{GitHubHost, GitHubRepositoryRead};
use bencher_json::{
    BranchName, DateTime, GitHubActionsIssuer, GitHubOwnerId, GitHubRepositoryId,
    GitHubRepositoryName, ProjectResourceId, RepositoryKey, RepositoryUrl, SetupAgent,
    SetupDirectory, UserUuid, project::setup::SetupLookup,
};
use bencher_rbac::{organization, project};
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, NullableExpressionMethods as _,
    OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
    result::QueryResult,
};
use dropshot::HttpError;
use serde::{Deserialize, Serialize};

use super::{
    ProjectId, QueryProject,
    ci_access::{CiGrant, OtherRepositoryHeld, QueryCiAccess, SetupRepository},
    linked_repository::{QueryLinkedRepository, REPOSITORY_BATCH},
};
use crate::{
    context::{ApiContext, DbConnection, Rbac},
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
    /// When GitHub said that the GitHub App can read the repository, while the project has no link.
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

    /// Record an approval of the project, which `other` holds if another repository than the
    /// approved one does.
    ///
    /// The setup never contradicts what holds the project: it then keeps its repository, and the
    /// approved one waits. An approval with no repository says nothing of the one that the setup
    /// has.
    pub fn approve(
        conn: &mut DbConnection,
        project_id: ProjectId,
        approval: SetupApproval,
        other: Option<ProjectHold>,
        now: DateTime,
    ) -> QueryResult<()> {
        let SetupApproval {
            repository,
            default_branch,
            directory,
            agent,
            user_id,
            grant_id,
        } = approval;
        let existing = Self::get(conn, project_id)?;
        let approved = Self {
            project_id,
            repository: None,
            repository_url: None,
            default_branch: None,
            directory: None,
            push: None,
            agent,
            user_id,
            grant_id: Some(grant_id),
            wanted: None,
            install_requested: None,
            installed: None,
            approved: now,
            modified: now,
        };
        let setup = match (repository, other) {
            (Some(repository), None) => {
                approved.for_repository(repository, default_branch, directory, existing)
            },
            (repository, other) => {
                let wanted = repository.map(|repository| {
                    StoredJson(repository.into_wanted(default_branch.clone(), directory.clone()))
                });
                if let Some(existing) = existing {
                    let Self {
                        agent,
                        user_id,
                        grant_id,
                        approved,
                        modified,
                        ..
                    } = approved;
                    Self {
                        agent,
                        user_id,
                        grant_id,
                        wanted: wanted.or(existing.wanted),
                        approved,
                        modified,
                        ..existing
                    }
                } else if let Some(ProjectHold { repository }) = other {
                    let url = repository.map(|repository| repository.url);
                    Self {
                        repository: url.as_ref().map(RepositoryUrl::key),
                        repository_url: url,
                        wanted,
                        ..approved
                    }
                } else {
                    Self {
                        default_branch,
                        directory,
                        ..approved
                    }
                }
            },
        };
        setup.replace(conn).map(drop)
    }

    /// The setup of the repository, with all that the approval says of it.
    fn for_repository(
        self,
        repository: ApprovedRepository,
        default_branch: Option<BranchName>,
        directory: Option<SetupDirectory>,
        existing: Option<Self>,
    ) -> Self {
        let ApprovedRepository {
            url,
            id: _,
            owner_id: _,
            push,
        } = repository;
        let key = Some(url.key());
        // What GitHub said of the app is of the repository
        let (install_requested, installed) = existing
            .filter(|setup| setup.repository == key)
            .map_or((None, None), |setup| {
                (setup.install_requested, setup.installed)
            });
        Self {
            repository: key,
            repository_url: Some(url),
            default_branch,
            directory,
            push,
            install_requested,
            installed,
            ..self
        }
    }

    /// Record that GitHub asked an administrator to approve the GitHub App, on a trip that `started`
    /// then. What a delivery said before the trip ends, and what one said since stays: the
    /// administrator can be faster than the user's return, and a return can come twice. The caller
    /// wraps this in a transaction.
    pub fn request_install(
        conn: &mut DbConnection,
        project_id: ProjectId,
        started: DateTime,
        now: DateTime,
    ) -> QueryResult<()> {
        let setup = Self::get(conn, project_id)?.ok_or(diesel::result::Error::NotFound)?;
        Self {
            install_requested: Some(now),
            installed: setup
                .installed
                .filter(|installed| installed.timestamp() >= started.timestamp()),
            modified: now,
            ..setup
        }
        .replace(conn)
        .map(drop)
    }

    /// Record that the project has a link, which ends the wait for the GitHub App. So an unlink
    /// starts again with the link.
    pub fn link(conn: &mut DbConnection, project_id: ProjectId, now: DateTime) -> QueryResult<()> {
        diesel::update(
            schema::project_setup::table
                .filter(schema::project_setup::project_id.eq(project_id))
                .filter(
                    schema::project_setup::install_requested
                        .is_not_null()
                        .or(schema::project_setup::installed.is_not_null()),
                ),
        )
        .set((
            schema::project_setup::install_requested.eq(None::<DateTime>),
            schema::project_setup::installed.eq(None::<DateTime>),
            schema::project_setup::modified.eq(now),
        ))
        .execute(conn)
        .map(drop)
    }

    /// Record that an installation holds the repositories, for the setup of each of them whose
    /// project has no link. A user can wait for an administrator with no request on the setup yet.
    ///
    /// It links nothing: only a person can.
    pub(super) fn install(
        conn: &mut DbConnection,
        issuer: &GitHubActionsIssuer,
        repositories: &[GitHubRepositoryId],
        now: DateTime,
    ) -> QueryResult<()> {
        for setup in Self::own_repositories(conn, issuer, repositories, now)? {
            if setup.installed.is_none()
                && QueryLinkedRepository::get(conn, setup.project_id)?.is_none()
            {
                Self {
                    installed: Some(now),
                    modified: now,
                    ..setup
                }
                .replace(conn)?;
            }
        }
        Ok(())
    }

    /// Record that no installation holds the repositories any more. A setup that waits for an
    /// administrator goes on waiting.
    pub(super) fn uninstall(
        conn: &mut DbConnection,
        issuer: &GitHubActionsIssuer,
        repositories: &[GitHubRepositoryId],
        now: DateTime,
    ) -> QueryResult<()> {
        for setup in Self::own_repositories(conn, issuer, repositories, now)? {
            if setup.installed.is_some() {
                Self {
                    installed: None,
                    modified: now,
                    ..setup
                }
                .replace(conn)?;
            }
        }
        Ok(())
    }

    /// The setups whose own repository is one of these.
    ///
    /// Only the CI access of a project knows its repository's ID, so a setup with no access is not
    /// one of them.
    fn own_repositories(
        conn: &mut DbConnection,
        issuer: &GitHubActionsIssuer,
        repositories: &[GitHubRepositoryId],
        now: DateTime,
    ) -> QueryResult<Vec<Self>> {
        let mut setups = Vec::new();
        for batch in repositories.chunks(REPOSITORY_BATCH) {
            for access in QueryCiAccess::of_repositories(conn, issuer, batch)? {
                let Some(setup) = Self::get(conn, access.project_id)? else {
                    continue;
                };
                // An access from before the approval can be of another repository
                let own = setup.own_repository(conn, issuer, now)?;
                if own.is_some_and(|own| own.id == Some(access.repository_id)) {
                    setups.push(setup);
                }
            }
        }
        Ok(setups)
    }

    /// The repository of the setup, with the ID that the project's access knows it by. Every grant
    /// for a project with a setup writes the setup too, so the two agree, but for an access that
    /// stopped before the approval.
    ///
    /// The ID of the project's link says nothing: a person can have linked another repository.
    pub fn own_repository(
        &self,
        conn: &mut DbConnection,
        issuer: &GitHubActionsIssuer,
        now: DateTime,
    ) -> QueryResult<Option<ProjectRepository>> {
        let Some(url) = self.repository_url.clone() else {
            return Ok(None);
        };
        let access = QueryCiAccess::newest(conn, self.project_id)?.filter(|access| {
            access.issuer == *issuer && (access.is_live(now) || !is_older(access, self.approved))
        });
        Ok(Some(ProjectRepository {
            url,
            id: access.map(|access| access.repository_id),
        }))
    }

    /// The setup with what it says of its repository only if that is the one that the project names:
    /// a person can have linked another one since the approval.
    pub fn for_named(
        self,
        conn: &mut DbConnection,
        issuer: &GitHubActionsIssuer,
        named: Option<&ProjectRepository>,
        now: DateTime,
    ) -> QueryResult<Self> {
        let is_named = match (self.own_repository(conn, issuer, now)?, named) {
            (Some(own), Some(named)) => own.is(named),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        Ok(if is_named {
            self
        } else {
            Self {
                default_branch: None,
                directory: None,
                push: None,
                ..self
            }
        })
    }

    /// The setups whose projects are `managed` ones that name the repository, the newest approval
    /// first. Each has the repository as its project names it.
    pub fn of_repository(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        managed: &ManagedProjects,
        repository: &ProjectRepository,
        now: DateTime,
    ) -> QueryResult<Vec<(QueryProject, ProjectRepository, Self)>> {
        let mut setups = Vec::new();
        for project in repository.mentions(conn, host, issuer, managed)? {
            if let Some(named) = repository.named_by(conn, host, issuer, project.id, now)?
                && let Some(setup) = Self::get(conn, project.id)?
            {
                setups.push((project, named, setup));
            }
        }
        setups.sort_by_key(|(_, _, setup)| Reverse(setup.approved.timestamp()));
        Ok(setups)
    }

    /// Whether this is the only setup whose project is a `managed` one that names the repository.
    /// Its own project does.
    fn is_only(
        &self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        managed: &ManagedProjects,
        repository: &ProjectRepository,
        now: DateTime,
    ) -> QueryResult<bool> {
        let mut is_managed = false;
        for project in repository.mentions(conn, host, issuer, managed)? {
            if project.id == self.project_id {
                is_managed = true;
            } else if repository
                .named_by(conn, host, issuer, project.id, now)?
                .is_some()
                && Self::get(conn, project.id)?.is_some()
            {
                return Ok(false);
            }
        }
        Ok(is_managed)
    }

    /// How `repository` stands to the project of this setup, for a reader who manages the `managed`
    /// projects.
    pub fn lookup(
        &self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        managed: &ManagedProjects,
        repository: &ProjectRepository,
        now: DateTime,
    ) -> QueryResult<SetupLookup> {
        let named = ProjectRepository::of(conn, host, issuer, self.project_id, now)?;
        if named.is_some_and(|named| named.is(repository)) {
            return Ok(
                if self.is_only(conn, host, issuer, managed, repository, now)? {
                    SetupLookup::Only
                } else {
                    SetupLookup::Several
                },
            );
        }
        if ProjectHold::get(conn, host, issuer, self.project_id, now)?.is_none() {
            return Ok(SetupLookup::Other);
        }
        let is_wanted = self
            .wanted
            .as_ref()
            .is_some_and(|StoredJson(wanted)| wanted.to_project_repository(host).is(repository));
        Ok(if is_wanted {
            SetupLookup::Wanted
        } else {
            SetupLookup::Held
        })
    }

    /// Record that a person gave a repository access in the project's Connections, which ends the
    /// wait of another one. `own` is the repository of this setup, as it was before the grant.
    ///
    /// The setup keeps what it says of a repository only if that is the one with the access, also
    /// under a new name. The name is the one of the grant: an access that a job has used keeps the
    /// old one until the next job.
    pub fn follow_grant(
        self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        own: Option<&ProjectRepository>,
        grant: &CiGrant,
        now: DateTime,
    ) -> QueryResult<()> {
        let granted = ProjectRepository::on_github(host, &grant.full_name, grant.repository_id);
        let is_granted = |repository: &ProjectRepository| {
            granted
                .as_ref()
                .is_some_and(|granted| granted.is(repository))
        };
        let is_own = own.is_some_and(is_granted);
        let wanted = self
            .wanted
            .map(|StoredJson(wanted)| wanted)
            .filter(|wanted| is_granted(&wanted.to_project_repository(host)));
        let (default_branch, directory, push) = if let Some(wanted) = wanted {
            (wanted.default_branch, wanted.directory, wanted.push)
        } else if is_own {
            (self.default_branch, self.directory, self.push)
        } else {
            (None, None, None)
        };
        let url = granted.map(|granted| granted.url);
        Self {
            repository: url.as_ref().map(RepositoryUrl::key),
            repository_url: url,
            default_branch,
            directory,
            push,
            wanted: None,
            install_requested: self.install_requested.filter(|_| is_own),
            installed: self.installed.filter(|_| is_own),
            modified: now,
            ..self
        }
        .replace(conn)
        .map(drop)
    }
}

/// What a person approved for a project, and the sign-in that the approval made.
#[derive(Debug, Clone)]
pub struct SetupApproval {
    /// None for a checkout with no remote.
    pub repository: Option<ApprovedRepository>,
    pub default_branch: Option<BranchName>,
    pub directory: Option<SetupDirectory>,
    pub agent: Option<SetupAgent>,
    pub user_id: UserId,
    pub grant_id: OAuthGrantId,
}

/// The repository that a person approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedRepository {
    pub url: RepositoryUrl,
    /// Both IDs on the server's one GitHub, if anyone knows them.
    pub id: Option<GitHubRepositoryId>,
    pub owner_id: Option<GitHubOwnerId>,
    pub push: Option<bool>,
}

impl ApprovedRepository {
    pub fn to_project_repository(&self) -> ProjectRepository {
        ProjectRepository {
            url: self.url.clone(),
            id: self.id,
        }
    }

    fn into_wanted(
        self,
        default_branch: Option<BranchName>,
        directory: Option<SetupDirectory>,
    ) -> SetupWanted {
        let Self {
            url,
            id,
            owner_id,
            push,
        } = self;
        SetupWanted {
            repository: url,
            repository_id: id,
            owner_id,
            default_branch,
            directory,
            push,
        }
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

impl SetupWanted {
    /// Its IDs count only on the server's GitHub, which may be another one by now.
    fn to_project_repository(&self, host: &GitHubHost) -> ProjectRepository {
        ProjectRepository {
            url: self.repository.clone(),
            id: self
                .repository_id
                .filter(|_| github_name(host, &self.repository).is_some()),
        }
    }

    /// Both of its IDs, if it is the repository with this name on the server's GitHub.
    pub fn ids(
        &self,
        host: &GitHubHost,
        name: &GitHubRepositoryName,
    ) -> Option<(GitHubRepositoryId, GitHubOwnerId)> {
        github_name(host, &self.repository)
            .is_some_and(|wanted| wanted.names_same(name))
            .then(|| self.repository_id.zip(self.owner_id))
            .flatten()
    }
}

/// What holds a project: its live CI access, or else its link, in any status. Only the project's
/// Connections change which repository that is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectHold {
    /// None for one of another GitHub, which this server does not know.
    repository: Option<ProjectRepository>,
}

impl ProjectHold {
    pub fn get(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        let newest = QueryCiAccess::newest(conn, project_id)?;
        Self::by(conn, host, issuer, project_id, newest.as_ref(), now)
    }

    /// [`Self::get`], for a caller that has read the project's `newest` access.
    fn by(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        newest: Option<&QueryCiAccess>,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        if let Some(access) = newest.filter(|access| access.is_live(now)) {
            return Ok(Some(Self {
                repository: ProjectRepository::of_access(host, issuer, access),
            }));
        }
        let link = QueryLinkedRepository::get(conn, project_id)?;
        Ok(link.map(|link| Self {
            repository: ProjectRepository::on_github(host, &link.full_name, link.repository_id),
        }))
    }

    /// The hold that a refused grant names.
    pub fn from_refusal(host: &GitHubHost, held: &OtherRepositoryHeld) -> Self {
        Self {
            repository: github_url(host, &held.full_name)
                .map(|url| ProjectRepository { url, id: None }),
        }
    }

    pub fn is_by(&self, repository: &ProjectRepository) -> bool {
        self.repository
            .as_ref()
            .is_some_and(|holder| holder.is(repository))
    }
}

/// Whether the access stopped before `approved`, so a person has approved a repository after it.
fn is_older(access: &QueryCiAccess, approved: DateTime) -> bool {
    access
        .stop()
        .is_none_or(|stop| stop.timestamp() < approved.timestamp())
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
        let newest = QueryCiAccess::newest(conn, project_id)?;
        let hold = ProjectHold::by(conn, host, issuer, project_id, newest.as_ref(), now)?;
        if let Some(ProjectHold { repository }) = hold {
            return Ok(repository);
        }
        let setup = QueryProjectSetup::get(conn, project_id)?;
        let stopped = newest.filter(|access| {
            setup
                .as_ref()
                .is_none_or(|setup| !is_older(access, setup.approved))
        });
        Ok(if let Some(access) = stopped {
            Self::of_access(host, issuer, &access)
        } else {
            setup
                .and_then(|setup| setup.repository_url)
                .map(|url| Self { url, id: None })
        })
    }

    /// The repository of an access, unless it is one of another GitHub.
    fn of_access(
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        access: &QueryCiAccess,
    ) -> Option<Self> {
        (access.issuer == *issuer)
            .then(|| Self::on_github(host, &access.full_name, access.repository_id))
            .flatten()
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

    /// The repository as the CI access of a project knows it, if it is on the server's one GitHub.
    pub fn to_setup_repository(&self, host: &GitHubHost) -> Option<SetupRepository> {
        github_name(host, &self.url).map(|name| SetupRepository { id: self.id, name })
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
        let mut named = Vec::new();
        for project in self.mentions(conn, host, issuer, managed)? {
            if self
                .named_by(conn, host, issuer, project.id, now)?
                .is_some()
            {
                named.push(project);
            }
        }
        Ok(named)
    }

    /// This repository as the project names it, if the project does. Only one of the two may have
    /// the ID, or the name that the repository has now.
    fn named_by(
        &self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        let named = Self::of(conn, host, issuer, project_id, now)?;
        Ok(named.filter(|named| named.is(self)))
    }

    /// The projects of `managed` with a row that mentions this repository, by their names. It is not
    /// always the one that decides which repository a project names.
    fn mentions(
        &self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        managed: &ManagedProjects,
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
        let mut mentions = schema::project::table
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
        // mentions the repository.
        mentions.retain(|project| managed.has(project));
        Ok(mentions)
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

/// What GitHub shows to anyone at the name. A failure tells no more than a repository that GitHub
/// does not show.
///
/// GitHub limits the reads of the whole server, and the reader chooses the names, so each read is
/// charged to them first. Their limit is the only error.
pub async fn read_repository(
    context: &ApiContext,
    reader: UserUuid,
    name: &GitHubRepositoryName,
    now: DateTime,
) -> Result<Option<GitHubRepositoryRead>, HttpError> {
    let github = &context.github_actions;
    let asker = reader.into();
    if github.failed_repository(now, asker, name) {
        return Ok(None);
    }
    if !github.holds_repository(now, asker, name) {
        context.rate_limiting.repository_read(reader)?;
    }
    let read = github.read_repository(now, asker, name).await;
    Ok(read.ok().flatten())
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
