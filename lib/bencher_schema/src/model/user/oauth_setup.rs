use bencher_json::{
    DateTime, JsonOAuthListener, JsonOAuthSetup, JsonSetupChoice, JsonSetupProposal, NonEmpty,
    OAuthAuthorizationUuid, OAuthCodeHash, OAuthListenSeconds, OAuthSetupState, ProjectUuid,
    RepositoryKey, RepositoryUrl,
};
use chrono::TimeDelta;
use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _, dsl::exists,
    sqlite::Sqlite,
};

use super::{
    UserId,
    oauth::earliest,
    oauth_authorization::{CODE, OAuthAnswer, QueryOAuthAuthorization},
};
use crate::{
    context::DbConnection,
    model::{project::ProjectId, stored_json::StoredJson},
    schema::{self, oauth_setup as oauth_setup_table},
};

crate::macros::typed_id::typed_id!(OAuthSetupId);

/// How long a request lasts from its first press, for a code to end and another to take its place.
const PRESSED: TimeDelta = TimeDelta::minutes(30);
/// How long a setup says how its request ended.
const ENDED: TimeDelta = TimeDelta::hours(1);
/// How long a setup waits for a payment that comes late.
const CHECKOUT: TimeDelta = TimeDelta::days(7);
/// How long a setup is kept for another request that asks for the same, which is as long as a
/// request can last.
const REDEEMED: TimeDelta = TimeDelta::hours(2);

/// What a request of the Bencher CLI proposes to set up, and what the user made of it.
///
/// The request ends at its own `expiration`, and its code before that, at `code_expiration`. The
/// row says how the request ended, so the request is kept as long as the row is.
#[derive(Debug, Clone, diesel::Queryable, diesel::Selectable)]
#[diesel(table_name = oauth_setup_table)]
pub struct QueryOAuthSetup {
    pub id: OAuthSetupId,
    pub authorization: OAuthAuthorizationUuid,
    pub proposal: StoredJson<JsonSetupProposal>,
    /// Until when the CLI said that it listens for the answer.
    pub listening: Option<DateTime>,
    pub promise: OAuthSetupPromise,
    /// Who pressed Approve.
    pub user_id: Option<UserId>,
    pub repository: Option<RepositoryKey>,
    pub choice: Option<StoredJson<JsonSetupChoice>>,
    /// When the user had signed in, as they pressed Approve.
    pub auth_time: Option<DateTime>,
    pub code_expiration: Option<DateTime>,
    /// The newest Stripe checkout session.
    pub checkout: Option<NonEmpty>,
    /// The project that the code was exchanged for.
    pub project_id: Option<ProjectId>,
    pub redeemed: Option<DateTime>,
    pub denied: Option<DateTime>,
    pub created: DateTime,
    /// When the row may go.
    pub expiration: DateTime,
}

/// Each write runs in its caller's transaction, and refuses a request that has ended, which changes
/// nothing: a request that ended stays ended.
impl QueryOAuthSetup {
    pub fn from_authorization(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
    ) -> diesel::QueryResult<Self> {
        schema::oauth_setup::table
            .filter(schema::oauth_setup::authorization.eq(authorization))
            .select(Self::as_select())
            .first(conn)
    }

    /// Whether the request has a setup, which it has from its first moment or never.
    pub fn exists(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
    ) -> diesel::QueryResult<bool> {
        diesel::select(exists(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        ))
        .get_result(conn)
    }

    /// Whether the request has no code that still works. Only a request with a setup outlives its
    /// code.
    pub fn is_code_expired(&self, now: DateTime) -> bool {
        self.code_expiration
            .is_none_or(|expiration| expiration.timestamp() <= now.timestamp())
    }

    /// The request and its setup while the request is open, or how it ended.
    fn open(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        now: DateTime,
    ) -> diesel::QueryResult<Result<(QueryOAuthAuthorization, Self), OAuthSetupEnd>> {
        let query_authorization = QueryOAuthAuthorization::from_uuid(conn, authorization)?;
        let query_setup = Self::from_authorization(conn, authorization)?;
        Ok(match query_setup.end(&query_authorization, now) {
            Some(end) => Err(end),
            None => Ok((query_authorization, query_setup)),
        })
    }

