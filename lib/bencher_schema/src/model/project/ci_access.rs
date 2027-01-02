#[cfg(feature = "plus")]
use bencher_github_client::{
    GitHubActionsClaims, GitHubActionsError, GitHubApiError, GitHubAppError, GitHubHost,
    GitHubReadToken, GitHubRepositoryRead,
};
use bencher_json::JsonPubCiAccess;
#[cfg(feature = "plus")]
use bencher_json::{
    CiAccessUuid, CiToken, CiTokenHash, DateTime, GitHubActionsIssuer, GitHubInstallationId,
    GitHubOwnerId, GitHubRepositoryId, GitHubRepositoryName, NonEmpty, PullRequestNumber,
    project::ci::{
        CiAccessEnd, JsonCiAccess, JsonNewCiAccess, JsonSetupCi, SetupCiAccess, SetupCiJob,
        SetupCiReason,
    },
};
#[cfg(feature = "plus")]
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, JoinOnDsl as _, OptionalExtension as _,
    SelectableHelper as _, dsl::Eq,
};
use diesel::{QueryDsl as _, RunQueryDsl as _, result::QueryResult};
#[cfg(feature = "plus")]
use dropshot::HttpError;
#[cfg(feature = "plus")]
use url::{Host, Url};

#[cfg(feature = "plus")]
use super::{
    ProjectId, github_link::GitHubLinking, linked_repository::QueryLinkedRepository,
    project_setup::QueryProjectSetup,
};
#[cfg(feature = "plus")]
use crate::{
    auth_conn,
    context::ApiContext,
    error::{issue_error, resource_conflict_err, resource_not_found_err, touched},
    macros::sql::{last_insert_rowid, lower},
    model::user::{QueryUser, UserId},
    schema::{ci_access as ci_access_table, ci_token as ci_token_table},
    write_conn,
};
use crate::{context::DbConnection, schema};

/// How long an access that no job uses works.
#[cfg(feature = "plus")]
const UNUSED_TTL: chrono::Duration = chrono::Duration::days(7);

/// How long a CI token works. The CLI gets another for a job that runs longer.
#[cfg(feature = "plus")]
const TOKEN_TTL: chrono::Duration = chrono::Duration::minutes(15);

/// The most CI tokens that an exchange looks at for expired ones, which no index finds.
#[cfg(feature = "plus")]
const EXPIRED_BATCH: i64 = 64;

/// The event whose token names a pull request in its ref.
#[cfg(feature = "plus")]
const PULL_REQUEST_EVENT: &str = "pull_request";
/// The events that a stranger can cause, by a fork's pull request or by a comment, and whose job
/// has the repository's own IDs all the same.
#[cfg(feature = "plus")]
const REFUSED_EVENTS: [&str; 2] = ["pull_request_target", "issue_comment"];

crate::macros::typed_id::typed_id!(CiAccessId);

impl CiAccessId {
    /// The access as a report names it.
    pub fn get_pub_json(self, conn: &mut DbConnection) -> QueryResult<JsonPubCiAccess> {
        schema::ci_access::table
            .find(self)
            .select(schema::ci_access::uuid)
            .first(conn)
            .map(|uuid| JsonPubCiAccess { uuid })
    }
}

/// The access of one GitHub repository's Actions jobs to a project. A row that ended is kept, and
/// never works again.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq, diesel::Queryable, diesel::Selectable)]
#[diesel(table_name = ci_access_table)]
pub struct QueryCiAccess {
    pub id: CiAccessId,
    pub uuid: CiAccessUuid,
    pub project_id: ProjectId,
    /// Who gave the access.
    pub user_id: UserId,
    /// The GitHub that `repository_id` and `owner_id` belong to.
    pub issuer: GitHubActionsIssuer,
    pub repository_id: GitHubRepositoryId,
    pub owner_id: GitHubOwnerId,
    pub full_name: GitHubRepositoryName,
    /// When the project's linked repository showed that `full_name` is the name of
    /// `repository_id`.
    pub proved: Option<DateTime>,
    pub created: DateTime,
    /// When a job last got a token.
    pub last_used: Option<DateTime>,
    pub ended: Option<DateTime>,
    pub end_reason: Option<CiAccessEnd>,
}

#[cfg(feature = "plus")]
impl QueryCiAccess {
    /// When the access stops working for want of a job that uses it. One that a job has used never
    /// does.
    pub fn expiration(&self) -> Option<DateTime> {
        self.last_used.is_none().then(|| self.created + UNUSED_TTL)
    }

    /// Whether the access has not ended at `now`, and has not run out unused.
    pub fn is_live(&self, now: DateTime) -> bool {
        self.ended.is_none()
            && self
                .expiration()
                .is_none_or(|expiration| now.timestamp() < expiration.timestamp())
    }

    pub(super) fn is_of(
        &self,
        issuer: &GitHubActionsIssuer,
        repository_id: GitHubRepositoryId,
    ) -> bool {
        self.issuer == *issuer && self.repository_id == repository_id
    }

    pub(super) fn get(conn: &mut DbConnection, id: CiAccessId) -> QueryResult<Self> {
        schema::ci_access::table
            .find(id)
            .select(Self::as_select())
            .first(conn)
    }

