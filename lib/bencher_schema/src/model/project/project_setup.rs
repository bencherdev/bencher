use std::{cmp::Reverse, collections::HashSet};

use bencher_github_client::{GitHubActions, GitHubActionsClaims, GitHubHost, GitHubRepositoryRead};
use bencher_json::{
    BranchName, DateTime, GitHubActionsIssuer, GitHubOwnerId, GitHubRepositoryId,
    GitHubRepositoryName, ProjectResourceId, RepositoryKey, RepositoryUrl, SetupAgent,
    SetupDirectory, Url, UserUuid,
    project::{github::SetupLink, setup::SetupLookup},
};
use bencher_rbac::{organization, project};
use bencher_token::RegistryParent;
use chrono::Duration;
use diesel::{
    BoolExpressionMethods as _, Connection as _, ExpressionMethods as _, JoinOnDsl as _,
    NullableExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    SelectableHelper as _,
    dsl::{exists, not},
    result::QueryResult,
};
use dropshot::HttpError;
use serde::{Deserialize, Serialize};

use super::{
    ProjectId, QueryProject,
    branch::head_version::HeadVersionId,
    ci_access::{CiAccessId, CiGrant, GitHubRepositoryNow, QueryCiAccess, SetupRepository},
    key::{InsertProjectKey, ProjectKeyId, QueryProjectKey},
    linked_repository::{QueryLinkedRepository, REPOSITORY_BATCH},
    report::{QueryReport, ReportId},
};
use crate::{
    context::{ApiContext, DbConnection, Rbac},
    error::{ErrorCode, issue_error, touched},
    macros::sql::{last_insert_rowid, lower, lower_nullable},
    model::{
        organization::OrganizationId,
        stored_json::StoredJson,
        user::{
            UserId,
            actor::ApiActor,
            auth::{AuthCredential, AuthUser},
            oauth::OAuthGrantId,
            public::PublicUser,
        },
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
    /// The name that a person approved, as the git remotes of a checkout have it.
    pub repository: Option<RepositoryKey>,
    /// The newest name of the repository, which GitHub can have given it since.
    pub repository_url: Option<RepositoryUrl>,
    /// The repository's ID on the server's one GitHub, if anyone knows it.
    pub repository_id: Option<GitHubRepositoryId>,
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
    #[diesel(embed)]
    pub progress: SetupProgress,
    pub modified: DateTime,
}

/// How far the setup of its own repository has come. Another repository starts it again.
#[derive(
    Debug, Clone, PartialEq, Eq, diesel::Queryable, diesel::Selectable, diesel::Insertable,
)]
#[diesel(table_name = project_setup_table)]
pub struct SetupProgress {
    /// The project key that the setup made.
    pub project_key_id: Option<ProjectKeyId>,
    /// When a report first came with that key, also once the report is deleted.
    pub key_used: Option<DateTime>,
    /// The first approval of the repository, which a later one does not move.
    pub started: DateTime,
    pub last_request: Option<DateTime>,
    /// The newest request that was refused.
    pub refusal: Option<StoredJson<SetupRefusal>>,
    /// When the first run of the default branch had results.
    pub baseline: Option<DateTime>,
    /// The report of the baseline, until it is deleted.
    pub baseline_report_id: Option<ReportId>,
    /// When a pull request was first compared with the results of other reports. Those are the
    /// baseline's, or an earlier push's if the pull request keeps its branch.
    pub checked: Option<DateTime>,
    /// The report of that comparison, until it is deleted.
    pub checked_report_id: Option<ReportId>,
    pub closed: Option<DateTime>,
    /// Who closed the setup page.
    pub closed_by: Option<UserId>,
}

impl SetupProgress {
    /// A setup that starts now.
    pub fn start(now: DateTime) -> Self {
        Self {
            project_key_id: None,
            key_used: None,
            started: now,
            last_request: None,
            refusal: None,
            baseline: None,
            baseline_report_id: None,
            checked: None,
            checked_report_id: None,
            closed: None,
            closed_by: None,
        }
    }

    /// The progress after a write of the setup, which goes on if its repository `is_same` as before,
    /// and starts again if not.
    fn next(existing: Option<Self>, is_same: bool, now: DateTime) -> Self {
        existing.filter(|_| is_same).map_or_else(
            || Self::start(now),
            |existing| {
                // The refusal goes, and its time stays
                let refused = existing.refusal.map(|StoredJson(refusal)| refusal.at);
                Self {
                    last_request: [existing.last_request, refused]
                        .into_iter()
                        .flatten()
                        .max_by_key(DateTime::timestamp),
                    refusal: None,
                    ..existing
                }
            },
        )
    }

    /// The progress once a person has approved the setup again.
    fn reopened(self) -> Self {
        Self {
            closed: None,
            closed_by: None,
            ..self
        }
    }
}

/// A request for the setup that the server refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupRefusal {
    pub request: SetupRequest,
    pub code: String,
    pub at: DateTime,
    /// The name that GitHub signed for the setup's repository, if its CI access has another one.
    pub repository: Option<GitHubRepositoryName>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupRequest {
    Run,
    /// A push to the registry.
    Push,
    /// The exchange of GitHub's token for a CI token.
    Exchange,
}

impl SetupRefusal {
    /// The code of a refusal that a setup can have: one with a page in the docs, for something that the
    /// sender can change. A registry client prints a code of the image protocol itself.
    pub fn code(error: &HttpError) -> Option<&str> {
        let code = error.error_code.as_deref()?;
        (error.status_code.is_client_error() && ErrorCode::from_code(code).is_some())
            .then_some(code)
    }

    /// Whether it is newer than the last job that got a token. An older one says nothing of the
    /// repository's name, since the access has the name of that job.
    fn is_after_use(&self, access: &QueryCiAccess) -> bool {
        access
            .last_used
            .is_none_or(|last_used| last_used.timestamp() < self.at.timestamp())
    }

    /// Whether the time is over in which another refusal, which has this `code`, is not kept.
    fn is_due(&self, code: &str, now: DateTime) -> bool {
        let wait = if self.code == code {
            SAME_REFUSAL_WAIT
        } else {
            REFUSAL_WAIT
        };
        (self.at + wait).timestamp() <= now.timestamp()
    }
}

/// How long a setup keeps a refusal before another one takes its place, whatever its code is.
const REFUSAL_WAIT: Duration = Duration::seconds(10);
/// How long it keeps one before another one with the same code does.
const SAME_REFUSAL_WAIT: Duration = Duration::minutes(1);
/// How often the time of the last request is written at most.
const REQUEST_WAIT: Duration = Duration::minutes(1);

/// Who sent a request that can be of a setup. A browser, an outside app, and a request with no
/// credential never are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupSender {
    /// A person, with an API key of theirs or the Bencher CLI's sign-in.
    User(UserId),
    ProjectKey(ProjectKeyId),
    /// A job of the repository that has the CI access.
    CiAccess(CiAccessId),
}

impl SetupSender {
    pub fn of(api_actor: &ApiActor) -> Option<Self> {
        match api_actor {
            ApiActor::Public(PublicUser::Public(_)) => None,
            ApiActor::Public(PublicUser::Auth(auth_user)) => Self::of_user(auth_user),
            ApiActor::ProjectKey(project_key_actor) => {
                Some(Self::ProjectKey(project_key_actor.key_id))
            },
            ApiActor::Ci(ci_actor) => Some(Self::CiAccess(ci_actor.access_id)),
        }
    }

    pub fn of_user(auth_user: &AuthUser) -> Option<Self> {
        match auth_user.credential {
            AuthCredential::UserKey(_) | AuthCredential::CliGrant(_) => {
                Some(Self::User(auth_user.user.id))
            },
            AuthCredential::Session(_)
            | AuthCredential::ApiToken
            | AuthCredential::OAuthGrant { .. } => None,
        }
    }

    /// The credential that a registry credential was made with.
    pub fn of_parent(conn: &mut DbConnection, parent: RegistryParent) -> QueryResult<Self> {
        match parent {
            RegistryParent::CliGrant(uuid) => schema::oauth_grant::table
                .filter(schema::oauth_grant::uuid.eq(uuid))
                .select(schema::oauth_grant::user_id)
                .first(conn)
                .map(Self::User),
            RegistryParent::UserKey(uuid) => schema::user_key::table
                .filter(schema::user_key::uuid.eq(uuid))
                .select(schema::user_key::user_id)
                .first(conn)
                .map(Self::User),
            RegistryParent::ProjectKey(uuid) => schema::project_key::table
                .filter(schema::project_key::uuid.eq(uuid))
                .select(schema::project_key::id)
                .first(conn)
                .map(Self::ProjectKey),
            RegistryParent::CiAccess(uuid) => schema::ci_access::table
                .filter(schema::ci_access::uuid.eq(uuid))
                .select(schema::ci_access::id)
                .first(conn)
                .map(Self::CiAccess),
        }
    }
}

/// A request that the server refused, by what tells whose it is.
#[derive(Debug, Clone, Copy)]
pub enum Refused<'a> {
    /// A run that made no report, with the repository that its CI names.
    Run {
        sender: SetupSender,
        repository: Option<&'a Url>,
    },
    Push {
        sender: SetupSender,
    },
    /// The exchange of a job whose token GitHub signed.
    Exchange {
        job: &'a GitHubActionsClaims,
    },
}

/// What a request leaves in its project's setup.
#[derive(Debug, Clone)]
enum Trace {
    LastRequest,
    Refusal(SetupRefusal),
}