    fn end(
        &self,
        query_authorization: &QueryOAuthAuthorization,
        now: DateTime,
    ) -> Option<OAuthSetupEnd> {
        if self.denied.is_some() {
            Some(OAuthSetupEnd::Denied)
        } else if self.redeemed.is_some() {
            Some(OAuthSetupEnd::Redeemed)
        } else if query_authorization.is_expired(now) {
            Some(OAuthSetupEnd::Expired)
        } else {
            None
        }
    }

    fn state(
        &self,
        query_authorization: &QueryOAuthAuthorization,
        now: DateTime,
    ) -> OAuthSetupState {
        match self.end(query_authorization, now) {
            Some(OAuthSetupEnd::Denied) => OAuthSetupState::Denied,
            Some(OAuthSetupEnd::Redeemed) => OAuthSetupState::Redeemed,
            Some(OAuthSetupEnd::Expired) => OAuthSetupState::Ended,
            // A press ends the code of an earlier one, so a code is newer than any checkout
            None if self.code_expiration.is_some() => OAuthSetupState::Approved,
            None if self.checkout.is_some() => OAuthSetupState::Checkout,
            None => OAuthSetupState::Pending,
        }
    }

    /// The setup of `query_authorization` as the consent page and the CLI read it, with the project
    /// that its code was exchanged for.
    pub fn into_json(
        self,
        query_authorization: &QueryOAuthAuthorization,
        project: Option<ProjectUuid>,
        now: DateTime,
    ) -> JsonOAuthSetup {
        let is_open = self.end(query_authorization, now).is_none();
        JsonOAuthSetup {
            state: self.state(query_authorization, now),
            listener: self
                .listening
                .filter(|until| is_open && until.timestamp() > now.timestamp())
                .map(|until| JsonOAuthListener {
                    until,
                    promise: self.promise.0,
                }),
            proposal: is_open.then_some(self.proposal.0),
            code_expiration: self.code_expiration,
            project,
        }
    }

    /// Record what the user chose, which ends the code of an earlier press. The first press moves
    /// the end of the request, and no later one does.
    pub fn press(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        user_id: UserId,
        auth_time: DateTime,
        choice: JsonSetupChoice,
        now: DateTime,
    ) -> diesel::QueryResult<Result<(), OAuthSetupEnd>> {
        let (query_authorization, query_setup) = match Self::open(conn, authorization, now)? {
            Ok(open) => open,
            Err(end) => return Ok(Err(end)),
        };
        let request_end = if query_setup.user_id.is_none() {
            now + PRESSED
        } else {
            query_authorization.expiration
        };
        diesel::update(
            schema::oauth_authorization::table
                .filter(schema::oauth_authorization::uuid.eq(authorization)),
        )
        .set((
            schema::oauth_authorization::user_id.eq(user_id),
            schema::oauth_authorization::auth_time.eq(auth_time),
            schema::oauth_authorization::code_hash.eq(None::<OAuthCodeHash>),
            schema::oauth_authorization::expiration.eq(request_end),
        ))
        .execute(conn)?;
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set((
            schema::oauth_setup::user_id.eq(user_id),
            schema::oauth_setup::repository.eq(choice.repository.as_ref().map(RepositoryUrl::key)),
            schema::oauth_setup::choice.eq(StoredJson(choice)),
            schema::oauth_setup::auth_time.eq(auth_time),
            schema::oauth_setup::code_expiration.eq(None::<DateTime>),
            schema::oauth_setup::expiration.eq(latest(query_setup.expiration, request_end + ENDED)),
        ))
        .execute(conn)?;
        Ok(Ok(()))
    }