    /// The name that GitHub signed for the `job`, if the access is of its repository and its owner and
    /// has another name.
    pub(super) fn new_name<'a>(
        &self,
        issuer: &GitHubActionsIssuer,
        job: &'a GitHubActionsClaims,
    ) -> Option<&'a GitHubRepositoryName> {
        let is_of_job = self.is_of(issuer, job.repository_id) && self.owner_id == job.owner_id;
        (is_of_job && !self.full_name.names_same(&job.repository)).then_some(&job.repository)
    }

    /// The project's access with this UUID, live or ended.
    pub fn from_uuid(
        conn: &mut DbConnection,
        project_id: ProjectId,
        uuid: CiAccessUuid,
    ) -> QueryResult<Self> {
        schema::ci_access::table
            .filter(schema::ci_access::project_id.eq(project_id))
            .filter(schema::ci_access::uuid.eq(uuid))
            .select(Self::as_select())
            .first(conn)
    }

    /// The project's newest access, live or ended.
    pub fn newest(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<Option<Self>> {
        schema::ci_access::table
            .inner_join(schema::project::table)
            .filter(schema::ci_access::project_id.eq(project_id))
            .filter(schema::project::deleted.is_null())
            .order(schema::ci_access::id.desc())
            .select(Self::as_select())
            .first(conn)
            .optional()
    }

    /// Both IDs of the project's newest access with this issuer and this name, live or ended. They
    /// are claims, as in a request. None when that access, or a newer one of the same repository,
    /// ended because the owner changed: the owner that it has is the old one.
    pub fn claims(
        conn: &mut DbConnection,
        project_id: ProjectId,
        issuer: &GitHubActionsIssuer,
        name: &GitHubRepositoryName,
    ) -> QueryResult<Option<(GitHubRepositoryId, GitHubOwnerId)>> {
        let access: Option<Self> = schema::ci_access::table
            .filter(schema::ci_access::project_id.eq(project_id))
            .filter(schema::ci_access::issuer.eq(issuer))
            .filter(lower(schema::ci_access::full_name).eq(name.to_string().to_ascii_lowercase()))
            .order(schema::ci_access::id.desc())
            .select(Self::as_select())
            .first(conn)
            .optional()?;
        let Some(access) = access else {
            return Ok(None);
        };
        let newest = Self::newest(conn, project_id)?;
        let has_new_owner = [Some(&access), newest.as_ref()]
            .into_iter()
            .flatten()
            .any(|ended| {
                ended.is_of(issuer, access.repository_id)
                    && ended.end_reason == Some(CiAccessEnd::OwnerChanged)
            });
        Ok((!has_new_owner).then_some((access.repository_id, access.owner_id)))
    }

    /// Give the access, which gives no job a token any more, the repository's name of today.
    pub(super) fn write_full_name(
        &self,
        conn: &mut DbConnection,
        full_name: &GitHubRepositoryName,
    ) -> QueryResult<()> {
        diesel::update(schema::ci_access::table.find(self.id))
            .set(schema::ci_access::full_name.eq(full_name))
            .execute(conn)
            .and_then(touched)
            .map(drop)
    }

    /// The project's access that has not ended, which may have run out unused.
    fn unended(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<Option<Self>> {
        schema::ci_access::table
            .filter(schema::ci_access::project_id.eq(project_id))
            .filter(schema::ci_access::ended.is_null())
            .select(Self::as_select())
            .first(conn)
            .optional()
    }

    /// Give the repository access to the project, unless another repository holds the project and
    /// stays. A caller has judged the person who approved it, and wraps this in a transaction.
    pub fn grant(
        conn: &mut DbConnection,
        project_id: ProjectId,
        grant: &CiGrant,
        other: OtherRepository,
        now: DateTime,
    ) -> QueryResult<Result<Self, OtherRepositoryHeld>> {
        let mut holds = CiHolds::read(conn, project_id)?;
        if other == OtherRepository::Keep
            && let Some(held) = holds.by_other(&grant.issuer, grant.repository_id, now)
        {
            return Ok(Err(held));
        }
        let link = &mut holds.link;
        if link
            .take_if(|link| link.repository_id != grant.repository_id)
            .is_some()
        {
            QueryLinkedRepository::delete(conn, project_id)?;
        }

        if let Some(access) = Self::unended(conn, project_id)? {
            let is_same = access.is_live(now) && access.is_of(&grant.issuer, grant.repository_id);
            let is_same_owner = access.owner_id == grant.owner_id;
            if is_same && is_same_owner && access.last_used.is_some() {
                return access.prove(conn, link.as_ref(), now).map(Ok);
            }
            let reason = if is_same && !is_same_owner {
                CiAccessEnd::OwnerChanged
            } else {
                CiAccessEnd::Replaced
            };
            access.end(conn, reason, now)?;
        }

        let proved = link
            .as_ref()
            .is_some_and(|link| proves(link, grant.repository_id, &grant.full_name, None))
            .then_some(now);
        InsertCiAccess::new(project_id, grant.clone(), proved, now)
            .insert(conn)
            .map(Ok)
    }

    /// The project's live access, if it is another repository's. An access of another GitHub is.
    pub fn held_by_other(
        conn: &mut DbConnection,
        project_id: ProjectId,
        issuer: &GitHubActionsIssuer,
        repository_id: GitHubRepositoryId,
        now: DateTime,
    ) -> QueryResult<Option<OtherRepositoryHeld>> {
        let holds = CiHolds {
            link: None,
            access: Self::unended(conn, project_id)?,
        };
        Ok(holds.by_other(issuer, repository_id, now))
    }

    /// The project's live access, if it is the repository's own.
    pub fn live_of(
        conn: &mut DbConnection,
        project_id: ProjectId,
        issuer: &GitHubActionsIssuer,
        repository_id: GitHubRepositoryId,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        // An access that has not ended is the newest one.
        Ok(Self::newest(conn, project_id)?
            .filter(|access| access.is_live(now) && access.is_of(issuer, repository_id)))
    }

    /// Why the access gives the job no token, if it does not. The access is live, and of the job's
    /// repository.
    pub fn refusal(
        &self,
        conn: &mut DbConnection,
        job: &GitHubActionsClaims,
    ) -> QueryResult<Option<NoCiToken>> {
        let GitHubActionsClaims {
            repository_id: _,
            owner_id,
            repository,
            event_name,
            git_ref: _,
        } = job;
        if REFUSED_EVENTS.contains(&event_name.as_ref()) {
            return Ok(Some(NoCiToken::EventRefused(event_name.clone())));
        }
        if self.owner_id != *owner_id {
            return Ok(Some(NoCiToken::OwnerChanged(repository.clone())));
        }
        // Nothing has shown yet that the approved name is the name of the ID.
        let is_first_proof = self.proved.is_none() && self.last_used.is_none();
        if is_first_proof && !self.full_name.names_same(repository) {
            return Ok(Some(NoCiToken::NameMismatch {
                approved: self.full_name.clone(),
                repository: repository.clone(),
            }));
        }
        let is_suspended = QueryLinkedRepository::get(conn, self.project_id)?
            .is_some_and(|link| link.is_suspended());
        Ok(is_suspended.then_some(NoCiToken::Suspended))
    }

    /// Give the job `token` through the project's access, and return when the token expires. The
    /// access is judged as it is now, whatever a caller read before, and ends here if the
    /// repository has another owner, whose name the project's rows then have. So a caller wraps this
    /// in a transaction, which commits a refusal too.
    pub fn exchange(
        conn: &mut DbConnection,
        host: &GitHubHost,
        project_id: ProjectId,
        issuer: &GitHubActionsIssuer,
        job: &GitHubActionsClaims,
        token: &CiToken,
        now: DateTime,
    ) -> QueryResult<Result<DateTime, NoCiToken>> {
        let Some(access) = Self::live_of(conn, project_id, issuer, job.repository_id, now)? else {
            return Ok(Err(NoCiToken::not_found(job)));
        };
        if let Some(refusal) = access.refusal(conn, job)? {
            if matches!(refusal, NoCiToken::OwnerChanged(_)) {
                access.end(conn, CiAccessEnd::OwnerChanged, now)?;
                let repository = GitHubRepositoryNow::of_job(job);
                QueryProjectSetup::rename(conn, host, issuer, project_id, &repository, None, now)?;
            }
            return Ok(Err(refusal));
        }
        QueryCiToken::delete_expired(conn, now)?;
        let insert_token = InsertCiToken {
            ci_access_id: access.id,
            token_hash: CiTokenHash::from(token),
            pull_request: pull_request(job),
            created: now,
            expiration: now + TOKEN_TTL,
        };
        diesel::insert_into(schema::ci_token::table)
            .values(&insert_token)
            .execute(conn)?;
        diesel::update(schema::ci_access::table.find(access.id))
            .set((
                schema::ci_access::last_used.eq(Some(now)),
                schema::ci_access::full_name.eq(&job.repository),
            ))
            .execute(conn)
            .and_then(touched)?;
        QueryProjectSetup::name(conn, host, project_id, job.repository_id, &job.repository);
        Ok(Ok(insert_token.expiration))
    }

    /// The access, with a proof if it is live and has none and the link gives one now.
    fn prove(
        self,
        conn: &mut DbConnection,
        link: Option<&QueryLinkedRepository>,
        now: DateTime,
    ) -> QueryResult<Self> {
        let is_proved = self.proved.is_none()
            && self.is_live(now)
            && link.is_some_and(|link| {
                proves(link, self.repository_id, &self.full_name, self.last_used)
            });
        if !is_proved {
            return Ok(self);
        }
        let proved = Some(now);
        diesel::update(schema::ci_access::table.find(self.id))
            .set(schema::ci_access::proved.eq(proved))
            .execute(conn)
            .and_then(touched)?;
        Ok(Self { proved, ..self })
    }

    /// Prove the access of the project that was just linked.
    pub fn prove_by(
        conn: &mut DbConnection,
        link: &QueryLinkedRepository,
        now: DateTime,
    ) -> QueryResult<()> {
        if let Some(access) = Self::unended(conn, link.project_id)? {
            access.prove(conn, Some(link), now)?;
        }
        Ok(())
    }

    /// Prove each access whose repository the installation holds again.
    pub(super) fn prove_in(
        conn: &mut DbConnection,
        installation: GitHubInstallationId,
        now: DateTime,
    ) -> QueryResult<()> {
        for (access, link) in Self::linked_in(conn, installation)? {
            access.prove(conn, Some(&link), now)?;
        }
        Ok(())
    }

    /// Take the proof from the project's access, whose link is gone. The access goes on: a CLI
    /// sign-in can remove a link, and cannot give an access again.
    pub(super) fn disprove(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<usize> {
        diesel::update(
            schema::ci_access::table
                .filter(schema::ci_access::project_id.eq(project_id))
                .filter(schema::ci_access::ended.is_null()),
        )
        .set(schema::ci_access::proved.eq(None::<DateTime>))
        .execute(conn)
    }

    /// Each access that has not ended, with the link of its project through the installation to its
    /// repository.
    pub(super) fn linked_in(
        conn: &mut DbConnection,
        installation: GitHubInstallationId,
    ) -> QueryResult<Vec<(Self, QueryLinkedRepository)>> {
        schema::ci_access::table
            .inner_join(
                schema::linked_repository::table.on(schema::linked_repository::project_id
                    .eq(schema::ci_access::project_id)
                    .and(
                        schema::linked_repository::repository_id
                            .eq(schema::ci_access::repository_id),
                    )),
            )
            .filter(schema::ci_access::ended.is_null())
            .filter(schema::linked_repository::installation_id.eq(installation))
            .select((Self::as_select(), QueryLinkedRepository::as_select()))
            .load(conn)
    }

    /// End the access of the link's project to the link's repository, which the app lost.
    pub(super) fn uninstall(
        conn: &mut DbConnection,
        link: &QueryLinkedRepository,
        now: DateTime,
    ) -> QueryResult<()> {
        if let Some(access) = Self::unended(conn, link.project_id)?
            && access.repository_id == link.repository_id
        {
            access.end(conn, CiAccessEnd::Uninstalled, now)?;
        }
        Ok(())
    }

    /// End the project's access for the person who removed it, if it has one.
    pub fn remove(
        conn: &mut DbConnection,
        project_id: ProjectId,
        now: DateTime,
    ) -> QueryResult<usize> {
        diesel::update(
            schema::ci_access::table
                .filter(schema::ci_access::project_id.eq(project_id))
                .filter(schema::ci_access::ended.is_null()),
        )
        .set(ended(CiAccessEnd::Removed, now))
        .execute(conn)
    }

    pub(super) fn end(
        &self,
        conn: &mut DbConnection,
        reason: CiAccessEnd,
        now: DateTime,
    ) -> QueryResult<usize> {
        diesel::update(
            schema::ci_access::table
                .find(self.id)
                .filter(schema::ci_access::ended.is_null()),
        )
        .set(ended(reason, now))
        .execute(conn)
        .and_then(touched)
    }

    /// How CI of the setup's repository reaches the project, from stored rows alone. The issuer is
    /// none on a server that gives no access.
    pub fn setup(
        conn: &mut DbConnection,
        project_id: ProjectId,
        repository: Option<&SetupRepository>,
        issuer: Option<&GitHubActionsIssuer>,
        github: GitHubLinking,
        now: DateTime,
    ) -> Result<JsonSetupCi, HttpError> {
        QueryProjectSetup::find(conn, project_id)
            .and_then(|setup| {
                let setup = setup.as_ref();
                Self::of_setup(conn, project_id, setup, repository, issuer, github, now)
            })
            .map_err(|e| {
                let message =
                    format!("Failed to query the CI access of project with ID ({project_id})");
                issue_error(&message, &message, e)
            })
    }

    /// [`Self::setup`], for a caller that has the project's setup, or the one that it will have.
    pub(super) fn of_setup(
        conn: &mut DbConnection,
        project_id: ProjectId,
        setup: Option<&QueryProjectSetup>,
        repository: Option<&SetupRepository>,
        issuer: Option<&GitHubActionsIssuer>,
        github: GitHubLinking,
        now: DateTime,
    ) -> QueryResult<JsonSetupCi> {
        let newest = Self::newest(conn, project_id)?;
        let link = QueryLinkedRepository::get(conn, project_id)?;

        let live = newest.as_ref().filter(|access| access.is_live(now));
        let is_own_link = link.as_ref().is_some_and(|link| {
            repository.is_some_and(|own| own.is(link.repository_id, &link.full_name))
        });
        let is_own_access = |access: &Self| {
            issuer.is_some_and(|issuer| access.issuer == *issuer)
                && repository.is_some_and(|own| own.is(access.repository_id, &access.full_name))
        };
        // An access that ended says something of its own repository alone.
        let own_newest = newest.as_ref().filter(|access| is_own_access(access));
        let renamed = setup
            .zip(own_newest)
            .and_then(|(setup, access)| setup.renamed(access, now));
        let is_suspended = link
            .as_ref()
            .is_some_and(QueryLinkedRepository::is_suspended);

        let (access, reason) = if repository.is_none() || issuer.is_none() {
            (SetupCiAccess::Key, None)
        } else if live.is_some_and(|access| !is_own_access(access))
            || (link.is_some() && !is_own_link)
        {
            (SetupCiAccess::None, Some(SetupCiReason::OtherRepository))
        } else if live.is_some() && is_suspended {
            (SetupCiAccess::None, Some(SetupCiReason::Suspended))
        } else if renamed.is_some() {
            (SetupCiAccess::None, Some(SetupCiReason::Renamed))
        } else if live.is_some() {
            (SetupCiAccess::Granted, None)
        } else {
            match own_newest.map(|access| access.end_reason) {
                Some(None) => (SetupCiAccess::None, Some(SetupCiReason::Unused)),
                Some(Some(CiAccessEnd::Removed)) => {
                    (SetupCiAccess::None, Some(SetupCiReason::Removed))
                },
                Some(Some(CiAccessEnd::Uninstalled)) => {
                    (SetupCiAccess::None, Some(SetupCiReason::Uninstalled))
                },
                Some(Some(CiAccessEnd::OwnerChanged)) => {
                    (SetupCiAccess::None, Some(SetupCiReason::OwnerChanged))
                },
                // The access that replaced one is newer, so no newest one was replaced.
                Some(Some(CiAccessEnd::Replaced)) | None => (SetupCiAccess::Key, None),
            }
        };
        // The conditions under which the server takes a detached run's post.
        let job = if github == GitHubLinking::Available
            && is_own_link
            && link
                .as_ref()
                .is_some_and(QueryLinkedRepository::is_connected)
        {
            SetupCiJob::Detach
        } else {
            SetupCiJob::Wait
        };
        Ok(JsonSetupCi {
            access,
            reason,
            proven: live.is_some_and(|access| access.proved.is_some()),
            repository: renamed
                .filter(|_| reason == Some(SetupCiReason::Renamed))
                .or(live.map(|access| &access.full_name))
                .or(link.as_ref().map(|link| &link.full_name))
                .or(own_newest.map(|access| &access.full_name))
                .cloned(),
            job,
        })
    }

    pub fn into_json(
        self,
        conn: &mut DbConnection,
        host: &GitHubHost,
    ) -> Result<JsonCiAccess, HttpError> {
        let expiration = self.expiration();
        let Self {
            id: _,
            uuid,
            project_id,
            user_id,
            issuer: _,
            repository_id,
            owner_id: _,
            full_name,
            proved,
            created,
            last_used,
            ended,
            end_reason,
        } = self;
        let suspended = QueryLinkedRepository::get(conn, project_id)
            .map_err(resource_not_found_err!(LinkedRepository, project_id))?
            .is_some_and(|link| link.repository_id == repository_id && link.is_suspended());
        Ok(JsonCiAccess {
            uuid,
            url: host.repository(&full_name),
            repository: full_name,
            proven: proved,
            suspended,
            user: QueryUser::get(conn, user_id)?.into_pub_json(),
            created,
            last_used,
            expiration,
            ended,
            end_reason,
        })
    }
}

/// Whether the link shows that the repository has the name. An API key can make a link, so until a
/// job has used the access, the name that the person approved must be the link's own.
#[cfg(feature = "plus")]
fn proves(
    link: &QueryLinkedRepository,
    repository_id: GitHubRepositoryId,
    full_name: &GitHubRepositoryName,
    last_used: Option<DateTime>,
) -> bool {
    link.is_connected()
        && link.repository_id == repository_id
        && (last_used.is_some() || link.full_name.names_same(full_name))
}

#[cfg(feature = "plus")]
fn ended(reason: CiAccessEnd, now: DateTime) -> SetEnd {
    (
        schema::ci_access::ended.eq(Some(now)),
        schema::ci_access::end_reason.eq(Some(reason)),
    )
}

#[cfg(feature = "plus")]
type SetEnd = (
    Eq<schema::ci_access::ended, Option<DateTime>>,
    Eq<schema::ci_access::end_reason, Option<CiAccessEnd>>,
);

/// What a grant does with another repository that holds the project.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherRepository {
    /// It stays, and there is no grant.
    Keep,
    /// Its link and its access end.
    Replace,
}

/// The repository that holds the project, which is another one.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherRepositoryHeld {
    pub by: HeldBy,
    pub full_name: GitHubRepositoryName,
}