impl Trace {
    fn write(
        self,
        conn: &mut DbConnection,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<()> {
        let row =
            schema::project_setup::table.filter(schema::project_setup::project_id.eq(project_id));
        let modified = schema::project_setup::modified.eq(now);
        match self {
            Self::LastRequest => diesel::update(row)
                .set((schema::project_setup::last_request.eq(now), modified))
                .execute(conn),
            Self::Refusal(refusal) => diesel::update(row)
                .set((
                    schema::project_setup::refusal.eq(StoredJson(refusal)),
                    modified,
                ))
                .execute(conn),
        }
        .and_then(touched)
        .map(drop)
    }
}

impl QueryProjectSetup {
    pub fn get(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<Option<Self>> {
        schema::project_setup::table
            .filter(schema::project_setup::project_id.eq(project_id))
            .select(Self::as_select())
            .first(conn)
            .optional()
    }

    /// [`Self::get`], for a read that is not the setup's own. A setup that does not read, as one that a
    /// newer version wrote, is logged and is none there, so it never fails anything else of its project.
    pub fn find(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<Option<Self>> {
        Self::get(conn, project_id).or_else(|error| {
            if !matches!(error, diesel::result::Error::DeserializationError(_)) {
                return Err(error);
            }
            let _err = issue_error(
                "Failed to read a setup",
                &format!("Failed to read the setup of project ({project_id}):"),
                error,
            );
            Ok(None)
        })
    }

    /// Set up the project, in place of any setup it had.
    pub fn replace(&self, conn: &mut DbConnection) -> QueryResult<usize> {
        diesel::replace_into(schema::project_setup::table)
            .values(self)
            .execute(conn)
    }

    /// Record an approval of the project. `before` is the setup from before the first write of the
    /// approval.
    pub fn approve(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        approval: SetupApproval,
        before: Option<SetupBefore>,
        now: DateTime,
    ) -> QueryResult<()> {
        Self::approved(conn, host, issuer, project_id, approval, before, now)?
            .replace(conn)
            .map(drop)
    }

    /// The setup as an approval of the project leaves it.
    ///
    /// The setup never contradicts what holds the project: if another repository does, the setup
    /// keeps its own, and the approved one waits. An approval with no repository says nothing of the
    /// one that the setup has.
    pub(super) fn approved(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        approval: SetupApproval,
        before: Option<SetupBefore>,
        now: DateTime,
    ) -> QueryResult<Self> {
        let SetupApproval {
            repository,
            default_branch,
            directory,
            agent,
            user_id,
            grant_id,
        } = approval;
        let hold = ProjectHold::get(conn, host, issuer, project_id, now)?;
        let (repository, other) = known_by_rows(host, repository, hold, before.as_ref());
        let (existing, own) = before.map_or((None, None), |SetupBefore { setup, own, .. }| {
            (Some(setup), own)
        });
        let is_own = own
            .as_ref()
            .zip(repository.as_ref())
            .map(|(own, approved)| approved.is(own));
        let progress = existing.as_ref().map(|setup| setup.progress.clone());
        let approved = Self {
            project_id,
            repository: None,
            repository_url: None,
            repository_id: None,
            default_branch: None,
            directory: None,
            push: None,
            agent,
            user_id,
            grant_id,
            wanted: None,
            install_requested: None,
            installed: None,
            approved: now,
            // A setup with no repository, and an approval with none, name no other one
            progress: SetupProgress::next(progress, is_own.unwrap_or(true), now).reopened(),
            modified: now,
        };
        Ok(match (repository, other) {
            (Some(repository), None) => {
                // What GitHub said of the app is of the repository that did not wait
                let (install_requested, installed) = existing
                    .filter(|setup| is_own == Some(true) && setup.wanted.is_none())
                    .map_or((None, None), |setup| {
                        (setup.install_requested, setup.installed)
                    });
                Self {
                    repository: Some(repository.approved),
                    repository_url: Some(repository.url),
                    repository_id: repository.id,
                    default_branch,
                    directory,
                    push: repository.push,
                    install_requested,
                    installed,
                    ..approved
                }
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
                        progress,
                        modified,
                        ..
                    } = approved;
                    Self {
                        agent,
                        user_id,
                        grant_id,
                        wanted: wanted.or(existing.wanted),
                        approved,
                        progress,
                        modified,
                        ..existing
                    }
                } else if let Some(ProjectHold { repository }) = other {
                    let (url, id) = repository.map(|holder| (holder.url, holder.id)).unzip();
                    Self {
                        repository: url.as_ref().map(RepositoryUrl::key),
                        repository_url: url,
                        repository_id: id.flatten(),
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
        })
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

    /// Record that a person unlinks `link`, before it goes: the GitHub App held the repository of a
    /// connected link, so it can be linked again. The setup has the ID and both names itself. A link of
    /// another repository than the setup's own says nothing of the setup.
    pub fn unlink(
        conn: &mut DbConnection,
        host: &GitHubHost,
        link: &QueryLinkedRepository,
        now: DateTime,
    ) -> QueryResult<()> {
        let Some(setup) = Self::find(conn, link.project_id)? else {
            return Ok(());
        };
        let own = setup.subject(host).repository;
        let linked = own.zip(ProjectRepository::of_link(host, link));
        if !linked.is_some_and(|(own, linked)| own.is(&linked)) {
            return Ok(());
        }
        Self {
            install_requested: None,
            installed: link.is_connected().then_some(now),
            modified: now,
            ..setup
        }
        .replace(conn)
        .map(drop)
    }

    /// Give the setup the name that GitHub has now for the repository with this ID, if that is the
    /// setup's. A run that names it as the approval did stays one of the setup's own.
    pub(super) fn name(
        conn: &mut DbConnection,
        host: &GitHubHost,
        project_id: ProjectId,
        repository_id: GitHubRepositoryId,
        full_name: &GitHubRepositoryName,
    ) {
        let Some(url) = github_url(host, full_name) else {
            return;
        };
        Self::beside(conn, project_id, |conn| {
            diesel::update(
                schema::project_setup::table
                    .filter(schema::project_setup::project_id.eq(project_id))
                    .filter(schema::project_setup::repository_id.eq(repository_id))
                    .filter(schema::project_setup::repository_url.ne(&url)),
            )
            .set(schema::project_setup::repository_url.eq(&url))
            .execute(conn)
            .map(drop)
        });
    }

    /// Write to the project's setup beside something else that stands whatever becomes of the setup,
    /// as a report or a job's token. A failure is logged and takes back this write alone.
    pub fn beside<F>(conn: &mut DbConnection, project_id: ProjectId, write: F)
    where
        F: FnOnce(&mut DbConnection) -> QueryResult<()>,
    {
        if let Err(error) = conn.transaction(write) {
            let _err = issue_error(
                "Failed to write a setup",
                &format!("Failed to write the setup of project ({project_id}):"),
                error,
            );
        }
    }

    /// Give the repository its name of today in the project's rows. `pressed` is the name in a
    /// person's request that GitHub answered with this one.
    ///
    /// It gives no access: a person must approve the new owner by its name. A live access keeps the
    /// name that a person approved, which its first job must show.
    pub fn rename(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        repository: &GitHubRepositoryNow,
        pressed: Option<&GitHubRepositoryName>,
        now: DateTime,
    ) -> QueryResult<()> {
        let GitHubRepositoryNow {
            id,
            owner_id,
            full_name,
        } = repository;
        if let Some(access) = QueryCiAccess::newest(conn, project_id)?
            && access.is_of(issuer, *id)
            && !access.is_live(now)
        {
            access.write_full_name(conn, full_name)?;
        }
        if let Some(link) = QueryLinkedRepository::get(conn, project_id)?
            && link.repository_id == *id
        {
            link.write_full_name(conn, host, full_name)?;
        }

        let Some(mut setup) = Self::find(conn, project_id)? else {
            return Ok(());
        };
        let own = setup.subject(host).repository;
        let Some((own, url)) = own.zip(github_url(host, full_name)) else {
            return Ok(());
        };
        let is_renamed = own.id.map_or_else(
            || pressed.is_some_and(|pressed| own.has_name(host, pressed)),
            |own| own == *id,
        );
        if !is_renamed {
            return Ok(());
        }
        // Every press by the name that a job showed before would be refused
        if let Some(StoredJson(refusal)) = &mut setup.progress.refusal {
            refusal.repository = None;
        }
        let setup = if let Some(StoredJson(wanted)) = setup.wanted {
            Self {
                wanted: Some(StoredJson(SetupWanted {
                    repository: url,
                    repository_id: Some(*id),
                    owner_id: Some(*owner_id),
                    ..wanted
                })),
                ..setup
            }
        } else {
            Self {
                repository_url: Some(url),
                repository_id: Some(*id),
                ..setup
            }
        };
        Self {
            modified: now,
            ..setup
        }
        .replace(conn)
        .map(drop)
    }

    /// Record that an installation holds the repositories, for the setup of each of them whose
    /// project has no link. A user can wait for an administrator with no request on the setup yet.
    ///
    /// A setup whose repository's ID nobody knows is not marked. It links nothing: only a person can.
    pub(super) fn install(
        conn: &mut DbConnection,
        repositories: &[GitHubRepositoryId],
        now: DateTime,
    ) -> QueryResult<()> {
        let link = schema::linked_repository::table
            .filter(schema::linked_repository::project_id.eq(schema::project_setup::project_id));
        for batch in repositories.chunks(REPOSITORY_BATCH) {
            diesel::update(
                schema::project_setup::table
                    .filter(schema::project_setup::repository_id.eq_any(batch))
                    .filter(schema::project_setup::installed.is_null())
                    .filter(not(exists(link))),
            )
            .set((
                schema::project_setup::installed.eq(now),
                schema::project_setup::modified.eq(now),
            ))
            .execute(conn)?;
        }
        Ok(())
    }

    /// Record that no installation holds the repositories any more. A setup that waits for an
    /// administrator goes on waiting.
    pub(super) fn uninstall(
        conn: &mut DbConnection,
        repositories: &[GitHubRepositoryId],
        now: DateTime,
    ) -> QueryResult<()> {
        for batch in repositories.chunks(REPOSITORY_BATCH) {
            diesel::update(
                schema::project_setup::table
                    .filter(schema::project_setup::repository_id.eq_any(batch))
                    .filter(schema::project_setup::installed.is_not_null()),
            )
            .set((
                schema::project_setup::installed.eq(None::<DateTime>),
                schema::project_setup::modified.eq(now),
            ))
            .execute(conn)?;
        }
        Ok(())
    }

    /// Record what the report, whose last results are being written, has reached: the baseline of the
    /// project's setup, or its first pull request that was compared. A caller has seen a metric in it
    /// that stays.
    ///
    /// Each is recorded once and never goes back, and only a run of the setup's own repository since
    /// it started reaches either.
    pub fn record(
        conn: &mut DbConnection,
        github: &GitHubActions,
        report: &QueryReport,
        write: SetupWrite,
        now: DateTime,
    ) -> QueryResult<()> {
        let Some(setup) = Self::get(conn, report.project_id)? else {
            return Ok(());
        };
        let progress = &setup.progress;
        let is_before = report.created.timestamp() < progress.started.timestamp();
        if progress.checked.is_some() || is_before {
            return Ok(());
        }
        let subject = setup.subject(github.host());
        if !subject.sent(conn, github, report)? {
            return Ok(());
        }
        let SetupWrite { is_whole, limited } = write;
        let row = schema::project_setup::table
            .filter(schema::project_setup::project_id.eq(setup.project_id));
        if subject.is_base(conn, report)? {
            if progress.baseline.is_none() {
                diesel::update(row)
                    .set((
                        schema::project_setup::baseline.eq(now),
                        schema::project_setup::baseline_report_id.eq(report.id),
                        schema::project_setup::modified.eq(now),
                    ))
                    .execute(conn)
                    .and_then(touched)?;
            }
        } else if report.pull_request.is_some() && is_whole && limited {
            diesel::update(row)
                .set((
                    schema::project_setup::checked.eq(now),
                    schema::project_setup::checked_report_id.eq(report.id),
                    schema::project_setup::refusal.eq(None::<StoredJson<SetupRefusal>>),
                    schema::project_setup::modified.eq(now),
                ))
                .execute(conn)
                .and_then(touched)?;
        }
        Ok(())
    }

    /// Record the first report that came with the key, if it is that of the project's setup.
    pub fn use_key(
        conn: &mut DbConnection,
        project_id: ProjectId,
        key_id: ProjectKeyId,
        now: DateTime,
    ) -> QueryResult<()> {
        diesel::update(
            schema::project_setup::table
                .filter(schema::project_setup::project_id.eq(project_id))
                .filter(schema::project_setup::project_key_id.eq(key_id))
                .filter(schema::project_setup::key_used.is_null()),
        )
        .set((
            schema::project_setup::key_used.eq(now),
            schema::project_setup::modified.eq(now),
        ))
        .execute(conn)
        .map(drop)
    }

    /// Note that the setup's agent is at work, at most once a minute, unless the setup is over.
    pub async fn note(context: &ApiContext, project_id: ProjectId, sender: Option<SetupSender>) {
        let Some(sender) = sender else {
            return;
        };
        let now = context.clock.now();
        let github = &context.github_actions;
        Self::leave(context, project_id, now, |conn| {
            let Some(setup) = Self::get(conn, project_id)? else {
                return Ok(None);
            };
            let is_due = setup.progress.last_request.is_none_or(|last_request| {
                (last_request + REQUEST_WAIT).timestamp() <= now.timestamp()
            });
            if setup.is_over() || !is_due {
                return Ok(None);
            }
            let (host, issuer) = (github.host(), github.issuer());
            let subject = setup.subject(host);
            let is_own = subject.is_by(conn, host, issuer, sender)?;
            Ok(is_own.then_some(Trace::LastRequest))
        })
        .await;
    }

    /// Keep the code of the `error` with which the server refused a request, if it is one of the
    /// setup's own. A caller has verified who sent it. The newest one is kept, at most once in 10
    /// seconds.
    pub async fn refuse(
        context: &ApiContext,
        project_id: ProjectId,
        refused: Refused<'_>,
        error: &HttpError,
    ) {
        let Some(code) = SetupRefusal::code(error) else {
            return;
        };
        let now = context.clock.now();
        let github = &context.github_actions;
        Self::leave(context, project_id, now, |conn| {
            Self::refusal(conn, github, project_id, refused, code, now)
                .map(|refusal| refusal.map(Trace::Refusal))
        })
        .await;
    }

    /// Write what a request leaves in the setup, as `trace` reads it. It is asked again with the writer,
    /// since another request can have written meanwhile. A busy database or a failed write leaves
    /// nothing, and never holds up or fails the request.
    async fn leave<F>(context: &ApiContext, project_id: ProjectId, now: DateTime, trace: F)
    where
        F: Fn(&mut DbConnection) -> QueryResult<Option<Trace>>,
    {
        // A failure is logged where it happens
        let Ok(mut reader) = context.database.get_auth_conn().await else {
            return;
        };
        let read = trace(&mut reader);
        drop(reader);
        let left = match read {
            Ok(None) => return,
            Ok(Some(_)) => context.database.try_write(|conn| {
                trace(conn)?.map_or(Ok(()), |trace| trace.write(conn, project_id, now))
            }),
            Err(error) => Err(error),
        };
        if let Err(error) = left {
            let _err = issue_error(
                "Failed to note a request of a setup",
                &format!("Failed to note a request of the setup of project ({project_id}):"),
                error,
            );
        }
    }

    /// The refusal as the setup keeps it, if it does. A setup that is over keeps only the new name of
    /// its repository, once, since the project's Connections need it.
    fn refusal(
        conn: &mut DbConnection,
        github: &GitHubActions,
        project_id: ProjectId,
        refused: Refused<'_>,
        code: &str,
        now: DateTime,
    ) -> QueryResult<Option<SetupRefusal>> {
        let Some(setup) = Self::get(conn, project_id)? else {
            return Ok(None);
        };
        let (host, issuer) = (github.host(), github.issuer());
        let subject = setup.subject(host);
        if !subject.is_refused(conn, host, issuer, refused)? {
            return Ok(None);
        }
        let access = QueryCiAccess::newest(conn, project_id)?;
        let stored = setup
            .progress
            .refusal
            .as_ref()
            .map(|StoredJson(stored)| stored);
        let known = stored.and_then(|stored| stored.repository.as_ref());
        let (request, repository) = match refused {
            Refused::Run { .. } => (SetupRequest::Run, None),
            Refused::Push { .. } => (SetupRequest::Push, None),
            Refused::Exchange { job } => (
                SetupRequest::Exchange,
                access
                    .as_ref()
                    .and_then(|access| access.new_name(issuer, job)),
            ),
        };
        let is_new_name = repository
            .is_some_and(|repository| known.is_none_or(|known| !known.names_same(repository)));
        let is_due = stored.is_none_or(|stored| stored.is_due(code, now));
        if !is_due || (setup.is_over() && !is_new_name) {
            return Ok(None);
        }
        let repository = if request == SetupRequest::Exchange {
            repository
        } else {
            // Neither says anything of the name that a job has shown
            known.filter(|_| {
                stored
                    .zip(access.as_ref())
                    .is_some_and(|(stored, access)| stored.is_after_use(access))
            })
        };
        Ok(Some(SetupRefusal {
            request,
            code: code.to_owned(),
            at: now,
            repository: repository.cloned(),
        }))
    }

    /// Close the steps of the project's setup for everyone, or reopen them. Steps that are closed
    /// keep who closed them first.
    pub fn close(
        conn: &mut DbConnection,
        project_id: ProjectId,
        closed_by: Option<UserId>,
        now: DateTime,
    ) -> QueryResult<()> {
        let setup = Self::get(conn, project_id)?.ok_or(diesel::result::Error::NotFound)?;
        if setup.progress.closed.is_some() == closed_by.is_some() {
            return Ok(());
        }
        diesel::update(
            schema::project_setup::table.filter(schema::project_setup::project_id.eq(project_id)),
        )
        .set((
            schema::project_setup::closed.eq(closed_by.map(|_| now)),
            schema::project_setup::closed_by.eq(closed_by),
            schema::project_setup::modified.eq(now),
        ))
        .execute(conn)
        .and_then(touched)
        .map(drop)
    }

    /// Insert the key, and make it the setup's own. The one before it is revoked, unless a report ever
    /// came with it: its workflow would stop. The caller wraps this in a transaction.
    pub fn replace_key(
        conn: &mut DbConnection,
        insert_key: &InsertProjectKey,
        now: DateTime,
    ) -> QueryResult<()> {
        let project_id = insert_key.project_id;
        let setup = Self::get(conn, project_id)?.ok_or(diesel::result::Error::NotFound)?;
        if let SetupProgress {
            project_key_id: Some(key_id),
            key_used: None,
            ..
        } = setup.progress
        {
            QueryProjectKey::revoke(conn, key_id, now)?;
        }
        diesel::insert_into(schema::project_key::table)
            .values(insert_key)
            .execute(conn)?;
        let key_id = diesel::select(last_insert_rowid()).get_result::<ProjectKeyId>(conn)?;
        diesel::update(
            schema::project_setup::table.filter(schema::project_setup::project_id.eq(project_id)),
        )
        .set((
            schema::project_setup::project_key_id.eq(key_id),
            schema::project_setup::key_used.eq(None::<DateTime>),
            schema::project_setup::modified.eq(now),
        ))
        .execute(conn)
        .and_then(touched)
        .map(drop)
    }

    /// Whether the project has a setup whose steps somebody still follows. Each page of the project
    /// asks, so it reads nothing else of the setup.
    pub fn is_open(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<bool> {
        diesel::select(exists(
            schema::project_setup::table
                .filter(schema::project_setup::project_id.eq(project_id))
                .filter(schema::project_setup::checked.is_null())
                .filter(schema::project_setup::closed.is_null()),
        ))
        .get_result(conn)
    }

    /// Whether nobody waits for the setup's agent any more.
    pub(super) fn is_over(&self) -> bool {
        self.progress.checked.is_some() || self.progress.closed.is_some()
    }

    /// The new name of the repository of the project's newest `access`, which a job has shown and no
    /// person has approved yet, while the access gives no job a token under it.
    pub fn renamed(&self, access: &QueryCiAccess, now: DateTime) -> Option<&GitHubRepositoryName> {
        let StoredJson(refusal) = self.progress.refusal.as_ref()?;
        // One that is proven, or that a job has used, takes every name of its repository
        let takes_name =
            access.is_live(now) && (access.proved.is_some() || access.last_used.is_some());
        refusal
            .repository
            .as_ref()
            .filter(|_| !takes_name && refusal.is_after_use(access))
    }

    /// What the setup is of: the repository that a person approved last, also while another one holds
    /// the project. A repository that only the project's link names is never it.
    pub fn subject(&self, host: &GitHubHost) -> SetupSubject<'_> {
        let repository = if let Some(StoredJson(wanted)) = &self.wanted {
            Some(wanted.to_project_repository(host))
        } else {
            self.own_repository(host)
        };
        SetupSubject {
            setup: self,
            repository,
        }
    }

    /// The repository of the setup, also while the approved one waits.
    fn own_repository(&self, host: &GitHubHost) -> Option<ProjectRepository> {
        let url = self.repository_url.clone()?;
        Some(ProjectRepository::known(host, url, self.repository_id))
    }

    /// The setup's own repository, for one with the name that a person approved and with the same ID or
    /// none. GitHub can have given it a new name since, which no git remote takes by itself.
    fn by_approved_name(
        &self,
        host: &GitHubHost,
        approved: &ProjectRepository,
    ) -> Option<ProjectRepository> {
        let is_approved = self.repository.as_ref() == Some(&approved.url.key());
        self.own_repository(host)
            .filter(|own| is_approved && (approved.id.is_none() || approved.id == own.id))
    }

    /// The setup with what it says of its repository only if that is the one that the project names:
    /// the project can have a link to its mirror.
    #[must_use]
    pub fn for_named(self, host: &GitHubHost, named: Option<&ProjectRepository>) -> Self {
        let is_named = match (self.own_repository(host), named) {
            (Some(own), Some(named)) => own.is(named),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        if is_named {
            self
        } else {
            Self {
                default_branch: None,
                directory: None,
                push: None,
                ..self
            }
        }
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
                && let Some(setup) = Self::find(conn, project.id)?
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
                && Self::find(conn, project.id)?.is_some()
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
        let named = repository.named_by(conn, host, issuer, self.project_id, now)?;
        if named.is_some() {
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
}

/// What the last results of a report say of the project's setup.
#[derive(Debug, Clone, Copy)]
pub struct SetupWrite {
    /// Whether every iteration was written.
    pub is_whole: bool,
    /// Whether a result was compared with those of other reports.
    pub limited: bool,
}

/// What a setup is of, which each fact of its project is compared with: the CI of another repository
/// goes on while that one holds the project, and its reports are still there after it.
#[derive(Debug, Clone)]
pub struct SetupSubject<'a> {
    setup: &'a QueryProjectSetup,
    /// None for a checkout with no remote.
    repository: Option<ProjectRepository>,
}

impl SetupSubject<'_> {
    pub(super) fn repository(&self) -> Option<&ProjectRepository> {
        self.repository.as_ref()
    }

    pub(super) fn default_branch(&self) -> Option<&BranchName> {
        match &self.setup.wanted {
            Some(StoredJson(wanted)) => wanted.default_branch.as_ref(),
            None => self.setup.default_branch.as_ref(),
        }
    }

    /// Whether the person who approved the repository said that they can push to it.
    pub(super) fn push(&self) -> Option<bool> {
        match &self.setup.wanted {
            Some(StoredJson(wanted)) => wanted.push,
            None => self.setup.push,
        }
    }

    /// Whether the report is of a run of the setup's own repository.
    pub(super) fn sent(
        &self,
        conn: &mut DbConnection,
        github: &GitHubActions,
        report: &QueryReport,
    ) -> QueryResult<bool> {
        let access = report
            .ci_access_id
            .map(|ci_access_id| QueryCiAccess::get(conn, ci_access_id))
            .transpose()?;
        Ok(self.is_sender(github, report, access.as_ref()))
    }

    /// [`Self::sent`], for a caller that has read the CI access that sent the report, if one did.
    pub(super) fn is_sender(
        &self,
        github: &GitHubActions,
        report: &QueryReport,
        access: Option<&QueryCiAccess>,
    ) -> bool {
        let (host, issuer) = (github.host(), github.issuer());
        let Some(own) = &self.repository else {
            return true;
        };
        if let Some(access) = access {
            let sender = ProjectRepository::of_access(host, issuer, access);
            return sender.is_some_and(|sender| own.is(&sender));
        }
        if let Some(repository) = &report.repository {
            return self.is_named(host, own, repository);
        }
        let QueryProjectSetup {
            wanted,
            user_id,
            progress: SetupProgress { project_key_id, .. },
            ..
        } = self.setup;
        let is_by_key = project_key_id.is_some() && report.project_key_id == *project_key_id;
        wanted.is_none() || report.user_id == Some(*user_id) || is_by_key
    }

    /// Whether the setup knows the sender for its own: the person who approved it, its key, or a job of
    /// its repository.
    fn is_by(
        &self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        sender: SetupSender,
    ) -> QueryResult<bool> {
        let QueryProjectSetup {
            user_id, progress, ..
        } = self.setup;
        Ok(match sender {
            SetupSender::User(sender) => sender == *user_id,
            SetupSender::ProjectKey(sender) => progress.project_key_id == Some(sender),
            SetupSender::CiAccess(sender) => {
                let access = QueryCiAccess::get(conn, sender)?;
                let sender = ProjectRepository::of_access(host, issuer, &access);
                self.repository
                    .as_ref()
                    .zip(sender)
                    .is_some_and(|(own, sender)| own.is(&sender))
            },
        })
    }

    /// Whether the refused request is one of the setup's own. A run that names another repository is
    /// not, whoever sent it.
    fn is_refused(
        &self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        refused: Refused<'_>,
    ) -> QueryResult<bool> {
        let own = self.repository.as_ref();
        match refused {
            Refused::Run { sender, repository } => {
                // The access of a job says more than the name that its repository had
                let is_job = matches!(sender, SetupSender::CiAccess(_));
                Ok((is_job || !self.names_other(host, repository))
                    && self.is_by(conn, host, issuer, sender)?)
            },
            Refused::Push { sender } => self.is_by(conn, host, issuer, sender),
            Refused::Exchange { job } => {
                let job = ProjectRepository::on_github(host, &job.repository, job.repository_id);
                Ok(own.zip(job).is_some_and(|(own, job)| own.is(&job)))
            },
        }
    }

    /// Whether the web URL that CI sent, if it sent one, is of another repository than the setup's
    /// own.
    pub(super) fn names_other(&self, host: &GitHubHost, web_url: Option<&Url>) -> bool {
        self.repository
            .as_ref()
            .zip(web_url)
            .is_some_and(|(own, web_url)| !self.is_named(host, own, web_url))
    }

    /// Whether the web URL that CI sent is of the setup's `own` repository. On another host than the
    /// server's GitHub the path alone tells, since the web can have another host or port than git.
    fn is_named(&self, host: &GitHubHost, own: &ProjectRepository, web_url: &Url) -> bool {
        let Some(named) = RepositoryUrl::from_remote(web_url.as_ref()) else {
            return false;
        };
        if github_name(host, &own.url).is_none() {
            return path(&own.url).is_some_and(|path_of_own| path(&named) == Some(path_of_own));
        }
        let key = named.key();
        // A run from before a rename has the name of the approval
        let QueryProjectSetup {
            wanted, repository, ..
        } = self.setup;
        key == own.url.key() || (wanted.is_none() && *repository == Some(key))
    }

    /// Whether the report is on the base branch, over all of its heads.
    fn is_base(&self, conn: &mut DbConnection, report: &QueryReport) -> QueryResult<bool> {
        let (branch, start_point) = schema::head::table
            .inner_join(schema::branch::table.on(schema::head::branch_id.eq(schema::branch::id)))
            .filter(schema::head::id.eq(report.head_id))
            .select((schema::branch::name, schema::head::start_point_id))
            .first::<(BranchName, Option<HeadVersionId>)>(conn)?;
        Ok(self.is_base_branch(&branch, start_point))
    }

    /// Whether a head with this start point on this branch is of the base branch. With no known
    /// default branch, only the start point of a pull request tells it from a base run.
    pub(super) fn is_base_branch(
        &self,
        branch: &BranchName,
        start_point: Option<HeadVersionId>,
    ) -> bool {
        self.default_branch().map_or_else(
            || start_point.is_none(),
            |default_branch| branch == default_branch,
        )
    }
}

/// A project's setup as it is before a write that can change what holds the project, with the
/// setup's own repository and what holds the project then.
#[derive(Debug, Clone)]
pub struct SetupBefore {
    setup: QueryProjectSetup,
    own: Option<ProjectRepository>,
    holder: Option<ProjectHold>,
}

impl SetupBefore {
    pub fn read(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        let Some(setup) = QueryProjectSetup::find(conn, project_id)? else {
            return Ok(None);
        };
        let own = setup.subject(host).repository;
        let holder = ProjectHold::get(conn, host, issuer, project_id, now)?;
        Ok(Some(Self { setup, own, holder }))
    }

    /// Let the setup follow `repository`, which a person gave access or linked in the project's
    /// Connections. It then has the name of today, and nothing waits any more.
    ///
    /// The setup keeps what it says only of its own repository, also under a new name, and goes on
    /// with it: the name that its approval had is still the one of a checkout's git remotes. Another
    /// repository starts it again.
    pub fn follow(
        self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        repository: &ProjectRepository,
        by: Followed<'_>,
        now: DateTime,
    ) -> QueryResult<()> {
        let is_own = self.is_own(host, repository, by);
        if matches!(by, Followed::Link) && !is_own && self.outlives_link(host, repository) {
            return Ok(());
        }
        let Self {
            setup,
            own,
            holder: _,
        } = self;
        let has_waited = setup.wanted.is_some();
        let wanted = setup.wanted.map(|StoredJson(wanted)| wanted);
        let (default_branch, directory, push) = match (is_own, wanted) {
            (true, Some(wanted)) => (wanted.default_branch, wanted.directory, wanted.push),
            (true, None) => (setup.default_branch, setup.directory, setup.push),
            (false, _) => (None, None, None),
        };
        let keeps_name = is_own && !has_waited;
        let approved = match by {
            Followed::Grant { approved } => github_url(host, approved),
            Followed::Link => None,
        };
        let name = approved.as_ref().unwrap_or(&repository.url).key();
        // What GitHub said of the app is of the repository, and a link needs it no more
        let keeps_install = keeps_name && !matches!(by, Followed::Link);
        QueryProjectSetup {
            repository: setup.repository.filter(|_| keeps_name).or(Some(name)),
            repository_url: Some(repository.url.clone()),
            repository_id: repository.id,
            default_branch,
            directory,
            push,
            wanted: None,
            install_requested: setup.install_requested.filter(|_| keeps_install),
            installed: setup.installed.filter(|_| keeps_install),
            progress: SetupProgress::next(Some(setup.progress), own.is_none() || is_own, now),
            modified: now,
            ..setup
        }
        .replace(conn)
        .map(drop)
    }

    /// Whether `repository` is the setup's own. GitHub answers an old name with the new one of the
    /// same repository, which only the name that the person approved tells when no row has the ID.
    fn is_own(&self, host: &GitHubHost, repository: &ProjectRepository, by: Followed<'_>) -> bool {
        self.own.as_ref().is_some_and(|own| {
            let is_approved = if let Followed::Grant { approved } = by {
                own.id.is_none() && own.has_name(host, approved)
            } else {
                false
            };
            is_approved || own.is(repository)
        })
    }

    /// Whether a link to another repository than the setup's own leaves the setup as it is. A link
    /// lets Bencher post on GitHub, which says nothing of a repository on another host, and nothing
    /// new of the one that holds the project while the setup's own waits.
    fn outlives_link(&self, host: &GitHubHost, repository: &ProjectRepository) -> bool {
        let is_elsewhere = self
            .own
            .as_ref()
            .is_some_and(|own| github_name(host, &own.url).is_none());
        let is_holder = self
            .holder
            .as_ref()
            .is_some_and(|holder| holder.is_by(repository));
        is_elsewhere || (self.setup.wanted.is_some() && is_holder)
    }
}

/// What tells what a link to a repository would do to a project's setup, read once for all of the
/// repositories that a person can link. The link itself is judged again.
#[derive(Debug, Clone)]
pub struct SetupLinks {
    before: Option<SetupBefore>,
    /// The project's CI access, while a job can get a token through it.
    access: Option<QueryCiAccess>,
}

impl SetupLinks {
    pub fn read(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<Self> {
        Ok(Self {
            before: SetupBefore::read(conn, host, issuer, project_id, now)?,
            access: QueryCiAccess::newest(conn, project_id)?.filter(|access| access.is_live(now)),
        })
    }

    /// What a link to the repository would do, or none when it says nothing new of the setup.
    pub fn link(
        &self,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        id: GitHubRepositoryId,
        full_name: &GitHubRepositoryName,
    ) -> Option<SetupLink> {
        if self
            .access
            .as_ref()
            .is_some_and(|access| !access.is_of(issuer, id))
        {
            return Some(SetupLink::Refused);
        }
        let before = self.before.as_ref()?;
        let own = before.own.as_ref()?;
        let repository = ProjectRepository::on_github(host, full_name, id)?;
        let is_held_by_other = before
            .holder
            .as_ref()
            .is_some_and(|holder| !holder.is_by(&repository));
        if own.is(&repository) {
            Some(if is_held_by_other {
                SetupLink::Change
            } else {
                SetupLink::Own
            })
        } else {
            (!before.outlives_link(host, &repository)).then_some(SetupLink::Change)
        }
    }
}

/// What brings a repository to a project in its Connections.
#[derive(Debug, Clone, Copy)]
pub enum Followed<'a> {
    /// CI access, by the name that the person approved. GitHub can have answered it with a new one.
    Grant { approved: &'a GitHubRepositoryName },
    /// A link of the GitHub App.
    Link,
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
    /// None before the exchange of the approval's code.
    pub grant_id: Option<OAuthGrantId>,
}

/// The repository that a person approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedRepository {
    /// The name that the person approved, which can be an older one than that of `url`.
    pub approved: RepositoryKey,
    pub url: RepositoryUrl,
    /// Both IDs on the server's one GitHub, if anyone knows them.
    pub id: Option<GitHubRepositoryId>,
    pub owner_id: Option<GitHubOwnerId>,
    pub push: Option<bool>,
    /// Whether GitHub answered for the repository now, so `url` has its name of today.
    pub is_answered: bool,
}

impl ApprovedRepository {
    pub fn to_project_repository(&self) -> ProjectRepository {
        ProjectRepository {
            url: self.url.clone(),
            id: self.id,
        }
    }

    /// Whether it is `own`, the repository that the setup has. GitHub answers an old name with the new
    /// one, which only the name that the person approved tells when no row has the ID.
    fn is(&self, own: &ProjectRepository) -> bool {
        (own.id.is_none() && own.url.key() == self.approved)
            || own.is(&self.to_project_repository())
    }

    fn into_wanted(
        self,
        default_branch: Option<BranchName>,
        directory: Option<SetupDirectory>,
    ) -> SetupWanted {
        let Self {
            approved: _,
            url,
            id,
            owner_id,
            push,
            is_answered: _,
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
    fn to_project_repository(&self, host: &GitHubHost) -> ProjectRepository {
        ProjectRepository::known(host, self.repository.clone(), self.repository_id)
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

/// The approved repository, with its ID if the project's rows know it, and what holds the project if
/// another repository does. With no answer from GitHub, it also has the newest name that the rows know,
/// if a person approved it by this one before.
fn known_by_rows(
    host: &GitHubHost,
    approved: Option<ApprovedRepository>,
    hold: Option<ProjectHold>,
    before: Option<&SetupBefore>,
) -> (Option<ApprovedRepository>, Option<ProjectHold>) {
    let Some(approved) = approved else {
        return (None, hold);
    };
    let repository = approved.to_project_repository();
    let renamed = before.and_then(|before| before.setup.by_approved_name(host, &repository));
    let holder = hold.as_ref().and_then(|hold| hold.repository.as_ref());
    let own = before.and_then(|before| before.own.as_ref());
    let known = [holder, own]
        .into_iter()
        .flatten()
        .find(|known| known.is(&repository))
        .or(renamed.as_ref());
    // The git remote of a checkout keeps the old name, also when the GitHub CLI says the ID
    let newest = renamed.as_ref().filter(|renamed| {
        !approved.is_answered
            && renamed.url.key() != repository.url.key()
            && known.is_some_and(|known| known.is(renamed))
    });
    let approved = ApprovedRepository {
        url: newest.map_or(approved.url, |newest| newest.url.clone()),
        id: approved.id.or(known.and_then(|known| known.id)),
        ..approved
    };
    let repository = approved.to_project_repository();
    (Some(approved), hold.filter(|hold| !hold.is_by(&repository)))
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
            repository: ProjectRepository::of_link(host, &link),
        }))
    }

    pub fn is_by(&self, repository: &ProjectRepository) -> bool {
        self.repository
            .as_ref()
            .is_some_and(|holder| holder.is(repository))
    }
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
    /// else of its setup, or else of the access that stopped last.
    ///
    /// The setup has the name of today for its own repository. An access of another GitHub names a
    /// repository that this server does not know, so there is none.
    pub fn of(
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        let newest = QueryCiAccess::newest(conn, project_id)?;
        let hold = ProjectHold::by(conn, host, issuer, project_id, newest.as_ref(), now)?;
        let own =
            QueryProjectSetup::find(conn, project_id)?.and_then(|setup| setup.own_repository(host));
        Ok(match (hold, own) {
            (Some(hold), Some(own)) if own.id.is_some() && hold.is_by(&own) => Some(own),
            (Some(ProjectHold { repository }), _) => repository,
            (None, Some(own)) => Some(own),
            (None, None) => newest.and_then(|access| Self::of_access(host, issuer, &access)),
        })
    }

    /// The repository with this ID, which counts only on the server's one GitHub: that may be
    /// another one than when the ID was stored.
    fn known(host: &GitHubHost, url: RepositoryUrl, id: Option<GitHubRepositoryId>) -> Self {
        let id = id.filter(|_| github_name(host, &url).is_some());
        Self { url, id }
    }

    /// The repository of an access, unless it is one of another GitHub.
    pub(super) fn of_access(
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        access: &QueryCiAccess,
    ) -> Option<Self> {
        (access.issuer == *issuer)
            .then(|| Self::on_github(host, &access.full_name, access.repository_id))
            .flatten()
    }

    /// The repository of a link, which is on the server's one GitHub.
    pub fn of_link(host: &GitHubHost, link: &QueryLinkedRepository) -> Option<Self> {
        Self::on_github(host, &link.full_name, link.repository_id)
    }

    /// The repository that a grant gives access, by the name that GitHub has for it now.
    pub fn of_grant(host: &GitHubHost, grant: &CiGrant) -> Option<Self> {
        Self::on_github(host, &grant.full_name, grant.repository_id)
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

    /// Whether it is the repository with this name on the server's one GitHub, whatever its ID is.
    fn has_name(&self, host: &GitHubHost, name: &GitHubRepositoryName) -> bool {
        github_name(host, &self.url).is_some_and(|own| own.names_same(name))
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

    /// This repository as the project names it, or as the caller knows it if the project names another
    /// one.
    pub fn known_to(
        self,
        conn: &mut DbConnection,
        host: &GitHubHost,
        issuer: &GitHubActionsIssuer,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<Self> {
        let named = self.named_by(conn, host, issuer, project_id, now)?;
        Ok(named.unwrap_or(self))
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
        let Some(named) = Self::of(conn, host, issuer, project_id, now)? else {
            return Ok(None);
        };
        let is_named = named.is(self)
            || QueryProjectSetup::find(conn, project_id)?
                .and_then(|setup| setup.by_approved_name(host, self))
                .is_some_and(|own| own.is(&named));
        Ok(is_named.then_some(named))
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
        let key = self.url.key();
        let by_setup = schema::project_setup::table
            .filter(
                schema::project_setup::repository
                    .eq(&key)
                    .or(lower_nullable(schema::project_setup::repository_url).eq(key.as_ref()))
                    .or(schema::project_setup::repository_id.eq(self.id)),
            )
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

/// The path of the repository on its host, in lowercase.
fn path(repository: &RepositoryUrl) -> Option<String> {
    let url: url::Url = repository.key().to_string().parse().ok()?;
    Some(url.path().to_owned())
}

/// The repository with this name on the server's one GitHub.
pub fn github_url(host: &GitHubHost, name: &GitHubRepositoryName) -> Option<RepositoryUrl> {
    RepositoryUrl::from_remote(host.repository(name).as_str())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bencher_github_client::GitHubHost;
    use bencher_json::{
        DateTime, GitHubActionsIssuer, GitHubRepositoryId, GitHubRepositoryName, OAuthGrantUuid,
        RepositoryUrl, SessionUuid,
        project::{
            ci::CiAccessEnd,
            github::{LinkedRepositoryReason, LinkedRepositoryStatus},
            setup::SetupLookup,
        },
    };
    use bencher_rbac::init_rbac;
    use chrono::TimeDelta;
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SqliteConnection,
        connection::SimpleConnection as _,
    };
    use dropshot::{ErrorStatusCode, HttpError};
    use pretty_assertions::assert_eq;

    use super::{
        ApprovedRepository, ManagedProjects, ProjectRepository, QueryProjectSetup, SetupApproval,
        SetupBefore, SetupProgress, SetupRefusal, SetupRequest, SetupSender, SetupWanted,
    };
    use crate::{
        macros::sql::last_insert_rowid,
        model::{
            organization::OrganizationId,
            project::{
                ProjectId,
                ci_access::{CiAccessId, CiGrant, InsertCiAccess},
                linked_repository::QueryLinkedRepository,
            },
            stored_json::StoredJson,
            user::{
                QueryUser, UserId,
                actor::ApiActor,
                auth::{AuthCredential, AuthSession, AuthUser},
                key::UserKeyId,
                oauth::OAuthGrantId,
                public::PublicUser,
                session::SessionId,
            },
        },
        schema,
        test_util::{
            create_base_entities, create_branch_with_head, create_head_version, create_report,
            create_testbed, create_user, create_version, setup_test_db,
        },
    };

    /// A setup that says as little as one can.
    fn least(project_id: ProjectId, user_id: UserId) -> QueryProjectSetup {
        QueryProjectSetup {
            project_id,
            repository: None,
            repository_url: None,
            repository_id: None,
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
            progress: SetupProgress::start(DateTime::TEST),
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

    /// A setup that has come as far as one can, a day before its approval.
    fn far(conn: &mut SqliteConnection, project_id: ProjectId, user_id: UserId) -> SetupProgress {
        let started = days(-1);
        diesel::insert_into(schema::project_key::table)
            .values((
                schema::project_key::uuid.eq("00000000-0000-0000-0000-000000000005"),
                schema::project_key::project_id.eq(project_id),
                schema::project_key::name.eq("setup"),
                schema::project_key::key_hash.eq("hash"),
                schema::project_key::creation.eq(started),
                schema::project_key::expiration.eq(started),
            ))
            .execute(conn)
            .unwrap();
        let project_key_id = schema::project_key::table
            .select(schema::project_key::id)
            .first(conn)
            .unwrap();
        let [baseline, checked] = [6, 7].map(|n| {
            let uuid = |kind: u8| format!("00000000-0000-0000-{kind:04}-00000000000{n}");
            let name = format!("branch {n}");
            let slug = format!("branch-{n}");
            let branch =
                create_branch_with_head(conn, project_id, &uuid(1), &name, &slug, &uuid(2));
            let version_id = create_version(conn, project_id, &uuid(3), 0, None);
            create_head_version(conn, branch.head_id, version_id);
            let testbed_id = create_testbed(conn, project_id, &uuid(4), &name, &slug);
            create_report(
                conn,
                &uuid(5),
                project_id,
                branch.head_id,
                version_id,
                testbed_id,
            )
        });
        SetupProgress {
            project_key_id: Some(project_key_id),
            key_used: Some(days(-8)),
            started,
            last_request: Some(days(-3)),
            refusal: Some(StoredJson(SetupRefusal {
                request: SetupRequest::Push,
                code: "image_too_large".to_owned(),
                at: days(-2),
                repository: Some(name("acme/renamed")),
            })),
            baseline: Some(days(-4)),
            baseline_report_id: Some(baseline),
            checked: Some(days(-5)),
            checked_report_id: Some(checked),
            closed: Some(days(-6)),
            closed_by: Some(user_id),
        }
    }

    // Kills a column that is written to another one or read from it, a report or a key that cannot
    // be deleted once a setup has it, a time that goes with its report, and a setup that somebody
    // closed and that does not say who.
    #[test]
    fn a_setup_keeps_its_times_when_its_key_and_its_reports_go() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let progress = far(&mut conn, project_id, user_id);
        let mut setup = QueryProjectSetup {
            progress: progress.clone(),
            ..least(project_id, user_id)
        };
        setup.replace(&mut conn).unwrap();
        let stored = |conn: &mut SqliteConnection| {
            QueryProjectSetup::get(conn, project_id).unwrap().unwrap()
        };
        assert_eq!(stored(&mut conn), setup);

        let baseline = progress.baseline_report_id.unwrap();
        diesel::delete(schema::report::table.filter(schema::report::id.eq(baseline)))
            .execute(&mut conn)
            .unwrap();
        setup.progress.baseline_report_id = None;
        assert_eq!(stored(&mut conn), setup);
        diesel::delete(schema::report::table)
            .execute(&mut conn)
            .unwrap();
        setup.progress.checked_report_id = None;
        assert_eq!(stored(&mut conn), setup);
        diesel::delete(schema::project_key::table)
            .execute(&mut conn)
            .unwrap();
        setup.progress.project_key_id = None;
        assert_eq!(stored(&mut conn), setup);

        for (closed, closed_by) in [(None, Some(user_id)), (Some(APPROVED), None)] {
            let half = QueryProjectSetup {
                progress: SetupProgress {
                    closed,
                    closed_by,
                    ..setup.progress.clone()
                },
                ..setup.clone()
            };
            assert!(half.replace(&mut conn).is_err(), "{closed:?}");
        }
        assert_eq!(stored(&mut conn), setup);
    }

    // The column holds these texts from the first release on. Kills a renamed kind of request.
    #[test]
    fn a_refusal_is_stored_by_its_request() {
        for (request, stored) in [
            (SetupRequest::Run, "run"),
            (SetupRequest::Push, "push"),
            (SetupRequest::Exchange, "exchange"),
        ] {
            assert_eq!(serde_json::to_value(request).unwrap(), stored);
        }
    }

    // Kills a refusal that names no page: one of the server's own, one with no code, and one that only
    // the image protocol knows.
    #[test]
    fn a_refusal_has_a_code_only_with_a_page() {
        let error = |code: Option<&str>, status_code| HttpError {
            status_code,
            error_code: code.map(ToOwned::to_owned),
            external_message: "message".to_owned(),
            internal_message: "message".to_owned(),
            headers: None,
        };
        let forbidden = ErrorStatusCode::FORBIDDEN;
        let known = error(Some("rate_limited"), ErrorStatusCode::TOO_MANY_REQUESTS);
        assert_eq!(SetupRefusal::code(&known), Some("rate_limited"));
        for refused in [
            error(Some("DENIED"), forbidden),
            error(None, forbidden),
            error(Some("server_busy"), ErrorStatusCode::SERVICE_UNAVAILABLE),
        ] {
            assert_eq!(SetupRefusal::code(&refused), None, "{refused:?}");
        }
    }

    // Kills a browser, an outside app, or an old API token that counts as the setup's agent, and a key or
    // a sign-in of the CLI that does not.
    #[test]
    fn a_person_sends_with_a_key_or_the_cli() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let query_user = schema::user::table
            .filter(schema::user::id.eq(user_id))
            .first::<QueryUser>(&mut conn)
            .unwrap();
        let mut auth_user = AuthUser::load(&mut conn, query_user).unwrap();
        let session = AuthSession {
            id: SessionId::default(),
            uuid: SessionUuid::new(),
            proved: APPROVED,
        };
        for (credential, sender) in [
            (
                AuthCredential::UserKey(UserKeyId::default()),
                Some(SetupSender::User(user_id)),
            ),
            (
                AuthCredential::CliGrant(OAuthGrantUuid::new()),
                Some(SetupSender::User(user_id)),
            ),
            (AuthCredential::Session(session), None),
            (AuthCredential::ApiToken, None),
            (AuthCredential::OAuthGrant { user_key_id: None }, None),
        ] {
            auth_user.credential = credential;
            assert_eq!(SetupSender::of_user(&auth_user), sender, "{sender:?}");
            let api_actor = ApiActor::from(auth_user.clone());
            assert_eq!(SetupSender::of(&api_actor), sender, "{sender:?}");
        }
        let nobody = ApiActor::Public(PublicUser::Public(None));
        assert_eq!(SetupSender::of(&nobody), None);
    }

    /// What an approval 2 days after [`APPROVED`] does with a setup, and whether what GitHub said of
    /// the app stays.
    #[derive(Debug, Clone, Copy)]
    enum Next {
        /// It goes on, open and with no refusal.
        GoesOn {
            keeps_app: bool,
        },
        StartsAgain {
            keeps_app: bool,
        },
    }

    /// A repository, and its ID if anyone knows it.
    type Named = (&'static str, Option<u64>);

    /// An approval of a project that has a setup.
    struct Later {
        case: &'static str,
        own: Option<Named>,
        waits: Option<Named>,
        /// The repository that holds the project by its link.
        holds: Option<Named>,
        approved: Option<Named>,
        next: Next,
        /// The IDs that the setup then has: that of its repository, and that of the one that waits.
        ids: (Option<u64>, Option<u64>),
        /// Whether GitHub gave its own one a new name since the approval.
        renamed: bool,
    }

    const SETUP: &str = "https://github.com/acme/setup";
    const RENAMED: &str = "https://github.com/acme/renamed";
    const WAITS: &str = "https://github.com/acme/waits";
    const HOLDS: &str = "https://github.com/acme/link";

    impl Later {
        /// The approval of the setup's own repository, whose ID nobody knows.
        const SAME: Self = Self {
            case: "the same by its key",
            own: Some((SETUP, None)),
            waits: None,
            holds: None,
            approved: Some(("https://github.com/ACME/Setup", None)),
            next: Next::GoesOn { keeps_app: true },
            ids: (None, None),
            renamed: false,
        };

        fn goes_on() -> Vec<Self> {
            vec![
                Self::SAME,
                Self {
                    case: "the same, whose ID the setup knows",
                    own: Some((SETUP, Some(1))),
                    ids: (Some(1), None),
                    ..Self::SAME
                },
                Self {
                    case: "the same, whose ID the approval knows",
                    approved: Some((SETUP, Some(1))),
                    ids: (Some(1), None),
                    ..Self::SAME
                },
                Self {
                    case: "the same, whose ID the link knows",
                    holds: Some((SETUP, Some(2))),
                    ids: (Some(2), None),
                    ..Self::SAME
                },
                Self {
                    case: "a rename by its ID",
                    own: Some((SETUP, Some(1))),
                    approved: Some((RENAMED, Some(1))),
                    ids: (Some(1), None),
                    ..Self::SAME
                },
                Self {
                    case: "the approved name of a renamed one",
                    own: Some((SETUP, Some(1))),
                    renamed: true,
                    ids: (Some(1), None),
                    ..Self::SAME
                },
                Self {
                    case: "the same, which holds the project",
                    own: Some((SETUP, Some(1))),
                    renamed: true,
                    holds: Some((RENAMED, Some(1))),
                    ids: (Some(1), None),
                    ..Self::SAME
                },
                Self {
                    case: "no repository",
                    own: Some((SETUP, Some(1))),
                    approved: None,
                    ids: (Some(1), None),
                    ..Self::SAME
                },
                Self {
                    case: "the first repository",
                    own: None,
                    next: Next::GoesOn { keeps_app: false },
                    ..Self::SAME
                },
                Self {
                    case: "the same that waits",
                    waits: Some((WAITS, None)),
                    holds: Some((HOLDS, Some(2))),
                    approved: Some((WAITS, Some(3))),
                    ids: (None, Some(3)),
                    ..Self::SAME
                },
                Self {
                    case: "the same that waits, whose ID only the setup knows",
                    waits: Some((WAITS, Some(3))),
                    holds: Some((HOLDS, Some(2))),
                    approved: Some((WAITS, None)),
                    ids: (None, Some(3)),
                    ..Self::SAME
                },
                Self {
                    case: "the one that waited, once nothing holds the project",
                    waits: Some((WAITS, Some(3))),
                    approved: Some((RENAMED, Some(3))),
                    next: Next::GoesOn { keeps_app: false },
                    ids: (Some(3), None),
                    ..Self::SAME
                },
                Self {
                    case: "no repository beside one that waits",
                    waits: Some((WAITS, None)),
                    holds: Some((HOLDS, Some(2))),
                    approved: None,
                    ..Self::SAME
                },
            ]
        }

        fn starts_again() -> Vec<Self> {
            vec![
                Self {
                    case: "a rename that nobody can tell",
                    approved: Some((RENAMED, Some(1))),
                    next: Next::StartsAgain { keeps_app: false },
                    ids: (Some(1), None),
                    ..Self::SAME
                },
                Self {
                    case: "a new repository with the old name",
                    own: Some((SETUP, Some(1))),
                    approved: Some((SETUP, Some(7))),
                    next: Next::StartsAgain { keeps_app: false },
                    ids: (Some(7), None),
                    ..Self::SAME
                },
                Self {
                    case: "a new one with the old name, as only the link says",
                    own: Some((SETUP, Some(1))),
                    holds: Some((SETUP, Some(7))),
                    next: Next::StartsAgain { keeps_app: false },
                    ids: (Some(7), None),
                    ..Self::SAME
                },
                Self {
                    case: "the same once the setup's own is renamed",
                    own: Some((SETUP, Some(1))),
                    renamed: true,
                    holds: Some((SETUP, Some(7))),
                    next: Next::StartsAgain { keeps_app: false },
                    ids: (Some(7), None),
                    ..Self::SAME
                },
                Self {
                    case: "a new one with the approved name of a renamed one",
                    own: Some((SETUP, Some(1))),
                    renamed: true,
                    approved: Some((SETUP, Some(7))),
                    next: Next::StartsAgain { keeps_app: false },
                    ids: (Some(7), None),
                    ..Self::SAME
                },
                Self {
                    case: "the approved name of a renamed one that held the project",
                    own: Some((SETUP, Some(1))),
                    renamed: true,
                    waits: Some((WAITS, Some(3))),
                    holds: Some((RENAMED, Some(1))),
                    next: Next::StartsAgain { keeps_app: false },
                    ids: (Some(1), None),
                    ..Self::SAME
                },
                Self {
                    case: "one that waits",
                    own: Some((HOLDS, Some(2))),
                    holds: Some((HOLDS, Some(2))),
                    approved: Some((WAITS, Some(3))),
                    next: Next::StartsAgain { keeps_app: true },
                    ids: (Some(2), Some(3)),
                    ..Self::SAME
                },
                Self {
                    case: "the one that held the project",
                    waits: Some((WAITS, None)),
                    next: Next::StartsAgain { keeps_app: false },
                    ..Self::SAME
                },
            ]
        }

        /// The setup with all of `progress`, and what else the project has.
        fn insert(
            &self,
            conn: &mut SqliteConnection,
            project_id: ProjectId,
            user_id: UserId,
            progress: SetupProgress,
        ) -> QueryProjectSetup {
            let setup = QueryProjectSetup {
                repository: self.own.map(|(own, _)| url(own).key()),
                repository_url: self
                    .own
                    .map(|(own, _)| url(if self.renamed { RENAMED } else { own })),
                repository_id: self.own.and_then(|(_, own)| own).map(id),
                wanted: self.waits.map(|(waits, repository_id)| {
                    StoredJson(SetupWanted {
                        repository: url(waits),
                        repository_id: repository_id.map(id),
                        owner_id: repository_id.map(|_| 9.try_into().unwrap()),
                        default_branch: None,
                        directory: None,
                        push: None,
                    })
                }),
                install_requested: Some(days(-7)),
                installed: Some(days(-8)),
                progress,
                ..least(project_id, user_id)
            };
            setup.replace(conn).unwrap();
            if let Some((holds, repository_id)) = self.holds {
                QueryLinkedRepository {
                    repository_id: id(repository_id.unwrap()),
                    full_name: name(holds.trim_start_matches("https://github.com/")),
                    ..dead_link(project_id, user_id)
                }
                .replace(conn)
                .unwrap();
            }
            setup
        }
    }

    // Kills an approval that starts a setup again although its repository is the same, by its key, by its
    // ID, or by the approved name of a renamed one, that goes on with the setup of another repository, a
    // new one with the old name among them, that gives such a one the new name, or that leaves a setup
    // closed or refused.
    #[test]
    fn a_setup_goes_on_only_with_its_own_repository() {
        for later in Later::goes_on().into_iter().chain(Later::starts_again()) {
            let mut conn = setup_test_db();
            let user_id = create_user(&mut conn);
            let project_id = create_base_entities(&mut conn).project_id;
            let progress = far(&mut conn, project_id, user_id);
            let setup = later.insert(&mut conn, project_id, user_id, progress);

            let now = days(2);
            let host = GitHubHost::default();
            let before =
                SetupBefore::read(&mut conn, &host, &issuer(GITHUB), project_id, now).unwrap();
            let Later {
                case,
                own,
                approved,
                next,
                ids,
                renamed,
                ..
            } = later;
            let approval = SetupApproval {
                repository: approved.map(|(approved, repository_id)| ApprovedRepository {
                    approved: url(approved).key(),
                    url: url(approved),
                    id: repository_id.map(id),
                    owner_id: None,
                    push: None,
                    is_answered: false,
                }),
                default_branch: None,
                directory: None,
                agent: None,
                user_id,
                grant_id: Some(create_grant(&mut conn, user_id)),
            };
            QueryProjectSetup::approve(
                &mut conn,
                &host,
                &issuer(GITHUB),
                project_id,
                approval,
                before,
                now,
            )
            .unwrap();

            let after = QueryProjectSetup::get(&mut conn, project_id)
                .unwrap()
                .unwrap();
            let (progress, keeps_app) = match next {
                Next::StartsAgain { keeps_app } => (SetupProgress::start(now), keeps_app),
                Next::GoesOn { keeps_app } => (
                    SetupProgress {
                        last_request: setup.progress.refusal.map(|StoredJson(refusal)| refusal.at),
                        refusal: None,
                        closed: None,
                        closed_by: None,
                        ..setup.progress
                    },
                    keeps_app,
                ),
            };
            if renamed {
                // The new name is that of the setup's own repository alone
                let is_own = ids.0 == own.and_then(|(_, own)| own);
                let newest = url(if is_own { RENAMED } else { SETUP }).key();
                assert_eq!(after.repository, Some(url(SETUP).key()), "{case}");
                let stored = after.repository_url.as_ref().map(RepositoryUrl::key);
                assert_eq!(stored, Some(newest), "{case}");
            }
            assert_eq!(after.progress, progress, "{case}");
            assert_eq!(after.approved, now, "{case}");
            let wanted = after
                .wanted
                .and_then(|StoredJson(wanted)| wanted.repository_id);
            assert_eq!(
                (after.repository_id, wanted),
                (ids.0.map(id), ids.1.map(id)),
                "{case}"
            );
            assert_eq!(
                (after.install_requested, after.installed),
                (
                    setup.install_requested.filter(|_| keeps_app),
                    setup.installed.filter(|_| keeps_app)
                ),
                "{case}"
            );
        }
    }

    // Kills a last request that goes back when its refusal goes, or that a refusal before it takes back.
    #[test]
    fn a_setup_that_goes_on_keeps_the_time_of_its_refusal() {
        for (last_request, refused, kept) in [
            (None, None, None),
            (Some(1), None, Some(1)),
            (None, Some(1), Some(1)),
            (Some(1), Some(2), Some(2)),
            (Some(2), Some(1), Some(2)),
        ] {
            let existing = SetupProgress {
                last_request: last_request.map(days),
                refusal: refused.map(|refused| {
                    StoredJson(SetupRefusal {
                        request: SetupRequest::Run,
                        code: "branch_not_found".to_owned(),
                        at: days(refused),
                        repository: None,
                    })
                }),
                ..SetupProgress::start(APPROVED)
            };
            assert_eq!(
                SetupProgress::next(Some(existing), true, days(3)),
                SetupProgress {
                    last_request: kept.map(days),
                    ..SetupProgress::start(APPROVED)
                },
                "{last_request:?} {refused:?}"
            );
        }
    }

    // Kills a first approval that starts at no time of its own.
    #[test]
    fn a_project_with_no_setup_starts_at_its_approval() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let approval = SetupApproval {
            repository: None,
            default_branch: None,
            directory: None,
            agent: None,
            user_id,
            grant_id: Some(create_grant(&mut conn, user_id)),
        };
        let now = days(2);
        let host = GitHubHost::default();
        QueryProjectSetup::approve(
            &mut conn,
            &host,
            &issuer(GITHUB),
            project_id,
            approval,
            None,
            now,
        )
        .unwrap();
        let after = QueryProjectSetup::get(&mut conn, project_id).unwrap();
        assert_eq!(
            after.map(|setup| setup.progress),
            Some(SetupProgress::start(now))
        );
    }

    const GITHUB: &str = "https://token.actions.githubusercontent.com";
    const OTHER_GITHUB: &str = "https://github.example.com/_services/token";
    /// When the person approved the setup, long after the accesses began.
    const APPROVED: DateTime = DateTime::TEST;

    fn days(days: i64) -> DateTime {
        APPROVED + TimeDelta::days(days)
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

        /// A person removed it a day after the approval.
        fn removed() -> Self {
            Self {
                ended: Some(days(1)),
                ..Self::USED
            }
        }

        /// A person removed it a day before the approval.
        fn removed_before() -> Self {
            Self {
                created: days(-7),
                last_used: Some(days(-7)),
                ended: Some(days(-1)),
                ..Self::USED
            }
        }

        fn ran_out() -> Self {
            Self {
                created: days(-7),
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

    /// A setup of `acme/setup`, with its ID if the approval knew it.
    fn approved(
        project_id: ProjectId,
        user_id: UserId,
        repository_id: Option<u64>,
    ) -> QueryProjectSetup {
        let repository = url("https://github.com/acme/setup");
        QueryProjectSetup {
            repository: Some(repository.key()),
            repository_url: Some(repository),
            repository_id: repository_id.map(id),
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
    fn named(
        access: Option<Access>,
        has_link: bool,
        setup: Option<QueryProjectSetup>,
    ) -> Option<ProjectRepository> {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        if let Some(access) = access {
            access.insert(&mut conn, project_id, user_id);
        }
        if has_link {
            dead_link(project_id, user_id).replace(&mut conn).unwrap();
        }
        if let Some(setup) = setup {
            QueryProjectSetup {
                project_id,
                user_id,
                ..setup
            }
            .replace(&mut conn)
            .unwrap();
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

    // Kills each source that comes before its turn, and an access that stopped and still speaks for a
    // project whose setup is of another repository.
    #[test]
    fn a_project_names_the_repository_that_holds_it_or_that_a_person_approved_last() {
        let ids = (ProjectId::default(), UserId::default());
        let bare = || Some(least(ids.0, ids.1));
        let of = |repository_id| Some(approved(ids.0, ids.1, repository_id));
        let by_access = Some(repository("https://github.com/acme/access", Some(1)));
        let by_link = Some(repository("https://github.com/acme/link", Some(2)));
        let by_setup = |repository_id| Some(repository(SETUP, repository_id));
        let (live, removed, ran_out) = (
            Some(Access::USED),
            Some(Access::removed()),
            Some(Access::ran_out()),
        );
        for (case, access, has_link, setup, expected) in [
            ("nothing", None, false, None, None),
            ("a setup", None, false, of(None), by_setup(None)),
            (
                "one with an ID",
                None,
                false,
                of(Some(3)),
                by_setup(Some(3)),
            ),
            ("one with no repository", None, false, bare(), None),
            ("a link", None, true, of(Some(3)), by_link.clone()),
            ("an access", live, true, of(Some(3)), by_access.clone()),
            ("a removed one", removed, true, of(Some(3)), by_link),
            ("another", removed, false, of(Some(3)), by_setup(Some(3))),
            ("no ID", removed, false, of(None), by_setup(None)),
            // The same repository, by the name that the setup has
            ("the same", removed, false, of(Some(1)), by_setup(Some(1))),
            ("live", live, true, of(Some(1)), by_setup(Some(1))),
            ("no repository", removed, false, bare(), by_access.clone()),
            ("no setup", ran_out, false, None, by_access),
        ] {
            assert_eq!(named(access, has_link, setup), expected, "{case}");
        }
    }

    // Kills an ID that counts for a repository which is not on the server's one GitHub, and an access
    // of another GitHub that is read as one of this GitHub.
    #[test]
    fn an_id_counts_on_the_servers_github_alone() {
        let ids = (ProjectId::default(), UserId::default());
        let setup = approved(ids.0, ids.1, Some(1));
        let by_setup = Some(repository(SETUP, Some(1)));
        let elsewhere = |access: Access| {
            Some(Access {
                issuer: OTHER_GITHUB,
                ..access
            })
        };
        assert_eq!(
            named(elsewhere(Access::USED), true, Some(setup.clone())),
            None
        );
        assert_eq!(named(elsewhere(Access::removed()), false, None), None);
        assert_eq!(
            named(elsewhere(Access::removed()), false, Some(setup.clone())),
            by_setup
        );

        // The project has the access of its mirror on GitHub
        let gitlab = "https://gitlab.com/acme/setup";
        let mirrored = QueryProjectSetup {
            repository: Some(url(gitlab).key()),
            repository_url: Some(url(gitlab)),
            ..setup
        };
        assert_eq!(
            named(Some(Access::removed()), false, Some(mirrored)),
            Some(repository(gitlab, None))
        );
    }

    fn lead(conn: &mut SqliteConnection, user_id: UserId, organization_id: OrganizationId) {
        diesel::insert_into(schema::organization_role::table)
            .values((
                schema::organization_role::user_id.eq(user_id),
                schema::organization_role::organization_id.eq(organization_id),
                schema::organization_role::role.eq("leader"),
                schema::organization_role::created.eq(DateTime::TEST),
                schema::organization_role::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
    }

    /// The projects that the user manages and that name the repository.
    fn found(
        conn: &mut SqliteConnection,
        user_id: UserId,
        repository: &ProjectRepository,
    ) -> Vec<ProjectId> {
        let query_user = schema::user::table
            .filter(schema::user::id.eq(user_id))
            .first::<QueryUser>(conn)
            .unwrap();
        let reader = AuthUser::load(conn, query_user).unwrap();
        let managed = ManagedProjects::new(&init_rbac().unwrap().into(), &reader);
        let host = GitHubHost::default();
        repository
            .projects(conn, &host, &issuer(GITHUB), &managed, days(2))
            .unwrap()
            .into_iter()
            .map(|project| project.id)
            .collect()
    }

    // GitHub has given the repository a new name since the approval, and only the setup has it. Kills a
    // lookup that one of the 2 names misses, or that minds their case.
    #[test]
    fn the_approved_and_the_newest_name_each_find_the_project() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let entities = create_base_entities(&mut conn);
        lead(&mut conn, user_id, entities.organization_id);
        QueryProjectSetup {
            repository_url: Some(url("https://github.com/Acme/Renamed")),
            ..approved(entities.project_id, user_id, Some(3))
        }
        .replace(&mut conn)
        .unwrap();
        for (name, is_found) in [("SETUP", true), ("RENAMED", true), ("other", false)] {
            let caller = repository(&format!("https://github.com/acme/{name}"), None);
            let expected = is_found.then_some(entities.project_id);
            assert_eq!(
                found(&mut conn, user_id, &caller),
                Vec::from_iter(expected),
                "{name}"
            );
        }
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
        approved(project_id, user_id, None)
            .replace(&mut conn)
            .unwrap();
        let found = |conn: &mut SqliteConnection, url: &str, repository_id: Option<u64>| {
            found(conn, user_id, &repository(url, repository_id))
        };
        assert_eq!(found(&mut conn, SETUP, None), [], "somebody else's");

        lead(&mut conn, user_id, entities.organization_id);
        // The setup has no ID, so its name decides
        assert_eq!(found(&mut conn, SETUP, None), [project_id]);
        assert_eq!(found(&mut conn, SETUP, Some(7)), [project_id]);
        assert_eq!(found(&mut conn, "https://github.com/acme/other", None), []);
        // And then it has one, which no other row of the project does
        approved(project_id, user_id, Some(3))
            .replace(&mut conn)
            .unwrap();
        assert_eq!(found(&mut conn, SETUP, None), [project_id]);
        assert_eq!(found(&mut conn, SETUP, Some(7)), []);
        assert_eq!(
            found(&mut conn, "https://github.com/acme/other", Some(3)),
            [project_id]
        );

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

    /// How the repository stands to the project, and the setups that the repository has.
    fn lookup(
        conn: &mut SqliteConnection,
        managed: &ManagedProjects,
        project_id: ProjectId,
        caller: &ProjectRepository,
    ) -> (SetupLookup, Vec<ProjectId>) {
        let (host, issuer) = (GitHubHost::default(), issuer(GITHUB));
        let setup = QueryProjectSetup::get(conn, project_id).unwrap().unwrap();
        let lookup = setup
            .lookup(conn, &host, &issuer, managed, caller, days(2))
            .unwrap();
        let setups =
            QueryProjectSetup::of_repository(conn, &host, &issuer, managed, caller, days(2))
                .unwrap()
                .into_iter()
                .map(|(project, ..)| project.id)
                .collect();
        (lookup, setups)
    }

    // Kills each value of a lookup in the place of another one, for everything that can say which
    // repository a project names, a list of the repository's setups that disagrees with it, and a
    // project that counts without a setup.
    #[test]
    fn a_lookup_says_how_the_repository_stands_to_the_project() {
        use SetupLookup::{Held, Only, Other, Several};

        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let entities = create_base_entities(&mut conn);
        let project_id = entities.project_id;
        let managed = ManagedProjects {
            organizations: [entities.organization_id].into(),
            projects: HashSet::new(),
        };
        let by_setup = repository(SETUP, Some(3));
        let by_access = repository("https://github.com/acme/access", Some(1));
        let by_link = repository("https://github.com/acme/link", Some(2));
        let (live, ended) = (Some(Access::USED), Some(Access::removed_before()));
        let elsewhere = Some(Access {
            issuer: OTHER_GITHUB,
            ..Access::USED
        });
        // What the repository of the setup is to the project, and then what the other one is.
        for (case, access, has_link, has_repository, own, other) in [
            ("a setup alone", None, false, true, Only, Other),
            ("one of no repository", None, false, false, Other, Other),
            ("a link", None, true, true, Held, Only),
            ("a link alone", None, true, false, Held, Only),
            ("an access", live, false, true, Held, Only),
            ("an access that ended", ended, false, true, Only, Other),
            ("one that ended alone", ended, false, false, Other, Only),
            ("one of another GitHub", elsewhere, false, true, Held, Held),
        ] {
            conn.batch_execute(
                "DELETE FROM project_setup; DELETE FROM linked_repository; DELETE FROM ci_access;",
            )
            .unwrap();
            if let Some(access) = access {
                access.insert(&mut conn, project_id, user_id);
            }
            if has_link {
                dead_link(project_id, user_id).replace(&mut conn).unwrap();
            }
            let setup = if has_repository {
                approved(project_id, user_id, None)
            } else {
                least(project_id, user_id)
            };
            setup.replace(&mut conn).unwrap();
            let by_other = if has_link { &by_link } else { &by_access };
            for (caller, expected) in [(&by_setup, own), (by_other, other)] {
                let setups = Vec::from_iter((expected == Only).then_some(project_id));
                assert_eq!(
                    lookup(&mut conn, &managed, project_id, caller),
                    (expected, setups),
                    "{case} {caller:?}"
                );
            }
        }

        // Another project of the repository counts only once it has a setup
        conn.batch_execute("DELETE FROM ci_access;").unwrap();
        diesel::insert_into(schema::project::table)
            .values((
                schema::project::uuid.eq("00000000-0000-0000-0000-000000000003"),
                schema::project::organization_id.eq(entities.organization_id),
                schema::project::name.eq("Second Project"),
                schema::project::slug.eq("second-project"),
                schema::project::visibility.eq(0),
                schema::project::created.eq(DateTime::TEST),
                schema::project::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .unwrap();
        let second: ProjectId = diesel::select(last_insert_rowid())
            .get_result(&mut conn)
            .unwrap();
        for project_id in [project_id, second] {
            dead_link(project_id, user_id).replace(&mut conn).unwrap();
        }
        assert_eq!(
            lookup(&mut conn, &managed, project_id, &by_link),
            (Only, vec![project_id])
        );
        QueryProjectSetup {
            approved: days(1),
            ..least(second, user_id)
        }
        .replace(&mut conn)
        .unwrap();
        for project_id in [project_id, second] {
            let (lookup, setups) = lookup(&mut conn, &managed, project_id, &by_link);
            assert_eq!(lookup, Several);
            assert_eq!(setups, [second, entities.project_id]);
        }
    }
}