    /// Record a new code for the user who pressed Approve, in place of any other. It ends with the
    /// request at the latest, and never moves the request's end.
    pub fn code(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        code_hash: &OAuthCodeHash,
        now: DateTime,
    ) -> diesel::QueryResult<Result<(), OAuthSetupEnd>> {
        let (query_authorization, _) = match Self::open(conn, authorization, now)? {
            Ok(open) => open,
            Err(end) => return Ok(Err(end)),
        };
        diesel::update(
            schema::oauth_authorization::table
                .filter(schema::oauth_authorization::uuid.eq(authorization)),
        )
        .set(schema::oauth_authorization::code_hash.eq(code_hash))
        .execute(conn)?;
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set(
            schema::oauth_setup::code_expiration
                .eq(earliest(now + CODE, query_authorization.expiration)),
        )
        .execute(conn)?;
        Ok(Ok(()))
    }

    /// Record the newest checkout session, which was made at `now`.
    pub fn checkout(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        session: &NonEmpty,
        now: DateTime,
    ) -> diesel::QueryResult<Result<(), OAuthSetupEnd>> {
        if let Err(end) = Self::open(conn, authorization, now)? {
            return Ok(Err(end));
        }
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set((
            schema::oauth_setup::checkout.eq(session),
            schema::oauth_setup::expiration.eq(now + CHECKOUT),
        ))
        .execute(conn)?;
        Ok(Ok(()))
    }

    /// Record that the code was exchanged, for `project_id`.
    pub fn redeem(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        project_id: ProjectId,
        now: DateTime,
    ) -> diesel::QueryResult<Result<(), OAuthSetupEnd>> {
        let (_, query_setup) = match Self::open(conn, authorization, now)? {
            Ok(open) => open,
            Err(end) => return Ok(Err(end)),
        };
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set((
            schema::oauth_setup::project_id.eq(project_id),
            schema::oauth_setup::redeemed.eq(now),
            schema::oauth_setup::expiration.eq(latest(query_setup.expiration, now + REDEEMED)),
        ))
        .execute(conn)?;
        Ok(Ok(()))
    }

    /// Record that the user denied the request, which ends it. A code that was made, even one that
    /// has ended, is an answer that nobody takes back.
    pub(super) fn deny(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        now: DateTime,
    ) -> diesel::QueryResult<OAuthAnswer> {
        let query_authorization = match Self::open(conn, authorization, now)? {
            Ok((query_authorization, _)) if query_authorization.is_answered() => {
                return Ok(OAuthAnswer::Repeated);
            },
            Ok((query_authorization, _)) => query_authorization,
            Err(OAuthSetupEnd::Denied | OAuthSetupEnd::Redeemed) => {
                return Ok(OAuthAnswer::Repeated);
            },
            Err(OAuthSetupEnd::Expired) => return Ok(OAuthAnswer::Missing),
        };
        diesel::update(
            schema::oauth_authorization::table
                .filter(schema::oauth_authorization::uuid.eq(authorization)),
        )
        .set(schema::oauth_authorization::expiration.eq(now))
        .execute(conn)?;
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set(schema::oauth_setup::denied.eq(now))
        .execute(conn)?;
        Ok(OAuthAnswer::Recorded(Box::new(query_authorization)))
    }

    /// Record that the CLI listens for `seconds` from `now`, and no longer than its request lasts,
    /// which is a promise of its own. 0 ends the newest promise and makes none.
    pub fn listen(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        seconds: OAuthListenSeconds,
        now: DateTime,
    ) -> diesel::QueryResult<Result<JsonOAuthListener, OAuthSetupEnd>> {
        let (query_authorization, query_setup) = match Self::open(conn, authorization, now)? {
            Ok(open) => open,
            Err(end) => return Ok(Err(end)),
        };
        let seconds = u16::from(seconds);
        let until = earliest(
            now + TimeDelta::seconds(seconds.into()),
            query_authorization.expiration,
        );
        let OAuthSetupPromise(promise) = query_setup.promise;
        let promise = promise + u32::from(seconds > 0);
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set((
            schema::oauth_setup::listening.eq(until),
            schema::oauth_setup::promise.eq(OAuthSetupPromise(promise)),
        ))
        .execute(conn)?;
        Ok(Ok(JsonOAuthListener { until, promise }))
    }