/// What ties a project to a repository.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldBy {
    Link,
    Access,
}

/// The rows that tie a project to a repository. A project that is not there yet has none.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Default)]
pub struct CiHolds {
    link: Option<QueryLinkedRepository>,
    /// The access that has not ended, which may have run out unused.
    access: Option<QueryCiAccess>,
}

#[cfg(feature = "plus")]
impl CiHolds {
    pub fn read(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<Self> {
        Ok(Self {
            link: QueryLinkedRepository::get(conn, project_id)?,
            access: QueryCiAccess::unended(conn, project_id)?,
        })
    }

    /// What holds the project for another repository, if anything does: its link, or else its access.
    fn by_other(
        &self,
        issuer: &GitHubActionsIssuer,
        repository_id: GitHubRepositoryId,
        now: DateTime,
    ) -> Option<OtherRepositoryHeld> {
        let Self { link, access } = self;
        let held = |by, full_name: &GitHubRepositoryName| OtherRepositoryHeld {
            by,
            full_name: full_name.clone(),
        };
        if let Some(link) = link
            && link.repository_id != repository_id
        {
            return Some(held(HeldBy::Link, &link.full_name));
        }
        access
            .as_ref()
            .filter(|access| access.is_live(now) && !access.is_of(issuer, repository_id))
            .map(|access| held(HeldBy::Access, &access.full_name))
    }

    /// The repository that a person approves for the project, if the server can tell which one it is, by
    /// the project's link and by what `read` says that GitHub shows to anyone. It asks the GitHub App
    /// nothing, and [`CiGrant::repository`] says when the link counts.
    pub fn repository(
        &self,
        context: &ApiContext,
        approved: &JsonNewCiAccess,
        read: Option<&GitHubRepositoryRead>,
    ) -> Option<GitHubRepositoryId> {
        let link = self
            .link
            .as_ref()
            .filter(|link| context.github_app.is_some() && link.is_connected());
        CiGrant::repository(approved, link, read)
    }

    /// Whether an approval of [`Self::repository`] gives it access to the project.
    pub fn allow(
        &self,
        context: &ApiContext,
        issuer: &GitHubActionsIssuer,
        approved: &JsonNewCiAccess,
        read: Option<&GitHubRepositoryRead>,
        now: DateTime,
    ) -> bool {
        self.repository(context, approved, read)
            .is_some_and(|repository_id| self.by_other(issuer, repository_id, now).is_none())
    }
}

/// A repository on the server's one GitHub that a project is set up for.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupRepository {
    /// None if the caller does not know it, and then the name alone counts.
    pub id: Option<GitHubRepositoryId>,
    pub name: GitHubRepositoryName,
}

#[cfg(feature = "plus")]
impl SetupRepository {
    fn is(&self, id: GitHubRepositoryId, name: &GitHubRepositoryName) -> bool {
        self.id
            .map_or_else(|| self.name.names_same(name), |own| own == id)
    }
}

#[cfg(feature = "plus")]
#[derive(Debug, Clone, diesel::Insertable)]
#[diesel(table_name = ci_access_table)]
pub struct InsertCiAccess {
    pub uuid: CiAccessUuid,
    pub project_id: ProjectId,
    pub user_id: UserId,
    pub issuer: GitHubActionsIssuer,
    pub repository_id: GitHubRepositoryId,
    pub owner_id: GitHubOwnerId,
    pub full_name: GitHubRepositoryName,
    pub proved: Option<DateTime>,
    pub created: DateTime,
}

#[cfg(feature = "plus")]
impl InsertCiAccess {
    pub fn new(
        project_id: ProjectId,
        grant: CiGrant,
        proved: Option<DateTime>,
        now: DateTime,
    ) -> Self {
        let CiGrant {
            user_id,
            issuer,
            repository_id,
            owner_id,
            full_name,
        } = grant;
        Self {
            uuid: CiAccessUuid::new(),
            project_id,
            user_id,
            issuer,
            repository_id,
            owner_id,
            full_name,
            proved,
            created: now,
        }
    }

    fn insert(self, conn: &mut DbConnection) -> QueryResult<QueryCiAccess> {
        diesel::insert_into(schema::ci_access::table)
            .values(self)
            .execute(conn)?;
        let id: CiAccessId = diesel::select(last_insert_rowid()).get_result(conn)?;
        schema::ci_access::table
            .find(id)
            .select(QueryCiAccess::as_select())
            .first(conn)
    }
}

/// What the server knows about the repository that a person approved.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiGrant {
    /// Who approved it.
    pub user_id: UserId,
    pub issuer: GitHubActionsIssuer,
    pub repository_id: GitHubRepositoryId,
    pub owner_id: GitHubOwnerId,
    pub full_name: GitHubRepositoryName,
}

/// What [`CiGrant::read`] knows about the approved repository.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiGrantRead {
    pub grant: CiGrant,
    /// Whether GitHub answered for the repository, so the grant has its name of today. If not, all of
    /// the grant is what the person said.
    pub is_answered: bool,
}

#[cfg(feature = "plus")]
impl CiGrant {
    /// Whose tokens the server takes, or why it gives no repository access.
    pub async fn issuer(
        context: &ApiContext,
    ) -> Result<Result<GitHubActionsIssuer, NoCiGrant>, HttpError> {
        let actions = &context.github_actions;
        Ok(if is_loopback(&context.console_url) {
            Err(NoCiGrant::ConsoleUrlLocal)
        } else if context.has_github_license(actions.host()).await? {
            Ok(actions.issuer().clone())
        } else {
            Err(NoCiGrant::LicenseMissing)
        })
    }

    /// The same, or why the server could check no job's token now, so that an access could never work.
    pub async fn usable_issuer(
        context: &ApiContext,
        now: DateTime,
    ) -> Result<Result<GitHubActionsIssuer, NoCiGrant>, HttpError> {
        let issuer = Self::issuer(context).await?;
        Ok(
            if issuer.is_ok() && context.github_actions.read_keys(now).await.is_err() {
                Err(NoCiGrant::GitHubUnreachable)
            } else {
                issuer
            },
        )
    }

    /// The repository that an approval gives access, if it gives one, by the project's connected link
    /// as it is stored and by what GitHub shows to anyone. This is [`Self::read`] with no request, so a
    /// link that is stored with another name counts too when it has the claimed ID: its repository may
    /// have the approved name now. With no claimed ID, only [`Self::read`] can tell.
    pub fn repository(
        approved: &JsonNewCiAccess,
        link: Option<&QueryLinkedRepository>,
        read: Option<&GitHubRepositoryRead>,
    ) -> Option<GitHubRepositoryId> {
        let named = link.map(|link| (link, &link.full_name));
        match ApprovedBy::judge(approved, named, read) {
            ApprovedBy::Link | ApprovedBy::OtherName => link.map(|link| link.repository_id),
            ApprovedBy::Read(read) => read
                .full_name
                .has_owner_of(&approved.repository)
                .then_some(read.id),
            ApprovedBy::Claims(repository_id, _) => Some(repository_id),
            ApprovedBy::Nothing => None,
        }
    }

    /// What the server knows about the approved repository, once it has asked GitHub, so no
    /// transaction may hold this. There is no project yet for one that the caller will make.
    pub async fn read(
        context: &ApiContext,
        project_id: Option<ProjectId>,
        query_user: &QueryUser,
        approved: &JsonNewCiAccess,
    ) -> Result<Result<CiGrantRead, NoCiGrant>, HttpError> {
        let now = context.clock.now();
        let issuer = match Self::usable_issuer(context, now).await? {
            Ok(issuer) => issuer,
            Err(reason) => return Ok(Err(reason)),
        };
        let grant = |repository_id, owner_id, full_name, is_answered| CiGrantRead {
            grant: Self {
                user_id: query_user.id,
                issuer: issuer.clone(),
                repository_id,
                owner_id,
                full_name,
            },
            is_answered,
        };
        // The person approved an owner by its name, and GitHub says who has the repository now.
        let grant_as_now = |repository_id, owner_id, full_name: GitHubRepositoryName| {
            if full_name.has_owner_of(&approved.repository) {
                Ok(grant(repository_id, owner_id, full_name, true))
            } else {
                Err(NoCiGrant::RepositoryMoved(GitHubRepositoryNow {
                    id: repository_id,
                    owner_id,
                    full_name,
                }))
            }
        };

        let link = match project_id {
            Some(project_id) => read_link(context, project_id, now).await?,
            None => LinkRead::Nothing,
        };
        let linked = if let LinkRead::Repository(linked) = &link {
            Some(linked)
        } else {
            None
        };
        let has_name =
            linked.is_some_and(|linked| linked.full_name.names_same(&approved.repository));
        let read = if has_name {
            None
        } else {
            let actions = &context.github_actions;
            let asker = query_user.uuid.into();
            let Ok(read) = actions
                .read_repository(now, asker, &approved.repository)
                .await
            else {
                return Ok(Err(NoCiGrant::GitHubUnreachable));
            };
            read
        };
        // Not before GitHub's answer: the person tries again after none, and the link must then
        // still have the name that they approved.
        if let Some(linked) = linked {
            linked.write_full_name(context).await?;
        }

        let named = linked.map(|linked| (&linked.link, &linked.full_name));
        let of_link = |linked: &LinkedNow| {
            let full_name = linked.full_name.clone();
            grant_as_now(linked.link.repository_id, linked.owner_id, full_name)
        };
        Ok(
            match (ApprovedBy::judge(approved, named, read.as_ref()), linked) {
                (ApprovedBy::Link, Some(linked)) => of_link(linked),
                (ApprovedBy::Read(read), _) => {
                    grant_as_now(read.id, read.owner_id, read.full_name.clone())
                },
                // The name of a new owner is told all the same.
                (ApprovedBy::OtherName, Some(linked)) => {
                    of_link(linked).and(Err(NoCiGrant::LinkedByAnotherName))
                },
                (ApprovedBy::Claims(repository_id, owner_id), _) => {
                    if let LinkRead::Unanswered(link) = &link
                        && link.repository_id == repository_id
                        && !link.full_name.names_same(&approved.repository)
                    {
                        // Only the app knows whether the repository has the approved name again.
                        Err(NoCiGrant::GitHubUnreachable)
                    } else {
                        let full_name = approved.repository.clone();
                        Ok(grant(repository_id, owner_id, full_name, false))
                    }
                },
                (ApprovedBy::Link | ApprovedBy::OtherName | ApprovedBy::Nothing, _) => {
                    Err(match link {
                        LinkRead::Repository(_) => NoCiGrant::LinkedByAnotherName,
                        LinkRead::Nothing => NoCiGrant::RepositoryUnreadable,
                        LinkRead::Unanswered(_) => NoCiGrant::GitHubUnreachable,
                    })
                },
            },
        )
    }
}

