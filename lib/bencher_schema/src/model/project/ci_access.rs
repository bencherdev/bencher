#[cfg(feature = "plus")]
use bencher_json::{
    CiAccessUuid, CiTokenHash, DateTime, GitHubActionsIssuer, GitHubOwnerId, GitHubRepositoryId,
    GitHubRepositoryName, PullRequestNumber, project::ci::CiAccessEnd,
};

#[cfg(feature = "plus")]
use super::ProjectId;
#[cfg(feature = "plus")]
use crate::{
    model::user::UserId,
    schema::{ci_access as ci_access_table, ci_token as ci_token_table},
};

/// How long an access that no job uses works.
#[cfg(feature = "plus")]
const UNUSED_TTL: chrono::Duration = chrono::Duration::days(7);

crate::macros::typed_id::typed_id!(CiAccessId);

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
    /// GitHub answers the approved name with this repository of another owner.
    RepositoryMoved(GitHubRepositoryName),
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
    use bencher_json::{
        CiToken, CiTokenHash, DateTime, GitHubActionsIssuer, PullRequestNumber,
        project::ci::CiAccessEnd,
    };
    use chrono::Duration;
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, QueryResult, RunQueryDsl as _,
        SelectableHelper as _, SqliteConnection,
        result::{DatabaseErrorKind, Error},
    };
    use pretty_assertions::assert_eq;

    use super::{
        CiAccessId, CiGrant, CiTokenId, InsertCiAccess, InsertCiToken, QueryCiAccess, QueryCiToken,
    };
    use crate::{
        macros::sql::last_insert_rowid,
        model::{project::ProjectId, user::UserId},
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
}