    /// Record the setup that a request proposes, which ends at `request_end`.
    pub(super) fn insert(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        proposal: JsonSetupProposal,
        now: DateTime,
        request_end: DateTime,
    ) -> diesel::QueryResult<()> {
        diesel::insert_into(schema::oauth_setup::table)
            .values((
                schema::oauth_setup::authorization.eq(authorization),
                schema::oauth_setup::proposal.eq(StoredJson(proposal)),
                schema::oauth_setup::promise.eq(OAuthSetupPromise::default()),
                schema::oauth_setup::created.eq(now),
                schema::oauth_setup::expiration.eq(request_end + ENDED),
            ))
            .execute(conn)
            .map(drop)
    }

    pub(super) fn delete_expired(
        conn: &mut DbConnection,
        now: DateTime,
    ) -> diesel::QueryResult<usize> {
        diesel::delete(schema::oauth_setup::table.filter(schema::oauth_setup::expiration.le(now)))
            .execute(conn)
    }
}

/// How a request with a setup ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthSetupEnd {
    Denied,
    Redeemed,
    Expired,
}

/// How often the CLI has said that it listens, which tells one promise from the next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, diesel::FromSqlRow, diesel::AsExpression)]
#[diesel(sql_type = diesel::sql_types::Integer)]
pub struct OAuthSetupPromise(pub u32);

impl diesel::serialize::ToSql<diesel::sql_types::Integer, Sqlite> for OAuthSetupPromise {
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, Sqlite>,
    ) -> diesel::serialize::Result {
        out.set_value(i32::try_from(self.0)?);
        Ok(diesel::serialize::IsNull::No)
    }
}

impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for OAuthSetupPromise
where
    DB: diesel::backend::Backend,
    i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
{
    fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
        Ok(Self(u32::try_from(i32::from_sql(bytes)?)?))
    }
}