/// What tells which repository a person approved.
#[cfg(feature = "plus")]
enum ApprovedBy<'r> {
    /// The project's link, whose repository has the approved name, or had it until this read.
    Link,
    /// What GitHub shows to anyone, which can have the name of another owner.
    Read(&'r GitHubRepositoryRead),
    /// The IDs of the request, which nobody checked.
    Claims(GitHubRepositoryId, GitHubOwnerId),
    /// The claimed ID alone: the link is to that repository, and has another name than the approved
    /// one. If that is its name of today, the approved one is old or wrong, and no job shows it.
    OtherName,
    Nothing,
}

#[cfg(feature = "plus")]
impl<'r> ApprovedBy<'r> {
    /// `link` is the project's connected link, with the name that its repository has now. `read` is
    /// none for a repository that is private or that is not there, and only then do the claimed IDs
    /// count.
    fn judge(
        approved: &JsonNewCiAccess,
        link: Option<(&QueryLinkedRepository, &GitHubRepositoryName)>,
        read: Option<&'r GitHubRepositoryRead>,
    ) -> Self {
        let name = &approved.repository;
        if link.is_some_and(|(_, full_name)| full_name.names_same(name)) {
            return Self::Link;
        }
        if let Some(read) = read {
            return Self::Read(read);
        }
        let claims = approved.repository_id.zip(approved.owner_id);
        if let Some((link, _)) = link
            && claims.is_none_or(|(repository_id, _)| repository_id == link.repository_id)
        {
            if link.full_name.names_same(name) {
                // GitHub gave the link the approved name with this ID, so the repository was
                // renamed.
                return Self::Link;
            }
            if claims.is_some() {
                return Self::OtherName;
            }
        }
        claims.map_or(Self::Nothing, |(repository_id, owner_id)| {
            Self::Claims(repository_id, owner_id)
        })
    }
}

/// What the GitHub App says of the project's linked repository.
#[cfg(feature = "plus")]
enum LinkRead {
    Repository(LinkedNow),
    /// The app can read no repository of the project, and a retry would not change that.
    Nothing,
    /// GitHub did not say what this link's repository is now, and a retry may tell.
    Unanswered(QueryLinkedRepository),
}

/// The project's linked repository as it is now.
#[cfg(feature = "plus")]
struct LinkedNow {
    /// The link as it was read, with the name that it had until now.
    link: QueryLinkedRepository,
    owner_id: GitHubOwnerId,
    full_name: GitHubRepositoryName,
}

#[cfg(feature = "plus")]
impl LinkedNow {
    /// Give the link the name that its repository has now.
    async fn write_full_name(&self, context: &ApiContext) -> Result<(), HttpError> {
        let Self {
            link,
            owner_id: _,
            full_name,
        } = self;
        if link.full_name != *full_name {
            link.write_full_name(
                write_conn!(context),
                context.github_actions.host(),
                full_name,
            )
            .map_err(resource_conflict_err!(LinkedRepository, link.project_id))?;
        }
        Ok(())
    }
}

/// The project's linked repository as the GitHub App sees it now.
#[cfg(feature = "plus")]
async fn read_link(
    context: &ApiContext,
    project_id: ProjectId,
    now: DateTime,
) -> Result<LinkRead, HttpError> {
    let Some(app) = &context.github_app else {
        return Ok(LinkRead::Nothing);
    };
    let link = QueryLinkedRepository::get_connected(auth_conn!(context), project_id)
        .map_err(resource_not_found_err!(LinkedRepository, project_id))?;
    let Some(link) = link else {
        return Ok(LinkRead::Nothing);
    };
    let minted = app
        .mint_read(now, link.installation_id, link.repository_id)
        .await;
    let (owner_id, full_name) = match minted {
        Ok(GitHubReadToken {
            owner_id,
            full_name,
            ..
        }) => (owner_id, full_name),
        // The installation is gone, or it lost the repository or lacks the permission.
        Err(GitHubAppError::Mint(
            GitHubApiError::NotFound
            | GitHubApiError::RepositoryInaccessible
            | GitHubApiError::PermissionsNotGranted,
        )) => return Ok(LinkRead::Nothing),
        Err(_) => return Ok(LinkRead::Unanswered(link)),
    };
    Ok(LinkRead::Repository(LinkedNow {
        link,
        owner_id,
        full_name,
    }))
}

/// The number of the job's pull request, which GitHub signs for this one event alone.
#[cfg(feature = "plus")]
fn pull_request(job: &GitHubActionsClaims) -> Option<PullRequestNumber> {
    if job.event_name.as_ref() != PULL_REQUEST_EVENT {
        return None;
    }
    let number = job
        .git_ref
        .as_ref()
        .strip_prefix("refs/pull/")?
        .strip_suffix("/merge")?;
    number.parse::<u64>().ok()?.try_into().ok()
}

/// Whether the URL names the server's own machine, as the console URL of many servers does.
#[cfg(feature = "plus")]
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.');
            domain == "localhost" || domain.ends_with(".localhost")
        },
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.to_canonical().is_loopback(),
        None => false,
    }
}

/// Why the server gives the repository no access, so that its CI needs a key.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoCiGrant {
    /// The console URL is a loopback address, which other servers have too.
    ConsoleUrlLocal,
    /// A GitHub Enterprise Server needs a license.
    LicenseMissing,
    GitHubUnreachable,
    /// GitHub shows no such repository, and the request does not have both of its IDs.
    RepositoryUnreadable,
    /// The same, and the project is linked to a repository that the app can read, which has another
    /// name.
    LinkedByAnotherName,
    /// GitHub has the approved repository under this name now, of another owner.
    RepositoryMoved(GitHubRepositoryNow),
}

/// A repository as GitHub names it now.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRepositoryNow {
    pub id: GitHubRepositoryId,
    pub owner_id: GitHubOwnerId,
    pub full_name: GitHubRepositoryName,
}

#[cfg(feature = "plus")]
impl GitHubRepositoryNow {
    /// The repository that GitHub signed for the job.
    fn of_job(job: &GitHubActionsClaims) -> Self {
        Self {
            id: job.repository_id,
            owner_id: job.owner_id,
            full_name: job.repository.clone(),
        }
    }
}

/// Why the server gives a job no token.
#[cfg(feature = "plus")]
#[derive(Debug)]
pub enum NoCiToken {
    /// The project is public and nobody claimed it, so a run needs no credential.
    Unclaimed,
    /// The job sent no token of GitHub's.
    TokenMissing,
    TokenRefused(GitHubActionsError),
    /// The console URL is a loopback address, which other servers have too.
    ConsoleUrlLocal,
    /// The project has no live access of the repository, or there is no such project.
    NotFound {
        repository: GitHubRepositoryName,
        repository_id: GitHubRepositoryId,
    },
    /// A GitHub Enterprise Server needs a license.
    LicenseMissing,
    EventRefused(NonEmpty),
    /// The repository, under its name now, has another owner than when a person approved it.
    OwnerChanged(GitHubRepositoryName),
    /// The access's first job runs in a repository with another name than the approved one.
    NameMismatch {
        approved: GitHubRepositoryName,
        repository: GitHubRepositoryName,
    },
    /// The GitHub App of the project's link is suspended.
    Suspended,
}

#[cfg(feature = "plus")]
impl NoCiToken {
    pub fn not_found(job: &GitHubActionsClaims) -> Self {
        Self::NotFound {
            repository: job.repository.clone(),
            repository_id: job.repository_id,
        }
    }
}

#[cfg(all(feature = "plus", feature = "otel"))]
impl From<&NoCiToken> for bencher_otel::CiTokenRefusalReason {
    fn from(reason: &NoCiToken) -> Self {
        match reason {
            NoCiToken::Unclaimed => Self::Unclaimed,
            NoCiToken::TokenRefused(GitHubActionsError::Issuer(_)) => Self::IssuerRefused,
            NoCiToken::TokenRefused(GitHubActionsError::KeySet(_)) => Self::GitHubUnreachable,
            NoCiToken::TokenMissing | NoCiToken::TokenRefused(_) => Self::TokenInvalid,
            NoCiToken::ConsoleUrlLocal => Self::ConsoleUrlLocal,
            NoCiToken::NotFound { .. } => Self::NotFound,
            NoCiToken::LicenseMissing => Self::LicenseMissing,
            NoCiToken::EventRefused(_) => Self::EventRefused,
            NoCiToken::OwnerChanged(_) => Self::OwnerChanged,
            NoCiToken::NameMismatch { .. } => Self::NameMismatch,
            NoCiToken::Suspended => Self::Suspended,
        }
    }
}

#[cfg(feature = "plus")]
crate::macros::typed_id::typed_id!(CiTokenId);

/// A token that a job got through an access.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq, diesel::Queryable, diesel::Selectable)]
#[diesel(table_name = ci_token_table)]
pub struct QueryCiToken {
    pub id: CiTokenId,
    pub ci_access_id: CiAccessId,
    pub token_hash: CiTokenHash,
    /// The pull request that GitHub says the job runs for.
    pub pull_request: Option<PullRequestNumber>,
    pub created: DateTime,
    pub expiration: DateTime,
}

#[cfg(feature = "plus")]
impl QueryCiToken {
    /// The token and its access, whether either still works or not. A deleted project has none.
    pub fn from_hash(
        conn: &mut DbConnection,
        token_hash: &CiTokenHash,
    ) -> QueryResult<(Self, QueryCiAccess)> {
        schema::ci_token::table
            .inner_join(schema::ci_access::table.inner_join(schema::project::table))
            .filter(schema::ci_token::token_hash.eq(token_hash))
            .filter(schema::project::deleted.is_null())
            .select((Self::as_select(), QueryCiAccess::as_select()))
            .first(conn)
    }

    pub fn is_expired(&self, now: DateTime) -> bool {
        self.expiration.timestamp() <= now.timestamp()
    }

    /// Delete the expired tokens of every access, of the [`EXPIRED_BATCH`] oldest ones. Each exchange
    /// adds 1 and deletes more, so none of a backlog stays, and the writer is never held for long.
    fn delete_expired(conn: &mut DbConnection, now: DateTime) -> QueryResult<usize> {
        // Every token lives equally long, so the oldest ones expire first.
        let oldest = diesel::alias!(schema::ci_token as oldest);
        let batch = oldest
            .order(oldest.field(schema::ci_token::id))
            .limit(EXPIRED_BATCH)
            .select(oldest.field(schema::ci_token::id));
        diesel::delete(
            schema::ci_token::table
                .filter(schema::ci_token::id.eq_any(batch))
                .filter(schema::ci_token::expiration.le(now)),
        )
        .execute(conn)
    }
}