/// Whichever of two times comes last.
fn latest(left: DateTime, right: DateTime) -> DateTime {
    if earliest(left, right) == left {
        right
    } else {
        left
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        DateTime, JsonSetupChoice, JsonSetupProposal, OAuthAuthorizationUuid, OAuthClientId,
        OAuthCode, OAuthCodeHash,
    };
    use chrono::TimeDelta;
    use diesel::{
        ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
        SqliteConnection,
        result::{DatabaseErrorKind, Error},
    };
    use pretty_assertions::assert_eq;

    use super::{OAuthSetupEnd, OAuthSetupPromise, QueryOAuthSetup};
    use crate::{
        model::{
            project::ProjectId,
            user::{
                UserId,
                oauth_authorization::{
                    NewOAuthAuthorization, OAuthAnswer, QueryOAuthAuthorization,
                },
            },
        },
        schema,
        test_util::{create_base_entities, create_user, setup_test_db},
    };

    /// The time `minutes` after the request.
    fn at(minutes: i64) -> DateTime {
        DateTime::TEST + TimeDelta::minutes(minutes)
    }

    fn before(time: DateTime) -> DateTime {
        time - TimeDelta::seconds(1)
    }

    fn request() -> NewOAuthAuthorization {
        NewOAuthAuthorization {
            client_id: OAuthClientId::bencher_cli(),
            client_name: "Bencher CLI".parse().unwrap(),
            device: None,
            redirect_uri: "http://127.0.0.1:53682/callback".parse().unwrap(),
            scope: "user".parse().unwrap(),
            resource: "http://localhost:6610".parse().unwrap(),
            code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
                .parse()
                .unwrap(),
            state: None,
            nonce: None,
            max_age: None,
            refresh: true,
        }
    }

    fn proposal() -> JsonSetupProposal {
        serde_json::from_value(serde_json::json!({
            "repositories": [{ "repository": "https://github.com/Acme/Widgets", "remotes": ["origin"] }],
            "name": "widgets",
            "workflow_projects": [],
        }))
        .unwrap()
    }

    fn choice() -> JsonSetupChoice {
        serde_json::from_value(serde_json::json!({
            "repository": "https://github.com/Acme/Widgets",
            "name": "widgets",
            "visibility": "public",
        }))
        .unwrap()
    }

    /// A request with a setup, made at `at(0)`.
    fn propose(conn: &mut SqliteConnection) -> OAuthAuthorizationUuid {
        request()
            .insert_with_setup(conn, proposal(), at(0))
            .unwrap()
    }

    fn press(
        conn: &mut SqliteConnection,
        uuid: OAuthAuthorizationUuid,
        user_id: UserId,
        now: DateTime,
    ) {
        QueryOAuthSetup::press(conn, uuid, user_id, now, choice(), now)
            .unwrap()
            .unwrap();
    }

    fn code(
        conn: &mut SqliteConnection,
        uuid: OAuthAuthorizationUuid,
        now: DateTime,
    ) -> OAuthCodeHash {
        let code_hash = OAuthCodeHash::from(&OAuthCode::generate());
        QueryOAuthSetup::code(conn, uuid, &code_hash, now)
            .unwrap()
            .unwrap();
        code_hash
    }

    fn redeem(
        conn: &mut SqliteConnection,
        uuid: OAuthAuthorizationUuid,
        project_id: ProjectId,
        now: DateTime,
    ) {
        QueryOAuthSetup::redeem(conn, uuid, project_id, now)
            .unwrap()
            .unwrap();
    }

    fn setup(conn: &mut SqliteConnection, uuid: OAuthAuthorizationUuid) -> QueryOAuthSetup {
        QueryOAuthSetup::from_authorization(conn, uuid).unwrap()
    }

    fn authorization(
        conn: &mut SqliteConnection,
        uuid: OAuthAuthorizationUuid,
    ) -> QueryOAuthAuthorization {
        QueryOAuthAuthorization::from_uuid(conn, uuid).unwrap()
    }

    /// Who approved the request that `code_hash` finds, if it finds one.
    fn approver(conn: &mut SqliteConnection, code_hash: &OAuthCodeHash) -> Option<UserId> {
        QueryOAuthAuthorization::approved(conn, code_hash)
            .unwrap()
            .map(|(_, query_user, _)| query_user.id)
    }

    /// Whether the request and its setup are left after another request came in at `now`.
    fn left(
        conn: &mut SqliteConnection,
        uuid: OAuthAuthorizationUuid,
        now: DateTime,
    ) -> (bool, bool) {
        request().insert(conn, now).unwrap();
        (
            QueryOAuthAuthorization::from_uuid(conn, uuid)
                .optional()
                .unwrap()
                .is_some(),
            QueryOAuthSetup::from_authorization(conn, uuid)
                .optional()
                .unwrap()
                .is_some(),
        )
    }

    /// Check that the setup, and its request with it, goes at `end` and not before.
    fn assert_goes_at(conn: &mut SqliteConnection, uuid: OAuthAuthorizationUuid, end: DateTime) {
        assert_eq!(left(conn, uuid, before(end)), (true, true));
        assert_eq!(left(conn, uuid, end), (false, false));
    }

    #[test]
    fn a_setup_reads_back_what_was_proposed_and_chosen() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);

        let uuid = propose(&mut conn);
        let proposed = setup(&mut conn, uuid);
        assert_eq!(proposed.proposal.0, proposal());
        assert_eq!(proposed.promise, OAuthSetupPromise(0));
        assert!(proposed.is_code_expired(at(0)));

        press(&mut conn, uuid, user_id, at(1));
        let pressed = setup(&mut conn, uuid);
        assert_eq!(pressed.user_id, Some(user_id));
        assert_eq!(pressed.auth_time, Some(at(1)));
        assert_eq!(authorization(&mut conn, uuid).auth_time, Some(at(1)));
        assert_eq!(
            pressed.repository.unwrap().as_ref(),
            "https://github.com/acme/widgets"
        );
        let chosen = pressed.choice.unwrap().0;
        assert_eq!(chosen.repository, choice().repository);
        assert_eq!(chosen.name, choice().name);
    }

    #[test]
    fn a_code_ends_with_a_request_that_has_no_setup() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let uuid = request().insert(&mut conn, at(0)).unwrap();
        let code_hash = OAuthCodeHash::from(&OAuthCode::generate());

        let answer = QueryOAuthAuthorization::approve_with_auth_time(
            &mut conn,
            uuid,
            user_id,
            None,
            Some(at(10)),
            &code_hash,
            at(10),
        )
        .unwrap();

        assert!(matches!(answer, OAuthAnswer::Recorded(_)), "{answer:?}");
        assert_eq!(authorization(&mut conn, uuid).expiration, at(15));
    }

    #[test]
    fn a_request_with_a_setup_outlives_its_code() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let uuid = propose(&mut conn);

        press(&mut conn, uuid, user_id, at(10));
        assert!(setup(&mut conn, uuid).is_code_expired(at(10)));
        let first = code(&mut conn, uuid, at(10));
        let coded = setup(&mut conn, uuid);
        assert!(!coded.is_code_expired(before(at(15))));
        assert!(coded.is_code_expired(at(15)));
        assert_eq!(approver(&mut conn, &first), Some(user_id));

        // A new code ends the old one, and lasts no longer than the request
        let second = code(&mut conn, uuid, at(38));
        assert_eq!(approver(&mut conn, &first), None);
        assert_eq!(approver(&mut conn, &second), Some(user_id));
        assert_eq!(setup(&mut conn, uuid).code_expiration, Some(at(40)));
        assert_eq!(authorization(&mut conn, uuid).expiration, at(40));
    }

    #[test]
    fn a_later_press_ends_the_code_and_not_the_request() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let uuid = propose(&mut conn);
        press(&mut conn, uuid, user_id, at(10));
        let code_hash = code(&mut conn, uuid, at(10));

        press(&mut conn, uuid, user_id, at(12));

        assert_eq!(approver(&mut conn, &code_hash), None);
        assert!(setup(&mut conn, uuid).is_code_expired(at(12)));
        assert_eq!(authorization(&mut conn, uuid).expiration, at(40));
        assert_goes_at(&mut conn, uuid, at(40 + 60));
    }

    #[test]
    fn a_setup_that_nobody_opened_says_how_its_request_ended_for_an_hour() {
        let mut conn = setup_test_db();
        let plain = request().insert(&mut conn, at(0)).unwrap();
        let uuid = propose(&mut conn);

        assert_eq!(left(&mut conn, plain, before(at(30))), (true, false));
        assert_eq!(left(&mut conn, plain, at(30)), (false, false));
        assert!(authorization(&mut conn, uuid).is_expired(at(30)));
        assert_goes_at(&mut conn, uuid, at(30 + 60));
    }

    #[test]
    fn a_setup_waits_a_week_for_a_late_payment() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let uuid = propose(&mut conn);
        press(&mut conn, uuid, user_id, at(10));
        for (session, now) in [("cs_first", at(10)), ("cs_second", at(20))] {
            QueryOAuthSetup::checkout(&mut conn, uuid, &session.parse().unwrap(), now)
                .unwrap()
                .unwrap();
        }
        assert_eq!(
            setup(&mut conn, uuid).checkout,
            Some("cs_second".parse().unwrap())
        );

        // Neither another press nor the exchange of the code ends the wait
        press(&mut conn, uuid, user_id, at(30));
        let project_id = create_base_entities(&mut conn).project_id;
        redeem(&mut conn, uuid, project_id, at(31));

        assert_goes_at(&mut conn, uuid, at(20) + TimeDelta::days(7));
    }

    #[test]
    fn a_redeemed_setup_stays_for_2_hours() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let uuid = propose(&mut conn);
        press(&mut conn, uuid, user_id, at(10));
        code(&mut conn, uuid, at(10));

        redeem(&mut conn, uuid, project_id, at(11));

        let redeemed = setup(&mut conn, uuid);
        assert_eq!(redeemed.redeemed, Some(at(11)));
        assert_eq!(redeemed.project_id, Some(project_id));
        assert_goes_at(&mut conn, uuid, at(11 + 120));
    }

    #[test]
    fn a_setup_forgets_a_deleted_project_and_goes_with_its_user() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let uuid = propose(&mut conn);
        press(&mut conn, uuid, user_id, at(10));
        redeem(&mut conn, uuid, project_id, at(11));

        diesel::delete(schema::project::table.filter(schema::project::id.eq(project_id)))
            .execute(&mut conn)
            .unwrap();
        let redeemed = setup(&mut conn, uuid);
        assert_eq!(redeemed.project_id, None);
        assert_eq!(redeemed.redeemed, Some(at(11)));

        diesel::delete(schema::user::table.filter(schema::user::id.eq(user_id)))
            .execute(&mut conn)
            .unwrap();
        assert_eq!(left(&mut conn, uuid, at(12)), (false, false));
    }

    // Kills a write that brings a request that ended back, one that leaves anything behind as it is
    // refused, and one that says that the request ended in another way.
    #[test]
    fn a_request_that_ended_stays_ended() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        // Nobody presses Approve before the request ends, and its row stays for an hour more
        let expired = propose(&mut conn);
        let denied = propose(&mut conn);
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(denied)),
        )
        .set(schema::oauth_setup::denied.eq(at(5)))
        .execute(&mut conn)
        .unwrap();
        let redeemed = propose(&mut conn);
        press(&mut conn, redeemed, user_id, at(10));
        redeem(&mut conn, redeemed, project_id, at(11));
        let code_hash = OAuthCodeHash::from(&OAuthCode::generate());
        let rows = |conn: &mut SqliteConnection, uuid| {
            format!("{:?} {:?}", authorization(conn, uuid), setup(conn, uuid))
        };

        for (uuid, now, end) in [
            (expired, at(30), OAuthSetupEnd::Expired),
            (expired, before(at(30 + 60)), OAuthSetupEnd::Expired),
            (denied, at(5), OAuthSetupEnd::Denied),
            (denied, at(30), OAuthSetupEnd::Denied),
            (redeemed, at(11), OAuthSetupEnd::Redeemed),
            (redeemed, at(40), OAuthSetupEnd::Redeemed),
        ] {
            let ended = rows(&mut conn, uuid);
            for written in [
                QueryOAuthSetup::press(&mut conn, uuid, user_id, now, choice(), now),
                QueryOAuthSetup::code(&mut conn, uuid, &code_hash, now),
                QueryOAuthSetup::checkout(&mut conn, uuid, &"cs".parse().unwrap(), now),
                QueryOAuthSetup::redeem(&mut conn, uuid, project_id, now),
            ] {
                assert_eq!(written, Ok(Err(end)), "{now}");
            }
            assert_eq!(rows(&mut conn, uuid), ended, "{now}");
        }

        press(&mut conn, expired, user_id, before(at(30)));
        assert!(!authorization(&mut conn, expired).is_expired(at(30)));
    }

    // Kills a second setup of a request, whose setup is found by the request alone.
    #[test]
    fn a_request_has_one_setup() {
        let mut conn = setup_test_db();
        let uuid = propose(&mut conn);

        let second = QueryOAuthSetup::insert(&mut conn, uuid, proposal(), at(0), at(30));

        assert!(
            matches!(
                second,
                Err(Error::DatabaseError(DatabaseErrorKind::UniqueViolation, _))
            ),
            "{second:?}"
        );
    }

    #[test]
    fn a_write_to_a_setup_that_is_gone_is_not_found() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let uuid = request().insert(&mut conn, at(0)).unwrap();
        let code_hash = OAuthCodeHash::from(&OAuthCode::generate());

        for written in [
            QueryOAuthSetup::press(&mut conn, uuid, user_id, at(1), choice(), at(1)),
            QueryOAuthSetup::code(&mut conn, uuid, &code_hash, at(1)),
            QueryOAuthSetup::checkout(&mut conn, uuid, &"cs".parse().unwrap(), at(1)),
            QueryOAuthSetup::redeem(&mut conn, uuid, project_id, at(1)),
        ] {
            assert_eq!(written, Err(Error::NotFound));
        }
    }

    // Kills a press that records a choice for a request that is gone.
    #[test]
    fn a_press_of_a_request_that_is_gone_is_not_found() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let uuid = propose(&mut conn);
        diesel::delete(schema::oauth_authorization::table)
            .execute(&mut conn)
            .unwrap();

        let pressed = QueryOAuthSetup::press(&mut conn, uuid, user_id, at(1), choice(), at(1));

        assert_eq!(pressed, Err(Error::NotFound));
        assert_eq!(setup(&mut conn, uuid).user_id, None);
    }
}