#[cfg(feature = "plus")]
#[derive(Debug, Clone, diesel::Insertable)]
#[diesel(table_name = ci_token_table)]
pub struct InsertCiToken {
    pub ci_access_id: CiAccessId,
    pub token_hash: CiTokenHash,
    pub pull_request: Option<PullRequestNumber>,
    pub created: DateTime,
    pub expiration: DateTime,
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use bencher_json::{
        CiToken, CiTokenHash, DateTime, GitHubActionsIssuer, GitHubRepositoryName,
        PullRequestNumber,
        project::{
            ci::{CiAccessEnd, JsonSetupCi, SetupCiAccess, SetupCiJob, SetupCiReason},
            github::{LinkedRepositoryReason, LinkedRepositoryStatus},
        },
    };
    use chrono::Duration;
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, QueryResult, RunQueryDsl as _,
        SelectableHelper as _, SqliteConnection,
        result::{DatabaseErrorKind, Error},
    };
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{
        CiAccessId, CiGrant, CiTokenId, EXPIRED_BATCH, HeldBy, InsertCiAccess, InsertCiToken,
        OtherRepository, OtherRepositoryHeld, QueryCiAccess, QueryCiToken, SetupRepository,
        is_loopback,
    };
    use crate::{
        macros::sql::last_insert_rowid,
        model::{
            project::{
                ProjectId, github_link::GitHubLinking, linked_repository::QueryLinkedRepository,
            },
            user::UserId,
        },
        schema,
        test_util::{create_base_entities, setup_test_db},
    };

    const NOW: DateTime = DateTime::TEST;

    fn seconds(secs: i64) -> DateTime {
        NOW + Duration::seconds(secs)
    }

    fn create_user(conn: &mut SqliteConnection) -> UserId {
        diesel::insert_into(schema::user::table)
            .values((
                schema::user::uuid.eq("00000000-0000-0000-0000-000000000030"),
                schema::user::name.eq("Test User"),
                schema::user::slug.eq("test-user"),
                schema::user::email.eq("test@example.com"),
                schema::user::time_zone.eq("UTC"),
                schema::user::digest.eq(0),
                schema::user::digest_hour.eq(0),
                schema::user::digest_through.eq(0i64),
                schema::user::admin.eq(false),
                schema::user::locked.eq(false),
                schema::user::created.eq(NOW),
                schema::user::modified.eq(NOW),
            ))
            .execute(conn)
            .unwrap();
        diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap()
    }

    /// A database with a project, and what its user approves for it.
    fn setup() -> (SqliteConnection, ProjectId, CiGrant) {
        let mut conn = setup_test_db();
        let project_id = create_base_entities(&mut conn).project_id;
        let grant = CiGrant {
            user_id: create_user(&mut conn),
            issuer: issuer("https://token.actions.githubusercontent.com"),
            repository_id: 1_296_269.try_into().unwrap(),
            owner_id: 583_231.try_into().unwrap(),
            full_name: "Octo-Cat/hello.world".parse().unwrap(),
        };
        (conn, project_id, grant)
    }

    fn issuer(issuer: &str) -> GitHubActionsIssuer {
        issuer.parse().unwrap()
    }

    fn insert_access(
        conn: &mut SqliteConnection,
        access: InsertCiAccess,
    ) -> QueryResult<QueryCiAccess> {
        diesel::insert_into(schema::ci_access::table)
            .values(access)
            .execute(conn)?;
        let id: CiAccessId = diesel::select(last_insert_rowid()).get_result(conn)?;
        schema::ci_access::table
            .find(id)
            .select(QueryCiAccess::as_select())
            .first(conn)
    }

    fn insert(
        conn: &mut SqliteConnection,
        project_id: ProjectId,
        grant: &CiGrant,
    ) -> QueryResult<QueryCiAccess> {
        insert_access(
            conn,
            InsertCiAccess::new(project_id, grant.clone(), None, NOW),
        )
    }

    fn end(conn: &mut SqliteConnection, id: CiAccessId, reason: CiAccessEnd) {
        diesel::update(schema::ci_access::table.find(id))
            .set((
                schema::ci_access::ended.eq(NOW),
                schema::ci_access::end_reason.eq(reason),
            ))
            .execute(conn)
            .unwrap();
    }

    fn insert_token(
        conn: &mut SqliteConnection,
        ci_access_id: CiAccessId,
        token: &CiToken,
        pull_request: Option<PullRequestNumber>,
    ) -> QueryResult<QueryCiToken> {
        diesel::insert_into(schema::ci_token::table)
            .values(InsertCiToken {
                ci_access_id,
                token_hash: CiTokenHash::from(token),
                pull_request,
                created: seconds(1),
                expiration: seconds(901),
            })
            .execute(conn)?;
        let id: CiTokenId = diesel::select(last_insert_rowid()).get_result(conn)?;
        schema::ci_token::table
            .find(id)
            .select(QueryCiToken::as_select())
            .first(conn)
    }

    fn is_unique_violation<T>(result: &QueryResult<T>) -> bool {
        matches!(
            result,
            Err(Error::DatabaseError(DatabaseErrorKind::UniqueViolation, _))
        )
    }

    // Kills a column that stores or answers another one's value, and an issuer that the database
    // changes.
    #[test]
    fn an_access_reads_back_as_the_person_gave_it() {
        let (mut conn, project_id, grant) = setup();
        for issuer in [
            grant.issuer.clone(),
            issuer("https://github.example.com:8443/enterprise/_services/token"),
        ] {
            let grant = CiGrant {
                issuer,
                ..grant.clone()
            };
            let new = InsertCiAccess::new(project_id, grant.clone(), Some(seconds(1)), seconds(2));
            let uuid = new.uuid;

            let access = insert_access(&mut conn, new).unwrap();

            assert_eq!(
                access,
                QueryCiAccess {
                    id: access.id,
                    uuid,
                    project_id,
                    user_id: grant.user_id,
                    issuer: grant.issuer,
                    repository_id: grant.repository_id,
                    owner_id: grant.owner_id,
                    full_name: grant.full_name,
                    proved: Some(seconds(1)),
                    created: seconds(2),
                    last_used: None,
                    ended: None,
                    end_reason: None,
                }
            );
            end(&mut conn, access.id, CiAccessEnd::Replaced);
        }
    }

    // Kills a project with 2 accesses that have not ended, also of 2 repositories and once a job
    // has used the first, and an ended one that stands in the way of the next.
    #[test]
    fn a_project_has_one_access_that_has_not_ended() {
        let (mut conn, project_id, grant) = setup();
        let other_repository = CiGrant {
            repository_id: 1_296_270.try_into().unwrap(),
            ..grant.clone()
        };
        for (last_used, second, reason) in [
            (None, &grant, CiAccessEnd::Removed),
            (None, &other_repository, CiAccessEnd::Replaced),
            (Some(NOW), &grant, CiAccessEnd::Removed),
            (Some(NOW), &other_repository, CiAccessEnd::Replaced),
        ] {
            let access = insert(&mut conn, project_id, &grant).unwrap();
            diesel::update(schema::ci_access::table.find(access.id))
                .set(schema::ci_access::last_used.eq(last_used))
                .execute(&mut conn)
                .unwrap();

            let second = insert(&mut conn, project_id, second);

            assert!(is_unique_violation(&second), "{second:?}");
            end(&mut conn, access.id, reason);
        }
    }

    // Kills 2 accesses that share a UUID, which would each answer for the other.
    #[test]
    fn a_uuid_names_one_access() {
        let (mut conn, project_id, grant) = setup();
        let new = InsertCiAccess::new(project_id, grant, None, NOW);
        let access = insert_access(&mut conn, new.clone()).unwrap();
        end(&mut conn, access.id, CiAccessEnd::Replaced);

        let second = insert_access(&mut conn, new);

        assert!(is_unique_violation(&second), "{second:?}");
    }

    // Kills a reason stored as another one's number, which every row that ended before would then
    // have.
    #[test]
    fn each_end_reason_keeps_its_number() {
        let (mut conn, project_id, grant) = setup();
        for (reason, number) in [
            (CiAccessEnd::Removed, 0),
            (CiAccessEnd::Replaced, 1),
            (CiAccessEnd::Uninstalled, 2),
            (CiAccessEnd::OwnerChanged, 3),
        ] {
            let access = insert(&mut conn, project_id, &grant).unwrap();
            end(&mut conn, access.id, reason);

            let ended: QueryCiAccess = schema::ci_access::table
                .filter(schema::ci_access::end_reason.eq(diesel::dsl::sql::<
                    diesel::sql_types::Nullable<diesel::sql_types::Integer>,
                >(&number.to_string())))
                .select(QueryCiAccess::as_select())
                .first(&mut conn)
                .unwrap();

            assert_eq!(
                (ended.id, ended.ended, ended.end_reason),
                (access.id, Some(NOW), Some(reason))
            );
        }
    }

    // Kills a reason that this server does not know read as one that it does.
    #[test]
    fn an_unknown_end_reason_is_an_error() {
        let (mut conn, project_id, grant) = setup();
        let access = insert(&mut conn, project_id, &grant).unwrap();
        end(&mut conn, access.id, CiAccessEnd::Removed);
        diesel::sql_query("UPDATE ci_access SET end_reason = 4")
            .execute(&mut conn)
            .unwrap();

        let read = schema::ci_access::table
            .select(QueryCiAccess::as_select())
            .first(&mut conn);

        assert!(
            matches!(read, Err(Error::DeserializationError(_))),
            "{read:?}"
        );
    }

    // Kills an access that ended for no reason, and one with a reason that has not ended.
    #[test]
    fn an_end_and_its_reason_come_together() {
        let (mut conn, project_id, grant) = setup();
        let access = insert(&mut conn, project_id, &grant).unwrap();
        let row = schema::ci_access::table.find(access.id);

        for refused in [
            diesel::update(row)
                .set(schema::ci_access::ended.eq(NOW))
                .execute(&mut conn),
            diesel::update(row)
                .set(schema::ci_access::end_reason.eq(CiAccessEnd::Removed))
                .execute(&mut conn),
        ] {
            assert!(
                matches!(
                    refused,
                    Err(Error::DatabaseError(DatabaseErrorKind::CheckViolation, _))
                ),
                "{refused:?}"
            );
        }
    }

    // Kills an unused access that dies a second before or after its 7 days, a used one that dies at
    // all, and an ended one that works.
    #[test]
    fn an_access_dies_after_seven_days_with_no_use() {
        const WEEK: i64 = 7 * 24 * 60 * 60;
        let (mut conn, project_id, grant) = setup();
        let unused = insert(&mut conn, project_id, &grant).unwrap();
        let used = QueryCiAccess {
            last_used: Some(NOW),
            ..unused.clone()
        };
        let ended = |access: &QueryCiAccess| QueryCiAccess {
            ended: Some(NOW),
            end_reason: Some(CiAccessEnd::Removed),
            ..access.clone()
        };

        assert_eq!(unused.expiration(), Some(seconds(WEEK)));
        assert_eq!(used.expiration(), None);
        for (now, unused_is_live) in [
            (0, true),
            (WEEK - 1, true),
            (WEEK, false),
            (WEEK + 1, false),
        ] {
            let now = seconds(now);
            assert_eq!(unused.is_live(now), unused_is_live, "{now}");
            assert!(used.is_live(now), "{now}");
            assert!(!ended(&unused).is_live(now), "{now}");
            assert!(!ended(&used).is_live(now), "{now}");
        }
    }

    // Kills a token stored as itself, a column that stores or answers another one's value, and 2
    // rows for 1 token.
    #[test]
    fn a_token_is_stored_as_its_hash() {
        let (mut conn, project_id, grant) = setup();
        let access = insert(&mut conn, project_id, &grant).unwrap();
        let token: CiToken = "bencher_ci_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh".parse().unwrap();
        let pull_request = Some(PullRequestNumber::try_from(1842).unwrap());

        let stored = insert_token(&mut conn, access.id, &token, pull_request).unwrap();

        let hash: String = schema::ci_token::table
            .select(schema::ci_token::token_hash)
            .first(&mut conn)
            .unwrap();
        assert_eq!(
            hash,
            "4b4223824cf607fdbe7707d8cd56f701136d337adb5155c9896c574789fd24eb"
        );
        assert_eq!(
            stored,
            QueryCiToken {
                id: stored.id,
                ci_access_id: access.id,
                token_hash: CiTokenHash::from(&token),
                pull_request,
                created: seconds(1),
                expiration: seconds(901),
            }
        );
        let second = insert_token(&mut conn, access.id, &token, None);
        assert!(is_unique_violation(&second), "{second:?}");
    }

    // Kills a sweep that holds the writer for a whole backlog, one that leaves some of it for good, and
    // one that takes a token which still works.
    #[test]
    fn a_backlog_of_expired_tokens_goes_in_batches() {
        let (mut conn, project_id, grant) = setup();
        let access = insert(&mut conn, project_id, &grant).unwrap();
        let mut insert = |expiration: DateTime| {
            diesel::insert_into(schema::ci_token::table)
                .values(InsertCiToken {
                    ci_access_id: access.id,
                    token_hash: CiTokenHash::from(&CiToken::generate()),
                    pull_request: None,
                    created: seconds(1),
                    expiration,
                })
                .execute(&mut conn)
                .unwrap();
        };
        for _ in 0..=EXPIRED_BATCH {
            insert(seconds(901));
        }
        insert(seconds(902));

        let deleted =
            [(); 3].map(|()| QueryCiToken::delete_expired(&mut conn, seconds(901)).unwrap());
        assert_eq!(deleted, [usize::try_from(EXPIRED_BATCH).unwrap(), 1, 0]);
        let left: Vec<DateTime> = schema::ci_token::table
            .select(schema::ci_token::expiration)
            .load(&mut conn)
            .unwrap();
        assert_eq!(left, [seconds(902)]);
    }

    // Kills a token that outlives its access, and an access that outlives its project.
    #[test]
    fn a_deleted_project_takes_its_accesses_and_their_tokens() {
        let (mut conn, project_id, grant) = setup();
        let access = insert(&mut conn, project_id, &grant).unwrap();
        insert_token(&mut conn, access.id, &CiToken::generate(), None).unwrap();

        diesel::delete(schema::project::table.find(project_id))
            .execute(&mut conn)
            .unwrap();

        let accesses: i64 = schema::ci_access::table
            .count()
            .get_result(&mut conn)
            .unwrap();
        let tokens: i64 = schema::ci_token::table
            .count()
            .get_result(&mut conn)
            .unwrap();
        assert_eq!((accesses, tokens), (0, 0));
    }

    // Kills an access that ends, or that has nobody who gave it, once that user is deleted.
    #[test]
    fn a_user_who_gave_an_access_cannot_be_deleted() {
        let (mut conn, project_id, grant) = setup();
        let access = insert(&mut conn, project_id, &grant).unwrap();

        let deleted = diesel::delete(schema::user::table.find(grant.user_id)).execute(&mut conn);

        assert!(
            matches!(
                deleted,
                Err(Error::DatabaseError(
                    DatabaseErrorKind::ForeignKeyViolation,
                    _
                ))
            ),
            "{deleted:?}"
        );
        let kept = schema::ci_access::table
            .select(QueryCiAccess::as_select())
            .first(&mut conn);
        assert_eq!(kept, Ok(access));
    }

    const DAY: i64 = 24 * 60 * 60;
    const REPOSITORY: u64 = 1_296_269;
    const OTHER_REPOSITORY: u64 = 1_296_270;
    const OWNER: u64 = 583_231;
    const NAME: &str = "Octo-Cat/hello.world";
    const OTHER_NAME: &str = "octo-cat/other";
    /// The same name under another owner.
    const OTHER_OWNER_NAME: &str = "hubot/hello.world";
    const GITHUB_COM: &str = "https://token.actions.githubusercontent.com";
    const ENTERPRISE: &str = "https://github.example.com/_services/token";

    const CONNECTED: Status = (LinkedRepositoryStatus::Connected, None);
    const SUSPENDED: Status = (
        LinkedRepositoryStatus::Disconnected,
        Some(LinkedRepositoryReason::Suspended),
    );
    const UNINSTALLED: Status = (
        LinkedRepositoryStatus::Disconnected,
        Some(LinkedRepositoryReason::Uninstalled),
    );

    type Status = (LinkedRepositoryStatus, Option<LinkedRepositoryReason>);

    fn name(name: &str) -> GitHubRepositoryName {
        name.parse().unwrap()
    }

    fn link(
        conn: &mut SqliteConnection,
        project_id: ProjectId,
        repository: u64,
        full_name: &str,
        (status, reason): Status,
    ) {
        let user_id = schema::user::table
            .select(schema::user::id)
            .first(conn)
            .unwrap();
        QueryLinkedRepository {
            status,
            reason,
            ..QueryLinkedRepository::connected(
                project_id,
                2048.try_into().unwrap(),
                repository.try_into().unwrap(),
                name(full_name),
                user_id,
                NOW,
            )
        }
        .replace(conn)
        .unwrap();
    }

    /// Another project of the same organization.
    fn create_project(conn: &mut SqliteConnection, uuid: &str) -> ProjectId {
        diesel::sql_query(format!(
            "INSERT INTO project (uuid, organization_id, name, slug, visibility, created, modified)
             SELECT '{uuid}', organization_id, '{uuid}', '{uuid}', visibility, created, modified
             FROM project LIMIT 1"
        ))
        .execute(conn)
        .unwrap();
        diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap()
    }

    fn accesses(conn: &mut SqliteConnection) -> Vec<QueryCiAccess> {
        schema::ci_access::table
            .order(schema::ci_access::id)
            .select(QueryCiAccess::as_select())
            .load(conn)
            .unwrap()
    }

    /// The access that the project has before a grant.
    #[derive(Debug, Clone, Copy)]
    struct Before {
        issuer: &'static str,
        repository: u64,
        owner: u64,
        name: &'static str,
        age: i64,
        used: bool,
        proved: bool,
    }

    const UNUSED: Before = Before {
        issuer: GITHUB_COM,
        repository: REPOSITORY,
        owner: OWNER,
        name: NAME,
        age: DAY,
        used: false,
        proved: false,
    };
    const USED: Before = Before {
        used: true,
        ..UNUSED
    };
    const EXPIRED: Before = Before {
        age: 7 * DAY,
        ..UNUSED
    };

    impl Before {
        fn insert(self, conn: &mut SqliteConnection, project_id: ProjectId, user_id: UserId) {
            let created = seconds(-self.age);
            let grant = CiGrant {
                user_id,
                issuer: issuer(self.issuer),
                repository_id: self.repository.try_into().unwrap(),
                owner_id: self.owner.try_into().unwrap(),
                full_name: name(self.name),
            };
            let access = insert_access(
                conn,
                InsertCiAccess::new(project_id, grant, self.proved.then_some(created), created),
            )
            .unwrap();
            diesel::update(schema::ci_access::table.find(access.id))
                .set(schema::ci_access::last_used.eq(self.used.then_some(created)))
                .execute(conn)
                .unwrap();
        }
    }

    /// What a grant leaves behind.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum After {
        /// Nothing changed, for the repository that holds the project.
        Held(HeldBy, &'static str),
        /// A new row, and why the one before it ended.
        New {
            ended: Option<CiAccessEnd>,
            proved: bool,
        },
        /// The row from before, with its proof.
        Same { proved: Option<i64> },
    }

    const fn new(ended: Option<CiAccessEnd>) -> After {
        After::New {
            ended,
            proved: false,
        }
    }

    // Kills each row of what a grant does with what the project has: a refusal that changes
    // anything or that names the wrong repository, a grant that keeps another repository's link or
    // access, an unused access whose 7 days do not start again, a used one that a grant replaces, a
    // new owner that the old row keeps, and a proof by a link that proves nothing.
    #[test]
    #[expect(clippy::too_many_lines, reason = "one table")]
    fn a_grant_follows_what_the_project_has() {
        type Link = (u64, &'static str, Status);
        const REPLACED: Option<CiAccessEnd> = Some(CiAccessEnd::Replaced);
        const MOVED: Option<CiAccessEnd> = Some(CiAccessEnd::OwnerChanged);
        const SAME_LINK: Option<Link> = Some((REPOSITORY, NAME, CONNECTED));
        const OTHER_LINK: Option<Link> = Some((OTHER_REPOSITORY, OTHER_NAME, CONNECTED));
        const BY_LINK: After = After::Held(HeldBy::Link, OTHER_NAME);
        const BY_ACCESS: After = After::Held(HeldBy::Access, OTHER_NAME);
        const PROVED: After = After::New {
            ended: None,
            proved: true,
        };
        let other = |before: Before| Before {
            repository: OTHER_REPOSITORY,
            name: OTHER_NAME,
            ..before
        };
        let other_owner = |before: Before| Before {
            owner: OWNER + 1,
            ..before
        };
        let other_issuer = |before: Before| Before {
            issuer: ENTERPRISE,
            name: OTHER_NAME,
            ..before
        };
        let cases: [(Option<Link>, Option<Before>, After, After); 28] = [
            (None, None, new(None), new(None)),
            // A link to the repository, by its ID and its name.
            (SAME_LINK, None, PROVED, PROVED),
            (
                Some((REPOSITORY, "octo-cat/Hello.World", CONNECTED)),
                None,
                PROVED,
                PROVED,
            ),
            (
                Some((REPOSITORY, OTHER_NAME, CONNECTED)),
                None,
                new(None),
                new(None),
            ),
            (
                Some((REPOSITORY, OTHER_OWNER_NAME, CONNECTED)),
                None,
                new(None),
                new(None),
            ),
            (
                Some((REPOSITORY, NAME, SUSPENDED)),
                None,
                new(None),
                new(None),
            ),
            (
                Some((REPOSITORY, NAME, UNINSTALLED)),
                None,
                new(None),
                new(None),
            ),
            // A link to another repository, whatever its status and its name.
            (OTHER_LINK, None, BY_LINK, new(None)),
            (
                Some((OTHER_REPOSITORY, OTHER_NAME, UNINSTALLED)),
                None,
                BY_LINK,
                new(None),
            ),
            (
                Some((OTHER_REPOSITORY, NAME, CONNECTED)),
                None,
                After::Held(HeldBy::Link, NAME),
                new(None),
            ),
            // An access of another repository.
            (None, Some(other(UNUSED)), BY_ACCESS, new(REPLACED)),
            (None, Some(other(USED)), BY_ACCESS, new(REPLACED)),
            (None, Some(other(EXPIRED)), new(REPLACED), new(REPLACED)),
            (None, Some(other_issuer(UNUSED)), BY_ACCESS, new(REPLACED)),
            (None, Some(other_issuer(USED)), BY_ACCESS, new(REPLACED)),
            // Both, and a link to the repository beside another one's access.
            (OTHER_LINK, Some(other(USED)), BY_LINK, new(REPLACED)),
            (OTHER_LINK, Some(other(EXPIRED)), BY_LINK, new(REPLACED)),
            (
                SAME_LINK,
                Some(other(EXPIRED)),
                After::New {
                    ended: REPLACED,
                    proved: true,
                },
                After::New {
                    ended: REPLACED,
                    proved: true,
                },
            ),
            // The repository of another owner.
            (None, Some(other_owner(UNUSED)), new(MOVED), new(MOVED)),
            (None, Some(other_owner(USED)), new(MOVED), new(MOVED)),
            (
                None,
                Some(other_owner(EXPIRED)),
                new(REPLACED),
                new(REPLACED),
            ),
            // The same access.
            (None, Some(UNUSED), new(REPLACED), new(REPLACED)),
            (None, Some(EXPIRED), new(REPLACED), new(REPLACED)),
            (
                None,
                Some(USED),
                After::Same { proved: None },
                After::Same { proved: None },
            ),
            (
                SAME_LINK,
                Some(USED),
                After::Same { proved: Some(0) },
                After::Same { proved: Some(0) },
            ),
            // Once a job has used the access, the link's name does not count.
            (
                Some((REPOSITORY, OTHER_NAME, CONNECTED)),
                Some(USED),
                After::Same { proved: Some(0) },
                After::Same { proved: Some(0) },
            ),
            (
                Some((REPOSITORY, NAME, SUSPENDED)),
                Some(USED),
                After::Same { proved: None },
                After::Same { proved: None },
            ),
            (
                SAME_LINK,
                Some(Before {
                    proved: true,
                    ..USED
                }),
                After::Same { proved: Some(-DAY) },
                After::Same { proved: Some(-DAY) },
            ),
        ];

        for (index, (has_link, before, keep, replace)) in cases.into_iter().enumerate() {
            for (other, expected) in [
                (OtherRepository::Keep, keep),
                (OtherRepository::Replace, replace),
            ] {
                let case = format!("{index} {other:?}");
                let (mut conn, project_id, grant) = setup();
                if let Some((repository, full_name, status)) = has_link {
                    link(&mut conn, project_id, repository, full_name, status);
                }
                if let Some(before) = before {
                    before.insert(&mut conn, project_id, grant.user_id);
                }
                let rows = accesses(&mut conn);

                let granted =
                    QueryCiAccess::grant(&mut conn, project_id, &grant, other, NOW).unwrap();

                let after = accesses(&mut conn);
                let linked = QueryLinkedRepository::get(&mut conn, project_id).unwrap();
                let keeps_link = match expected {
                    After::Held(..) => has_link.is_some(),
                    After::New { .. } | After::Same { .. } => {
                        has_link.is_some_and(|(repository, ..)| repository == REPOSITORY)
                    },
                };
                assert_eq!(linked.is_some(), keeps_link, "{case}");
                match expected {
                    After::Held(by, full_name) => {
                        let full_name = name(full_name);
                        assert_eq!(
                            granted,
                            Err(OtherRepositoryHeld { by, full_name }),
                            "{case}"
                        );
                        assert_eq!(after, rows, "{case}");
                    },
                    After::New { ended, proved } => {
                        let granted = granted.unwrap();
                        let before = rows.into_iter().map(|row| QueryCiAccess {
                            ended: Some(NOW),
                            end_reason: ended,
                            ..row
                        });
                        let expected = QueryCiAccess {
                            id: granted.id,
                            uuid: granted.uuid,
                            project_id,
                            user_id: grant.user_id,
                            issuer: grant.issuer,
                            repository_id: grant.repository_id,
                            owner_id: grant.owner_id,
                            full_name: grant.full_name,
                            proved: proved.then_some(NOW),
                            created: NOW,
                            last_used: None,
                            ended: None,
                            end_reason: None,
                        };
                        assert_eq!(granted, expected, "{case}");
                        let expected: Vec<_> = before.chain([expected]).collect();
                        assert_eq!(after, expected, "{case}");
                    },
                    After::Same { proved } => {
                        let expected: Vec<_> = rows
                            .into_iter()
                            .map(|row| QueryCiAccess {
                                proved: proved.map(seconds),
                                ..row
                            })
                            .collect();
                        assert_eq!(after, expected, "{case}");
                        assert_eq!(Some(&granted.unwrap()), after.first(), "{case}");
                    },
                }
            }
        }
    }

    // Kills a proof by a link that has the name of the access and another repository's ID.
    #[test]
    fn a_link_proves_only_its_own_repository() {
        for (repository, proves) in [(OTHER_REPOSITORY, false), (REPOSITORY, true)] {
            let (mut conn, project_id, grant) = setup();
            UNUSED.insert(&mut conn, project_id, grant.user_id);
            link(&mut conn, project_id, repository, NAME, CONNECTED);
            let link = QueryLinkedRepository::get(&mut conn, project_id)
                .unwrap()
                .unwrap();

            QueryCiAccess::prove_by(&mut conn, &link, NOW).unwrap();

            let access = accesses(&mut conn).pop().unwrap();
            assert_eq!(access.proved, proves.then_some(NOW), "{repository}");
        }
    }

    // Kills a grant of an unused access that keeps the day on which it was first given.
    #[test]
    fn an_approval_on_day_6_lives_until_day_13() {
        let (mut conn, project_id, grant) = setup();
        let mut approve = |day: i64| {
            QueryCiAccess::grant(
                &mut conn,
                project_id,
                &grant,
                OtherRepository::Keep,
                seconds(day * DAY),
            )
            .unwrap()
            .unwrap()
        };
        approve(0);

        let access = approve(6);

        assert!(access.is_live(seconds(13 * DAY - 1)));
        assert!(!access.is_live(seconds(13 * DAY)));
    }

    // Kills a Change repository that leaves the project with no access when its last write fails.
    #[test]
    fn a_replacement_that_fails_changes_nothing() {
        let (mut conn, project_id, grant) = setup();
        link(
            &mut conn,
            project_id,
            OTHER_REPOSITORY,
            OTHER_NAME,
            CONNECTED,
        );
        Before {
            repository: OTHER_REPOSITORY,
            name: OTHER_NAME,
            ..USED
        }
        .insert(&mut conn, project_id, grant.user_id);
        diesel::sql_query(
            "CREATE TRIGGER refuse BEFORE INSERT ON ci_access BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .execute(&mut conn)
        .unwrap();
        let rows = accesses(&mut conn);

        let refused = conn.immediate_transaction(|conn| {
            QueryCiAccess::grant(conn, project_id, &grant, OtherRepository::Replace, NOW)
        });

        refused.unwrap_err();
        assert_eq!(accesses(&mut conn), rows);
        assert!(
            QueryLinkedRepository::get(&mut conn, project_id)
                .unwrap()
                .is_some()
        );
    }

    // Kills IDs of an access with another issuer, another name, or another project, of an older
    // access in place of the newest, and of one that ended because the owner changed.
    #[test]
    fn the_newest_access_of_a_name_claims_its_ids() {
        let (mut conn, project_id, grant) = setup();
        let claims = |conn: &mut SqliteConnection, issuer_url: &str, full_name: &str| {
            QueryCiAccess::claims(conn, project_id, &issuer(issuer_url), &name(full_name))
                .unwrap()
                .map(|(repository, owner)| (u64::from(repository), u64::from(owner)))
        };
        let add = |conn: &mut SqliteConnection, repository: u64, reason: CiAccessEnd| {
            let access = insert(
                conn,
                project_id,
                &CiGrant {
                    repository_id: repository.try_into().unwrap(),
                    ..grant.clone()
                },
            )
            .unwrap();
            end(conn, access.id, reason);
        };
        let other_project = create_project(&mut conn, "00000000-0000-0000-0000-0000000000a1");
        assert_eq!(claims(&mut conn, GITHUB_COM, NAME), None);

        add(&mut conn, REPOSITORY, CiAccessEnd::Removed);
        assert_eq!(
            claims(&mut conn, GITHUB_COM, "octo-cat/HELLO.world"),
            Some((REPOSITORY, OWNER))
        );
        assert_eq!(claims(&mut conn, ENTERPRISE, NAME), None);
        assert_eq!(claims(&mut conn, GITHUB_COM, "octo-cat/helloxworld"), None);
        diesel::update(schema::ci_access::table)
            .set(schema::ci_access::project_id.eq(other_project))
            .execute(&mut conn)
            .unwrap();
        assert_eq!(claims(&mut conn, GITHUB_COM, NAME), None);

        add(&mut conn, OTHER_REPOSITORY, CiAccessEnd::Uninstalled);
        assert_eq!(
            claims(&mut conn, GITHUB_COM, NAME),
            Some((OTHER_REPOSITORY, OWNER))
        );
        add(&mut conn, OTHER_REPOSITORY, CiAccessEnd::OwnerChanged);
        assert_eq!(claims(&mut conn, GITHUB_COM, NAME), None);
        add(&mut conn, REPOSITORY, CiAccessEnd::Replaced);
        assert_eq!(
            claims(&mut conn, GITHUB_COM, NAME),
            Some((REPOSITORY, OWNER))
        );
    }

    /// What the setup's reader has: the repository's ID, if it knows it, and its name.
    type Reader = (Option<u64>, &'static str);

    fn read_setup(
        conn: &mut SqliteConnection,
        project_id: ProjectId,
        reader: Option<Reader>,
        issuer_url: Option<&str>,
        github: GitHubLinking,
    ) -> JsonSetupCi {
        let repository = reader.map(|(id, full_name)| SetupRepository {
            id: id.map(|id| id.try_into().unwrap()),
            name: name(full_name),
        });
        QueryCiAccess::setup(
            conn,
            project_id,
            repository.as_ref(),
            issuer_url.map(issuer).as_ref(),
            github,
            NOW,
        )
        .unwrap()
    }

    // Kills each row of what a setup says of the access, for a reader that knows the repository's ID
    // and for one that knows its name alone, and an ID that a name overrules.
    #[test]
    #[expect(clippy::too_many_lines, reason = "one table")]
    fn a_setup_says_whether_a_job_gets_a_token() {
        type Link = (u64, &'static str, Status);
        type Row = (Before, Option<CiAccessEnd>);
        type State = (SetupCiAccess, Option<SetupCiReason>);
        /// The link, the access, its state, and the repository that the setup names.
        type Case = (Option<Link>, Option<Row>, State, Option<&'static str>);
        const GRANTED: State = (SetupCiAccess::Granted, None);
        const KEY: State = (SetupCiAccess::Key, None);
        const fn none(reason: SetupCiReason) -> State {
            (SetupCiAccess::None, Some(reason))
        }
        const OTHER: State = none(SetupCiReason::OtherRepository);
        const LINKED: Option<Link> = Some((REPOSITORY, NAME, CONNECTED));
        let other = |before: Before| Before {
            repository: OTHER_REPOSITORY,
            name: OTHER_NAME,
            ..before
        };
        let proved = Before {
            proved: true,
            ..USED
        };
        let cases: [Case; 18] = [
            (None, None, KEY, None),
            (LINKED, None, KEY, Some(NAME)),
            (Some((REPOSITORY, NAME, SUSPENDED)), None, KEY, Some(NAME)),
            (
                Some((OTHER_REPOSITORY, OTHER_NAME, CONNECTED)),
                None,
                OTHER,
                Some(OTHER_NAME),
            ),
            (
                Some((OTHER_REPOSITORY, OTHER_NAME, UNINSTALLED)),
                None,
                OTHER,
                Some(OTHER_NAME),
            ),
            (None, Some((other(UNUSED), None)), OTHER, Some(OTHER_NAME)),
            (None, Some((other(USED), None)), OTHER, Some(OTHER_NAME)),
            (None, Some((UNUSED, None)), GRANTED, Some(NAME)),
            (None, Some((USED, None)), GRANTED, Some(NAME)),
            (LINKED, Some((proved, None)), GRANTED, Some(NAME)),
            (
                Some((REPOSITORY, NAME, UNINSTALLED)),
                Some((USED, None)),
                GRANTED,
                Some(NAME),
            ),
            (
                Some((REPOSITORY, NAME, SUSPENDED)),
                Some((USED, None)),
                none(SetupCiReason::Suspended),
                Some(NAME),
            ),
            (
                None,
                Some((EXPIRED, None)),
                none(SetupCiReason::Unused),
                Some(NAME),
            ),
            (
                LINKED,
                Some((proved, Some(CiAccessEnd::Removed))),
                none(SetupCiReason::Removed),
                Some(NAME),
            ),
            (
                None,
                Some((USED, Some(CiAccessEnd::Uninstalled))),
                none(SetupCiReason::Uninstalled),
                Some(NAME),
            ),
            (
                None,
                Some((USED, Some(CiAccessEnd::OwnerChanged))),
                none(SetupCiReason::OwnerChanged),
                Some(NAME),
            ),
            (None, Some((other(EXPIRED), None)), KEY, None),
            (
                None,
                Some((other(USED), Some(CiAccessEnd::Removed))),
                KEY,
                None,
            ),
        ];
        for (index, (has_link, row, (access, reason), repository)) in cases.into_iter().enumerate()
        {
            let (mut conn, project_id, grant) = setup();
            if let Some((repository, full_name, status)) = has_link {
                link(&mut conn, project_id, repository, full_name, status);
            }
            if let Some((before, ended)) = row {
                before.insert(&mut conn, project_id, grant.user_id);
                if let Some(ended) = ended {
                    let newest = accesses(&mut conn).pop().unwrap();
                    end(&mut conn, newest.id, ended);
                }
            }
            let linked = has_link.is_some_and(|(repository, _, status)| {
                repository == REPOSITORY && status == CONNECTED
            });
            let expected = JsonSetupCi {
                access,
                reason,
                repository: repository.map(name),
                proven: row.is_some_and(|(before, ended)| before.proved && ended.is_none()),
                job: if linked {
                    SetupCiJob::Detach
                } else {
                    SetupCiJob::Wait
                },
            };
            for reader in [
                (Some(REPOSITORY), NAME),
                (Some(REPOSITORY), OTHER_NAME),
                (None, "octo-cat/HELLO.world"),
            ] {
                let json = read_setup(
                    &mut conn,
                    project_id,
                    Some(reader),
                    Some(GITHUB_COM),
                    GitHubLinking::Available,
                );
                assert_eq!(json, expected, "{index} {reader:?}");
            }
        }
    }

    // Kills a setup of a repository on another host, or of a server that gives no access, that is
    // granted anything or blocked by another repository.
    #[test]
    fn a_setup_with_no_access_to_give_needs_a_key() {
        for (repository, full_name) in [(REPOSITORY, NAME), (OTHER_REPOSITORY, OTHER_NAME)] {
            let (mut conn, project_id, grant) = setup();
            link(&mut conn, project_id, repository, full_name, CONNECTED);
            Before {
                repository,
                name: full_name,
                proved: true,
                ..USED
            }
            .insert(&mut conn, project_id, grant.user_id);
            let is_same = repository == REPOSITORY;

            for (reader, issuer_url, job) in [
                (None, Some(GITHUB_COM), SetupCiJob::Wait),
                (
                    Some((Some(REPOSITORY), NAME)),
                    None,
                    if is_same {
                        SetupCiJob::Detach
                    } else {
                        SetupCiJob::Wait
                    },
                ),
            ] {
                let json = read_setup(
                    &mut conn,
                    project_id,
                    reader,
                    issuer_url,
                    GitHubLinking::Available,
                );
                assert_eq!(
                    json,
                    JsonSetupCi {
                        access: SetupCiAccess::Key,
                        reason: None,
                        repository: Some(name(full_name)),
                        proven: true,
                        job,
                    },
                    "{full_name} {reader:?}"
                );
            }
        }
    }

    // Kills a reader of a repository's name alone that finds the link or the access of another
    // owner's repository with the same name.
    #[test]
    fn a_setup_tells_two_owners_apart() {
        for by_link in [false, true] {
            let (mut conn, project_id, grant) = setup();
            if by_link {
                link(&mut conn, project_id, REPOSITORY, NAME, CONNECTED);
            } else {
                USED.insert(&mut conn, project_id, grant.user_id);
            }

            let json = read_setup(
                &mut conn,
                project_id,
                Some((None, OTHER_OWNER_NAME)),
                Some(GITHUB_COM),
                GitHubLinking::Available,
            );

            assert_eq!(
                json,
                JsonSetupCi {
                    access: SetupCiAccess::None,
                    reason: Some(SetupCiReason::OtherRepository),
                    repository: Some(name(NAME)),
                    proven: false,
                    job: SetupCiJob::Wait,
                },
                "{by_link}"
            );
        }
    }

    // Kills an access of the GitHub that the server used before it moved, which no job of the new
    // one can use, read as this repository's own.
    #[test]
    fn an_access_of_another_github_is_another_repositorys() {
        let (mut conn, project_id, grant) = setup();
        USED.insert(&mut conn, project_id, grant.user_id);
        let read = |conn: &mut SqliteConnection| {
            let json = read_setup(
                conn,
                project_id,
                Some((Some(REPOSITORY), NAME)),
                Some(ENTERPRISE),
                GitHubLinking::Unavailable,
            );
            (json.access, json.reason)
        };
        assert_eq!(
            read(&mut conn),
            (SetupCiAccess::None, Some(SetupCiReason::OtherRepository))
        );

        let access = accesses(&mut conn).pop().unwrap();
        end(&mut conn, access.id, CiAccessEnd::Removed);
        assert_eq!(read(&mut conn), (SetupCiAccess::Key, None));
    }

    // Kills a job that detaches with no app, or that Bencher would then refuse at the submit, and
    // one that waits because CI uses a key.
    #[test]
    fn a_job_detaches_only_where_bencher_can_post() {
        for has_access in [false, true] {
            for (status, github, job) in [
                (CONNECTED, GitHubLinking::Available, SetupCiJob::Detach),
                (CONNECTED, GitHubLinking::Unavailable, SetupCiJob::Wait),
                (SUSPENDED, GitHubLinking::Available, SetupCiJob::Wait),
                (UNINSTALLED, GitHubLinking::Available, SetupCiJob::Wait),
            ] {
                let (mut conn, project_id, grant) = setup();
                link(&mut conn, project_id, REPOSITORY, NAME, status);
                if has_access {
                    USED.insert(&mut conn, project_id, grant.user_id);
                }

                let json = read_setup(
                    &mut conn,
                    project_id,
                    Some((Some(REPOSITORY), NAME)),
                    Some(GITHUB_COM),
                    github,
                );

                assert_eq!(json.job, job, "{has_access} {status:?} {github:?}");
            }
        }
    }

    // A person moves the access from one repository to a second, and then removes it. Kills a setup
    // that finds the first one's old row.
    #[test]
    fn only_the_newest_access_speaks_for_a_setup() {
        let (mut conn, project_id, first) = setup();
        let second = CiGrant {
            repository_id: OTHER_REPOSITORY.try_into().unwrap(),
            full_name: name(OTHER_NAME),
            ..first.clone()
        };
        for grant in [&first, &second] {
            QueryCiAccess::grant(&mut conn, project_id, grant, OtherRepository::Replace, NOW)
                .unwrap()
                .unwrap();
        }
        QueryCiAccess::remove(&mut conn, project_id, NOW).unwrap();

        for (reader, expected) in [
            ((REPOSITORY, NAME), (SetupCiAccess::Key, None)),
            (
                (OTHER_REPOSITORY, OTHER_NAME),
                (SetupCiAccess::None, Some(SetupCiReason::Removed)),
            ),
        ] {
            let json = read_setup(
                &mut conn,
                project_id,
                Some((Some(reader.0), reader.1)),
                Some(GITHUB_COM),
                GitHubLinking::Available,
            );
            assert_eq!((json.access, json.reason), expected, "{reader:?}");
        }
    }

    // Kills an access that is not the newest one, one that is lost once it ended, and one of a deleted
    // project.
    #[test]
    fn a_project_has_its_newest_access() {
        let (mut conn, project_id, grant) = setup();
        let ended = create_project(&mut conn, "00000000-0000-0000-0000-0000000000a1");
        let deleted = create_project(&mut conn, "00000000-0000-0000-0000-0000000000a2");
        let other = CiGrant {
            repository_id: OTHER_REPOSITORY.try_into().unwrap(),
            ..grant.clone()
        };
        let mut add = |project_id: ProjectId, grant: &CiGrant, reason: Option<CiAccessEnd>| {
            let access = insert(&mut conn, project_id, grant).unwrap();
            if let Some(reason) = reason {
                end(&mut conn, access.id, reason);
            }
            access.id
        };
        add(project_id, &grant, Some(CiAccessEnd::Replaced));
        let newest = add(project_id, &other, None);
        let newest_of_ended = add(ended, &grant, Some(CiAccessEnd::Removed));
        add(deleted, &grant, None);
        diesel::update(schema::project::table.find(deleted))
            .set(schema::project::deleted.eq(NOW))
            .execute(&mut conn)
            .unwrap();

        for (project_id, expected) in [
            (project_id, Some(newest)),
            (ended, Some(newest_of_ended)),
            (deleted, None),
        ] {
            let newest = QueryCiAccess::newest(&mut conn, project_id).unwrap();
            assert_eq!(newest.map(|access| access.id), expected);
        }
    }

    // Kills an access on a server whose audience other servers have too, in any spelling of its own
    // machine, and a refusal of a name that only looks like one.
    #[hegel::test]
    fn property_a_loopback_url_names_the_machine_itself(tc: TestCase) {
        // Shorter than `localhost`, so none is a name of the machine.
        let label = || gs::from_regex("[a-z][a-z0-9]{0,7}").fullmatch(true);
        let mut names = tc.draw(gs::vecs(label()).max_size(2));
        let near = tc.draw(label());
        let rest = tc.draw(gs::integers::<u32>()) >> 8;
        let other = tc.draw(gs::integers::<u128>().min_value(1 << 48));

        let mut hosts = Vec::new();
        for (last, is_local) in [
            ("localhost".to_owned(), true),
            (format!("{near}localhost"), false),
            (format!("localhost.{near}"), false),
        ] {
            names.push(last);
            let name = names.join(".");
            names.pop();
            for dots in ["", ".", ".."] {
                hosts.push((format!("{name}{dots}"), is_local));
                hosts.push((format!("{}{dots}", name.to_uppercase()), is_local));
            }
        }
        for network in [0, 10, 126, 127, 128] {
            let ip = Ipv4Addr::from_bits((network << 24) | rest);
            hosts.push((ip.to_string(), network == 127));
            hosts.push((format!("[{}]", ip.to_ipv6_mapped()), network == 127));
        }
        // Only `::1` is local, and neither the unspecified address nor the old form `::127.0.0.1`.
        for bits in [0, 1, 2, 0x7f00_0001, other] {
            hosts.push((format!("[{}]", Ipv6Addr::from_bits(bits)), bits == 1));
        }
        for (host, is_local) in hosts {
            let url = format!("http://{host}:3000").parse().unwrap();
            assert_eq!(is_loopback(&url), is_local, "{url}");
        }
    }
}
