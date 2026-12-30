use std::collections::HashMap;

use bencher_json::{
    DateTime, JsonOAuthListener, JsonOAuthSetup, JsonSetupChoice, JsonSetupProposal, NonEmpty,
    OAuthAuthorizationUuid, OAuthCodeHash, OAuthListenSeconds, OAuthSetupState, OrganizationUuid,
    ProjectUuid, RepositoryKey, RepositoryUrl, ResourceName,
    organization::member::OrganizationRole,
};
use chrono::TimeDelta;
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _, OptionalExtension as _,
    QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
    dsl::{exists, max},
    sqlite::Sqlite,
};

use super::{
    UserId,
    oauth::earliest,
    oauth_authorization::{CODE, OAuthAnswer, QueryOAuthAuthorization},
};
use crate::{
    context::DbConnection,
    model::{
        organization::OrganizationId,
        project::{ProjectId, QueryProject},
        stored_json::StoredJson,
    },
    schema::{self, oauth_setup as oauth_setup_table},
};

crate::macros::typed_id::typed_id!(OAuthSetupId);

/// How long a request lasts from its first press, for a code to end and another to take its place.
const PRESSED: TimeDelta = TimeDelta::minutes(30);
/// How long a request lasts from the first press that goes to a checkout, for the payment and then
/// for the code.
const PAYING: TimeDelta = TimeDelta::minutes(60);
/// How long a checkout session can be paid. Stripe takes no less than 30 minutes, by its own clock.
const SESSION: TimeDelta = TimeDelta::minutes(35);
/// How long a setup says how its request ended.
const ENDED: TimeDelta = TimeDelta::hours(1);
/// How long a setup waits for a payment that comes late.
const CHECKOUT: TimeDelta = TimeDelta::days(7);
/// How long a setup is kept for another request that asks for the same, which is as long as a
/// request can last.
const REDEEMED: TimeDelta = TimeDelta::hours(2);
/// How many checkouts of 1 person are read beside those that can still be paid, since each one is a
/// request to Stripe. A payment is recorded at the next setup, so hardly any stand behind as many
/// others.
const CHECKOUTS: usize = 8;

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
    /// The organization that the checkout is for. A later choice can be for another one.
    pub checkout_organization: Option<OrganizationUuid>,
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

    /// What the user chose for `repository` in their newest setup that went to a checkout and whose
    /// code nobody exchanged, however its request ended. A checkout counts only if it came after the
    /// user last finished a setup of the repository.
    pub fn unfinished_choice(
        conn: &mut DbConnection,
        user_id: UserId,
        repository: &RepositoryKey,
    ) -> diesel::QueryResult<Option<JsonSetupChoice>> {
        let finished = schema::oauth_setup::table
            .filter(schema::oauth_setup::user_id.eq(user_id))
            .filter(schema::oauth_setup::repository.eq(repository))
            .select(max(schema::oauth_setup::redeemed))
            .first::<Option<DateTime>>(conn)?;
        let mut unfinished = schema::oauth_setup::table
            .filter(schema::oauth_setup::user_id.eq(user_id))
            .filter(schema::oauth_setup::repository.eq(repository))
            .filter(schema::oauth_setup::checkout.is_not_null())
            .filter(schema::oauth_setup::redeemed.is_null())
            .into_boxed();
        if let Some(finished) = finished {
            // The end of the row says when the checkout was made
            unfinished = unfinished.filter(schema::oauth_setup::expiration.gt(finished + CHECKOUT));
        }
        let choice: Option<Option<StoredJson<JsonSetupChoice>>> = unfinished
            .order(schema::oauth_setup::id.desc())
            .select(schema::oauth_setup::choice)
            .first(conn)
            .optional()?;
        Ok(choice.flatten().map(|StoredJson(choice)| choice))
    }

    /// The newest checkouts of the user, or for an `organization` its [`Self::to_checkouts`], the
    /// newest setup first. A setup whose code was exchanged has none left, unless it went to another
    /// organization than its checkout.
    pub fn checkouts(
        conn: &mut DbConnection,
        user_id: UserId,
        organization: Option<OrganizationUuid>,
        now: DateTime,
    ) -> diesel::QueryResult<Vec<OAuthSetupCheckout>> {
        let query_setups = schema::oauth_setup::table
            .filter(schema::oauth_setup::user_id.eq(user_id))
            .filter(schema::oauth_setup::checkout.is_not_null())
            .filter(schema::oauth_setup::expiration.gt(now))
            .order(schema::oauth_setup::id.desc())
            .select(Self::as_select())
            .load(conn)?;
        let left = query_setups
            .iter()
            .filter(|setup| setup.redeemed.is_none() || !setup.is_for_checkout());
        Ok(if organization.is_some() {
            Self::to_checkouts(
                left.filter(|setup| setup.checkout_organization == organization),
                now,
            )
        } else {
            left.filter_map(Self::to_checkout).take(CHECKOUTS).collect()
        })
    }

    /// The [`Self::to_checkouts`] of other people for the `organization`, the newest setup first.
    pub fn checkouts_of_others(
        conn: &mut DbConnection,
        user_id: UserId,
        organization: OrganizationUuid,
        others: OtherBuyers,
        now: DateTime,
    ) -> diesel::QueryResult<Vec<OAuthSetupCheckout>> {
        let leaders = schema::organization_role::table
            .inner_join(schema::organization::table)
            .filter(schema::organization::uuid.eq(organization))
            .filter(schema::organization_role::role.eq(OrganizationRole::Leader))
            .select(schema::organization_role::user_id.nullable());
        let mut query = schema::oauth_setup::table
            .filter(schema::oauth_setup::checkout_organization.eq(organization))
            .filter(schema::oauth_setup::user_id.ne(user_id))
            .filter(schema::oauth_setup::expiration.gt(now))
            .into_boxed();
        if others == OtherBuyers::Leaders {
            query = query.filter(schema::oauth_setup::user_id.eq_any(leaders));
        }
        let query_setups = query
            .order(schema::oauth_setup::id.desc())
            .select(Self::as_select())
            .load(conn)?;
        Ok(Self::to_checkouts(query_setups.iter(), now))
    }

    /// Every checkout that can still be paid, and the newest others of each person. So no checkout
    /// hides one that somebody can pay, and nobody's hide those of another.
    fn to_checkouts<'a>(
        newest_first: impl Iterator<Item = &'a Self>,
        now: DateTime,
    ) -> Vec<OAuthSetupCheckout> {
        let mut people = HashMap::<Option<UserId>, usize>::new();
        newest_first
            .filter(|setup| {
                let newer = people.entry(setup.user_id).or_default();
                *newer += 1;
                *newer <= CHECKOUTS || setup.can_be_paid(now)
            })
            .filter_map(Self::to_checkout)
            .collect()
    }

    /// Whether the checkout is so new that its session can be open. The end of the row says when the
    /// session was made, or a later time.
    fn can_be_paid(&self, now: DateTime) -> bool {
        self.expiration.timestamp() > (now + (CHECKOUT - SESSION)).timestamp()
    }

    /// The newest checkout of this setup.
    pub fn to_checkout(&self) -> Option<OAuthSetupCheckout> {
        Some(OAuthSetupCheckout {
            authorization: self.authorization,
            session: self.checkout.clone()?,
            organization: self.checkout_organization?,
        })
    }

    /// Whether the setup has a checkout for the organization that it goes to.
    fn is_for_checkout(&self) -> bool {
        self.checkout.is_some()
            && self
                .choice
                .as_ref()
                .is_some_and(|StoredJson(choice)| choice.organization == self.checkout_organization)
    }

    /// The project in the organization that another approval of the same setup made while this
    /// request was open: one for a new project with the same name, for the same `repository`. A
    /// checkout with no remote has none, since nothing says that another one holds the same code.
    ///
    /// The names are the chosen ones: the project has another one if its name was taken.
    pub fn twin(
        &self,
        conn: &mut DbConnection,
        organization_id: OrganizationId,
        repository: Option<&RepositoryUrl>,
        name: &ResourceName,
    ) -> diesel::QueryResult<Option<QueryProject>> {
        let Some(repository) = repository else {
            return Ok(None);
        };
        let made = schema::oauth_setup::table
            .inner_join(
                schema::project::table
                    .on(schema::oauth_setup::project_id.eq(schema::project::id.nullable())),
            )
            .filter(schema::oauth_setup::repository.eq(repository.key()))
            .filter(schema::oauth_setup::authorization.ne(self.authorization))
            .filter(schema::oauth_setup::redeemed.ge(self.created))
            .filter(schema::project::organization_id.eq(organization_id))
            .filter(schema::project::deleted.is_null())
            .order((
                schema::oauth_setup::redeemed.desc(),
                schema::oauth_setup::id.desc(),
            ))
            .select((schema::oauth_setup::choice, QueryProject::as_select()))
            .load::<(Option<StoredJson<JsonSetupChoice>>, QueryProject)>(conn)?;
        Ok(made.into_iter().find_map(|(choice, project)| {
            let StoredJson(choice) = choice?;
            (choice.project.is_none() && choice.name.as_ref() == Some(name)).then_some(project)
        }))
    }

    /// Whether the user can still answer the request, also with another choice than before.
    pub fn is_open(&self, query_authorization: &QueryOAuthAuthorization, now: DateTime) -> bool {
        self.end(query_authorization, now).is_none()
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

    /// How the request ended, if it did.
    pub fn end(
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
            None if self.is_for_checkout() => OAuthSetupState::Checkout,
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
        let is_open = self.is_open(query_authorization, now);
        JsonOAuthSetup {
            state: self.state(query_authorization, now),
            listener: self.listener(now).filter(|_| is_open),
            proposal: is_open.then_some(self.proposal.0),
            code_expiration: self.code_expiration,
            project,
        }
    }

    /// The CLI's newest promise to listen, while it holds.
    pub fn listener(&self, now: DateTime) -> Option<JsonOAuthListener> {
        self.listening
            .filter(|until| until.timestamp() > now.timestamp())
            .map(|until| JsonOAuthListener {
                until,
                promise: self.promise.0,
            })
    }

    /// Move the end of the request for a checkout session that is about to be made, and answer when
    /// the session has to end, which is never after the request. Only the first one moves it. A later
    /// one ends the request if too little of it is left.
    ///
    /// The setup waits for the payment from here on, so a session that is never made has moved the
    /// end too, and no chain of presses keeps a request open.
    pub fn begin_checkout(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        now: DateTime,
    ) -> diesel::QueryResult<Result<DateTime, OAuthSetupEnd>> {
        let (query_authorization, query_setup) = match Self::open(conn, authorization, now)? {
            Ok(open) => open,
            Err(end) => return Ok(Err(end)),
        };
        let query_request = schema::oauth_authorization::table
            .filter(schema::oauth_authorization::uuid.eq(authorization));
        let session_end = now + SESSION;
        let is_first = query_setup.expiration.timestamp()
            <= (query_authorization.expiration + ENDED).timestamp();
        if is_first {
            diesel::update(query_request)
                .set(schema::oauth_authorization::expiration.eq(now + PAYING))
                .execute(conn)?;
        } else if session_end.timestamp() > query_authorization.expiration.timestamp() {
            diesel::update(query_request)
                .set(schema::oauth_authorization::expiration.eq(now))
                .execute(conn)?;
            return Ok(Err(OAuthSetupEnd::Expired));
        }
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set(schema::oauth_setup::expiration.eq(now + CHECKOUT))
        .execute(conn)?;
        Ok(Ok(session_end))
    }

    /// Record what the user chose, which ends the code of an earlier press. The first press moves
    /// the end of the request, and no later one does. The setup keeps its checkout, also for a choice
    /// of another organization, since it can be paid.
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
            // One that goes to a checkout has moved it further already
            latest(query_authorization.expiration, now + PRESSED)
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

    /// Record the newest checkout session, which was made at `now` for the organization of the choice.
    pub fn checkout(
        conn: &mut DbConnection,
        authorization: OAuthAuthorizationUuid,
        session: &NonEmpty,
        now: DateTime,
    ) -> diesel::QueryResult<Result<(), OAuthSetupEnd>> {
        let (_, query_setup) = match Self::open(conn, authorization, now)? {
            Ok(open) => open,
            Err(end) => return Ok(Err(end)),
        };
        let organization = query_setup
            .choice
            .and_then(|StoredJson(choice)| choice.organization);
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set((
            schema::oauth_setup::checkout.eq(session),
            schema::oauth_setup::checkout_organization.eq(organization),
            schema::oauth_setup::expiration.eq(now + CHECKOUT),
        ))
        .execute(conn)?;
        Ok(Ok(()))
    }

    /// Record that the code was exchanged, for `project_id`. The row stays for as long as the user's
    /// checkouts for the same repository, whose choices it ends.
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
        let checkouts = schema::oauth_setup::table
            .filter(schema::oauth_setup::user_id.eq(query_setup.user_id))
            .filter(schema::oauth_setup::repository.eq(&query_setup.repository))
            .filter(schema::oauth_setup::checkout.is_not_null())
            .filter(schema::oauth_setup::redeemed.is_null())
            .select(max(schema::oauth_setup::expiration))
            .first::<Option<DateTime>>(conn)?;
        let expiration = latest(query_setup.expiration, now + REDEEMED);
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(authorization)),
        )
        .set((
            schema::oauth_setup::project_id.eq(project_id),
            schema::oauth_setup::redeemed.eq(now),
            schema::oauth_setup::expiration
                .eq(checkouts.map_or(expiration, |checkouts| latest(expiration, checkouts))),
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

/// The checkout session of a setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthSetupCheckout {
    pub authorization: OAuthAuthorizationUuid,
    /// The Stripe checkout session.
    pub session: NonEmpty,
    /// The organization that the plan is for.
    pub organization: OrganizationUuid,
}

/// The other people whose checkouts for an organization count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherBuyers {
    /// Whoever can still pay.
    All,
    /// Whoever can record a payment.
    Leaders,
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
        DateTime, JsonOAuthListener, JsonSetupChoice, JsonSetupProposal, OAuthAuthorizationUuid,
        OAuthClientId, OAuthCode, OAuthCodeHash, OAuthListenSeconds, OAuthSetupState,
        OrganizationUuid, organization::member::OrganizationRole,
    };
    use chrono::TimeDelta;
    use diesel::{
        ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, QueryResult,
        RunQueryDsl as _, SqliteConnection,
        result::{DatabaseErrorKind, Error},
    };
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{OAuthSetupEnd, OAuthSetupPromise, OtherBuyers, QueryOAuthSetup};
    use crate::{
        macros::sql::last_insert_rowid,
        model::{
            project::ProjectId,
            user::{
                InsertUser, UserId,
                oauth_authorization::{
                    NewOAuthAuthorization, OAuthAnswer, QueryOAuthAuthorization,
                },
            },
        },
        schema,
        test_util::{create_base_entities, create_user, setup_test_db},
    };

    const WIDGETS: &str = "https://github.com/Acme/Widgets";
    const OTHER: &str = "https://github.com/acme/other";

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

    /// A second user.
    fn create_grace(conn: &mut SqliteConnection) -> UserId {
        create_person(conn, "Grace")
    }

    fn create_person(conn: &mut SqliteConnection, name: &str) -> UserId {
        let person = InsertUser::new(
            conn,
            name.parse().unwrap(),
            None,
            format!("{name}@example.com").parse().unwrap(),
            None,
            at(0),
        );
        diesel::insert_into(schema::user::table)
            .values(person)
            .execute(conn)
            .unwrap();
        diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap()
    }

    /// A request with a setup, made at `at(0)`.
    fn propose(conn: &mut SqliteConnection) -> OAuthAuthorizationUuid {
        request()
            .insert_with_setup(conn, proposal(), at(0))
            .unwrap()
    }

    /// A checkout of the user for the organization, made at `at(1)`.
    fn buy(
        conn: &mut SqliteConnection,
        user_id: UserId,
        organization: OrganizationUuid,
        session: &str,
    ) {
        let uuid = propose(conn);
        let choice = JsonSetupChoice {
            organization: Some(organization),
            ..choice()
        };
        QueryOAuthSetup::press(conn, uuid, user_id, at(1), choice, at(1))
            .unwrap()
            .unwrap();
        QueryOAuthSetup::checkout(conn, uuid, &session.parse().unwrap(), at(1))
            .unwrap()
            .unwrap();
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

    // Kills a payment that goes with a setup that is done. One for a repository stays for as long as
    // the checkouts for the repository, so this one has none.
    #[test]
    fn a_redeemed_setup_without_a_repository_waits_for_its_payment() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let uuid = propose(&mut conn);
        let choice = JsonSetupChoice {
            repository: None,
            ..choice()
        };
        QueryOAuthSetup::press(&mut conn, uuid, user_id, at(10), choice, at(10))
            .unwrap()
            .unwrap();
        QueryOAuthSetup::checkout(&mut conn, uuid, &"cs_test".parse().unwrap(), at(10))
            .unwrap()
            .unwrap();
        redeem(&mut conn, uuid, project_id, at(11));

        assert_goes_at(&mut conn, uuid, at(10) + TimeDelta::days(7));
    }

    // Kills a session that outlives its request, a second move of the request's end, one also for a
    // session that was never made, and a request that stays open with too little time.
    #[test]
    fn a_checkout_moves_the_end_of_its_request_once() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let begin = |conn: &mut SqliteConnection, uuid, now| {
            QueryOAuthSetup::begin_checkout(conn, uuid, now).unwrap()
        };

        let first = propose(&mut conn);
        let later = propose(&mut conn);
        press(&mut conn, later, user_id, at(29));
        for (uuid, begun) in [(first, 10), (later, 58)] {
            let end = at(begun + 60);
            assert_eq!(begin(&mut conn, uuid, at(begun)), Ok(at(begun + 35)));
            press(&mut conn, uuid, user_id, at(begun));
            assert_eq!(authorization(&mut conn, uuid).expiration, end);

            let last = at(begun + 25);
            assert_eq!(begin(&mut conn, uuid, last), Ok(end));
            press(&mut conn, uuid, user_id, last);
            assert_eq!(authorization(&mut conn, uuid).expiration, end);
            // The row waits for the payment from there on
            assert_eq!(setup(&mut conn, uuid).expiration, last + TimeDelta::days(7));

            let too_late = last + TimeDelta::seconds(1);
            let ended = Err(OAuthSetupEnd::Expired);
            assert_eq!(begin(&mut conn, uuid, too_late), ended);
            assert!(authorization(&mut conn, uuid).is_expired(too_late));
            assert_eq!(begin(&mut conn, uuid, too_late), ended);
        }
    }

    // Kills a checkout that takes the organization of a later choice, or that is lost to it, one that
    // a setup waits for although it goes elsewhere, and one that is lost with a setup that is done.
    #[test]
    fn a_setup_keeps_its_checkout_and_the_organization_of_it() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let organization = OrganizationUuid::new();
        let choose = |conn: &mut SqliteConnection, uuid, organization, now| {
            let choice = JsonSetupChoice {
                organization,
                ..choice()
            };
            QueryOAuthSetup::press(conn, uuid, user_id, now, choice, now)
                .unwrap()
                .unwrap();
        };
        let checkouts = |conn: &mut SqliteConnection, only| {
            QueryOAuthSetup::checkouts(conn, user_id, only, at(5))
                .unwrap()
                .into_iter()
                .map(|checkout| {
                    assert_eq!(checkout.organization, organization);
                    checkout.session.to_string()
                })
                .collect::<Vec<_>>()
        };
        let state = |conn: &mut SqliteConnection, uuid| {
            let query_authorization = authorization(conn, uuid);
            setup(conn, uuid).state(&query_authorization, at(5))
        };
        let mut made = Vec::new();
        for session in ["cs_first", "cs_second", "cs_third"] {
            let uuid = propose(&mut conn);
            choose(&mut conn, uuid, Some(organization), at(1));
            QueryOAuthSetup::checkout(&mut conn, uuid, &session.parse().unwrap(), at(1))
                .unwrap()
                .unwrap();
            choose(&mut conn, uuid, Some(organization), at(2));
            assert_eq!(state(&mut conn, uuid), OAuthSetupState::Checkout);
            made.push(uuid);
        }
        let all = ["cs_third", "cs_second", "cs_first"];
        assert_eq!(checkouts(&mut conn, None), all);

        choose(&mut conn, made[0], None, at(3));
        choose(&mut conn, made[1], Some(OrganizationUuid::new()), at(3));
        for uuid in [made[0], made[1]] {
            assert_eq!(state(&mut conn, uuid), OAuthSetupState::Pending);
        }
        assert_eq!(checkouts(&mut conn, None), all);
        assert_eq!(checkouts(&mut conn, Some(organization)), all);
        let other = Some(OrganizationUuid::new());
        assert_eq!(checkouts(&mut conn, other), Vec::<String>::new());

        // Its plan is recorded once the setup of its own organization is done
        for uuid in made.iter().copied() {
            redeem(&mut conn, uuid, project_id, at(4));
        }
        assert_eq!(checkouts(&mut conn, None), ["cs_second", "cs_first"]);
        // The setup itself still knows it
        let redeemed = setup(&mut conn, made[2]).to_checkout().unwrap();
        assert_eq!(redeemed.session.as_ref(), "cs_third");
        assert_eq!(redeemed.authorization, made[2]);
    }

    // Kills a list that asks Stripe for each checkout that the user has ever left, one that keeps the
    // oldest, one whose checkouts for another organization leave no room, and one for an organization
    // that leaves out a session that somebody can still pay.
    #[test]
    fn only_the_newest_checkouts_are_read() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let (first, second) = (OrganizationUuid::new(), OrganizationUuid::new());
        let organizations = [[first; 15], [second; 15]].concat();
        for (index, organization) in organizations.into_iter().enumerate() {
            let uuid = propose(&mut conn);
            let choice = JsonSetupChoice {
                organization: Some(organization),
                ..choice()
            };
            QueryOAuthSetup::press(&mut conn, uuid, user_id, at(1), choice, at(1))
                .unwrap()
                .unwrap();
            let session = format!("cs_{index}").parse().unwrap();
            QueryOAuthSetup::checkout(&mut conn, uuid, &session, at(1))
                .unwrap()
                .unwrap();
        }
        let ended = at(1 + 35);
        for (only, now, newest, count) in [
            (None, at(1), 29, 8),
            (Some(first), before(ended), 14, 15),
            (Some(first), ended, 14, 8),
            (Some(second), before(ended), 29, 15),
            (Some(second), ended, 29, 8),
        ] {
            let sessions = QueryOAuthSetup::checkouts(&mut conn, user_id, only, now)
                .unwrap()
                .into_iter()
                .map(|checkout| checkout.session.to_string())
                .collect::<Vec<_>>();
            let expected = (0..count)
                .map(|older| format!("cs_{}", newest - older))
                .collect::<Vec<_>>();
            assert_eq!(sessions, expected);
        }
    }

    // Kills a list that has the user's own checkouts, those for another organization, those that have
    // ended, or each one that the others have ever left, and one where the checkouts of 1 person hide
    // that of another, or a session that somebody can still pay.
    #[test]
    fn a_leader_finds_the_checkouts_of_the_others() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let grace_id = create_grace(&mut conn);
        let reader_id = UserId::default();
        let organization_id = create_base_entities(&mut conn).organization_id;
        let organization: OrganizationUuid = schema::organization::table
            .filter(schema::organization::id.eq(organization_id))
            .select(schema::organization::uuid)
            .first(&mut conn)
            .unwrap();
        for leader in [user_id, grace_id] {
            diesel::insert_into(schema::organization_role::table)
                .values((
                    schema::organization_role::user_id.eq(leader),
                    schema::organization_role::organization_id.eq(organization_id),
                    schema::organization_role::role.eq(OrganizationRole::Leader),
                    schema::organization_role::created.eq(at(0)),
                    schema::organization_role::modified.eq(at(0)),
                ))
                .execute(&mut conn)
                .unwrap();
        }
        buy(&mut conn, grace_id, organization, "cs_grace");
        for index in 0..10 {
            buy(&mut conn, user_id, organization, &format!("cs_{index}"));
        }
        buy(&mut conn, user_id, OrganizationUuid::new(), "cs_elsewhere");

        let mut others = |user_id, others, now| {
            QueryOAuthSetup::checkouts_of_others(&mut conn, user_id, organization, others, now)
                .unwrap()
                .into_iter()
                .map(|checkout| checkout.session.to_string())
                .collect::<Vec<_>>()
        };
        let newest = |count| {
            let newest = (0..10).rev().take(count);
            newest
                .map(|index| format!("cs_{index}"))
                .collect::<Vec<_>>()
        };
        let and_grace = |count| [newest(count), vec!["cs_grace".to_owned()]].concat();
        let ended = at(1 + 35);
        let end = at(1) + TimeDelta::days(7);
        for buyers in [OtherBuyers::All, OtherBuyers::Leaders] {
            assert_eq!(others(grace_id, buyers, before(ended)), newest(10));
            assert_eq!(others(grace_id, buyers, ended), newest(8));
            assert_eq!(others(reader_id, buyers, before(ended)), and_grace(10));
            assert_eq!(others(reader_id, buyers, before(end)), and_grace(8));
            assert_eq!(others(user_id, buyers, before(end)), ["cs_grace"]);
            assert_eq!(others(user_id, buyers, end), Vec::<String>::new());
        }

        // Whoever has lost the role can still pay, and cannot record it
        diesel::delete(schema::organization_role::table)
            .execute(&mut conn)
            .unwrap();
        for (buyers, expected) in [
            (OtherBuyers::All, vec!["cs_grace".to_owned()]),
            (OtherBuyers::Leaders, vec![]),
        ] {
            let found = QueryOAuthSetup::checkouts_of_others(
                &mut conn,
                user_id,
                organization,
                buyers,
                at(1),
            )
            .unwrap()
            .into_iter()
            .map(|checkout| checkout.session.to_string())
            .collect::<Vec<_>>();
            assert_eq!(found, expected, "{buyers:?}");
        }
    }

    // Kills a limit on the checkouts of all people together, which leaves out a session that somebody
    // can still pay.
    #[test]
    fn many_checkouts_of_several_people_are_all_found() {
        let mut conn = setup_test_db();
        let organization = OrganizationUuid::new();
        let mut sessions = Vec::new();
        for name in ["Ada", "Grace", "Barbara", "Radia"] {
            let user_id = create_person(&mut conn, name);
            for index in 0..10 {
                let session = format!("cs_{name}_{index}");
                buy(&mut conn, user_id, organization, &session);
                sessions.insert(0, session);
            }
        }

        let found = QueryOAuthSetup::checkouts_of_others(
            &mut conn,
            UserId::default(),
            organization,
            OtherBuyers::All,
            before(at(1 + 35)),
        )
        .unwrap()
        .into_iter()
        .map(|checkout| checkout.session.to_string())
        .collect::<Vec<_>>();
        assert_eq!(found.len(), 40);
        assert_eq!(found, sessions);
    }

    // Kills a choice of a checkout that the user left and that comes back after they have finished
    // another setup of the repository, at once or days later, and one that is lost to a setup of
    // another repository, or to one that was finished before the checkout.
    #[test]
    fn a_finished_setup_ends_the_choice_of_an_earlier_checkout() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let name = |name: &str| JsonSetupChoice {
            name: Some(name.parse().unwrap()),
            ..choice()
        };
        let choose = |conn: &mut SqliteConnection, choice: JsonSetupChoice, now| {
            let uuid = request().insert_with_setup(conn, proposal(), now).unwrap();
            QueryOAuthSetup::press(conn, uuid, user_id, now, choice, now)
                .unwrap()
                .unwrap();
            uuid
        };
        let pay = |conn: &mut SqliteConnection, uuid, now| {
            QueryOAuthSetup::checkout(conn, uuid, &"cs_test".parse().unwrap(), now)
                .unwrap()
                .unwrap();
        };
        let unfinished = |conn: &mut SqliteConnection| {
            let repository = choice().repository.unwrap().key();
            QueryOAuthSetup::unfinished_choice(conn, user_id, &repository)
                .unwrap()
                .and_then(|choice| choice.name)
                .map(|name| name.to_string())
        };

        let abandoned = choose(&mut conn, name("abandoned"), at(0));
        pay(&mut conn, abandoned, at(1));
        assert_eq!(unfinished(&mut conn).as_deref(), Some("abandoned"));

        let elsewhere = JsonSetupChoice {
            repository: Some(OTHER.parse().unwrap()),
            ..choice()
        };
        let elsewhere = choose(&mut conn, elsewhere, at(1));
        redeem(&mut conn, elsewhere, project_id, at(1));
        assert_eq!(unfinished(&mut conn).as_deref(), Some("abandoned"));

        let finished = choose(&mut conn, choice(), at(1));
        redeem(&mut conn, finished, project_id, at(1));
        assert_eq!(unfinished(&mut conn), None);
        // The setup that ended it stays for as long as it does
        let end = at(1) + TimeDelta::days(7);
        for uuid in [abandoned, finished] {
            assert_eq!(left(&mut conn, uuid, before(end)), (true, true));
        }
        assert_eq!(unfinished(&mut conn), None);

        let late = choose(&mut conn, name("late"), end);
        let finished = choose(&mut conn, choice(), end);
        redeem(&mut conn, finished, project_id, end);
        pay(&mut conn, late, end + TimeDelta::seconds(1));
        assert_eq!(unfinished(&mut conn).as_deref(), Some("late"));
    }

    // Kills an end that is that of the checkouts alone, and one that a checkout of another user or
    // for another repository moves.
    #[test]
    fn a_redeemed_setup_stays_as_long_as_the_checkouts_that_it_ends() {
        let redeemed = at(0) + TimeDelta::days(7);
        let hours = |hours: i64| redeemed + TimeDelta::hours(hours);
        for (case, is_users, repository, paid, end) in [
            (
                "one that ends later",
                true,
                WIDGETS,
                hours(-1),
                hours(7 * 24 - 1),
            ),
            (
                "one that ends before",
                true,
                WIDGETS,
                hours(1 - 7 * 24),
                hours(2),
            ),
            ("another user's", false, WIDGETS, hours(-1), hours(2)),
            ("another repository's", true, OTHER, hours(-1), hours(2)),
        ] {
            let mut conn = setup_test_db();
            let user_id = create_user(&mut conn);
            let project_id = create_base_entities(&mut conn).project_id;
            let other_id = create_grace(&mut conn);
            let choose = |conn: &mut SqliteConnection, user_id, repository: &str, now| {
                let uuid = request().insert_with_setup(conn, proposal(), now).unwrap();
                let choice = JsonSetupChoice {
                    repository: Some(repository.parse().unwrap()),
                    ..choice()
                };
                QueryOAuthSetup::press(conn, uuid, user_id, now, choice, now)
                    .unwrap()
                    .unwrap();
                uuid
            };

            let payer = if is_users { user_id } else { other_id };
            let waiting = choose(&mut conn, payer, repository, paid);
            QueryOAuthSetup::checkout(&mut conn, waiting, &"cs_test".parse().unwrap(), paid)
                .unwrap()
                .unwrap();
            let finished = choose(&mut conn, user_id, WIDGETS, redeemed);
            redeem(&mut conn, finished, project_id, redeemed);

            assert_eq!(setup(&mut conn, finished).expiration, end, "{case}");
        }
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
                QueryOAuthSetup::begin_checkout(&mut conn, uuid, now).map(|begun| begun.map(drop)),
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

    const MINUTE: i64 = 60;

    /// The time `seconds` after the request.
    fn after(seconds: i64) -> DateTime {
        DateTime::TEST + TimeDelta::seconds(seconds)
    }

    /// A request with a setup and no checkout, and what it promises: it ends 30 minutes after it was
    /// made, or after its first press if there is one, and at once as the person denies it or its code
    /// is exchanged. Nothing brings it back. Each time is in seconds after the request.
    struct Request {
        conn: SqliteConnection,
        user_id: UserId,
        project_id: ProjectId,
        uuid: OAuthAuthorizationUuid,
        now: i64,
        is_pressed: bool,
        /// The newest code since the last press, and its end.
        code: Option<(OAuthCodeHash, i64)>,
        /// When time ends the request, or when the person denied it.
        end: i64,
        /// How a person or the CLI ended it before time did.
        ended: Option<OAuthSetupEnd>,
        /// How long the setup says how the request ended, at the least.
        kept: i64,
    }

    #[hegel::state_machine]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "a rule takes its test case by value"
    )]
    impl Request {
        fn new() -> Self {
            let mut conn = setup_test_db();
            Self {
                user_id: create_user(&mut conn),
                project_id: create_base_entities(&mut conn).project_id,
                uuid: propose(&mut conn),
                conn,
                now: 0,
                is_pressed: false,
                code: None,
                end: 30 * MINUTE,
                ended: None,
                kept: 90 * MINUTE,
            }
        }

        fn end(&self) -> Option<OAuthSetupEnd> {
            self.ended
                .or_else(|| (self.now >= self.end).then_some(OAuthSetupEnd::Expired))
        }

        fn rows(&mut self) -> (QueryOAuthAuthorization, QueryOAuthSetup) {
            (
                authorization(&mut self.conn, self.uuid),
                setup(&mut self.conn, self.uuid),
            )
        }

        /// Whether the request is open, so that it takes the write. One that has ended says how, and
        /// stays as it is.
        fn takes(
            &mut self,
            write: impl FnOnce(&mut Self, DateTime) -> QueryResult<Result<(), OAuthSetupEnd>>,
        ) -> bool {
            let end = self.end();
            let ended = end.map(|_| format!("{:?}", self.rows()));
            let written = write(self, after(self.now)).unwrap();
            assert_eq!(written, end.map_or(Ok(()), Err));
            assert_eq!(end.map(|_| format!("{:?}", self.rows())), ended);
            end.is_none()
        }

        #[rule]
        fn pass_time(&mut self, tc: TestCase) {
            self.now += tc.draw(gs::integers::<i64>().min_value(0).max_value(15)) * MINUTE;
        }

        #[rule]
        fn wait_for_an_end(&mut self, tc: TestCase) {
            let code_end = self.code.as_ref().map(|(_, end)| *end);
            let ends: Vec<i64> = [Some(self.end), code_end].into_iter().flatten().collect();
            let end = tc.draw(gs::sampled_from(ends));
            let time = end + tc.draw(gs::integers::<i64>().min_value(-1).max_value(1));
            tc.assume(self.now <= time);
            self.now = time;
        }

        #[rule]
        fn press(&mut self, _: TestCase) {
            let is_open = self.takes(|request, now| {
                let (uuid, user_id) = (request.uuid, request.user_id);
                QueryOAuthSetup::press(&mut request.conn, uuid, user_id, now, choice(), now)
            });
            if is_open {
                self.code = None;
                if !self.is_pressed {
                    self.is_pressed = true;
                    self.end = self.now + 30 * MINUTE;
                    self.kept = self.now + 90 * MINUTE;
                }
            }
        }

        #[rule]
        fn make_a_code(&mut self, _: TestCase) {
            let code_hash = OAuthCodeHash::from(&OAuthCode::generate());
            if self.takes(|request, now| {
                QueryOAuthSetup::code(&mut request.conn, request.uuid, &code_hash, now)
            }) {
                self.code = Some((code_hash, self.end.min(self.now + 5 * MINUTE)));
            }
        }

        // The 2 rules that end the request are rare, so that most walks go on
        #[rule(weight = 0.2)]
        fn exchange_the_code(&mut self, _: TestCase) {
            let is_open = self.takes(|request, now| {
                let (uuid, project_id) = (request.uuid, request.project_id);
                QueryOAuthSetup::redeem(&mut request.conn, uuid, project_id, now)
            });
            if is_open {
                self.ended = Some(OAuthSetupEnd::Redeemed);
                self.kept = self.kept.max(self.now + 120 * MINUTE);
            }
        }

        #[rule]
        fn listen(&mut self, tc: TestCase) {
            let seconds = tc.draw(gs::integers::<u16>().max_value(5400));
            let seconds = OAuthListenSeconds::try_from(seconds).unwrap();
            self.takes(|request, now| {
                let listener =
                    QueryOAuthSetup::listen(&mut request.conn, request.uuid, seconds, now)?;
                Ok(listener.map(|JsonOAuthListener { until, .. }| {
                    assert!(
                        until.timestamp() <= after(request.end).timestamp(),
                        "{until}"
                    );
                }))
            });
        }

        /// A code, even one that has ended, is an answer that nobody takes back.
        #[rule(weight = 0.2)]
        fn deny(&mut self, _: TestCase) {
            let before = format!("{:?}", self.rows());
            let now = after(self.now);
            let answer = QueryOAuthSetup::deny(&mut self.conn, self.uuid, now).unwrap();
            let end = self.end();
            if end.is_none() && self.code.is_none() {
                assert!(matches!(answer, OAuthAnswer::Recorded(_)), "{answer:?}");
                self.ended = Some(OAuthSetupEnd::Denied);
                self.end = self.now;
                return;
            }
            let is_expired = end == Some(OAuthSetupEnd::Expired);
            assert_eq!(matches!(answer, OAuthAnswer::Missing), is_expired);
            assert_eq!(matches!(answer, OAuthAnswer::Repeated), !is_expired);
            assert_eq!(format!("{:?}", self.rows()), before);
        }

        #[invariant(always_run)]
        fn the_rows_keep_the_promises(&mut self, _: TestCase) {
            let (query_authorization, query_setup) = self.rows();
            let end = query_setup.end(&query_authorization, after(self.now));
            assert_eq!(end, self.end());
            assert_eq!(query_authorization.expiration, after(self.end));
            let (code_hash, code_end) = self.code.clone().unzip();
            assert_eq!(query_authorization.code_hash, code_hash);
            assert_eq!(query_setup.code_expiration, code_end.map(after));
            assert!(query_setup.expiration.timestamp() >= after(self.kept).timestamp());
        }
    }

    // Kills a chain of presses that keeps a request open for longer than its first one gave it, a code
    // or a listener that outlives its request, a write that changes a request that ended, whatever came
    // before, and a setup that goes too early to say how.
    #[hegel::test]
    fn property_no_order_of_writes_keeps_a_request_open(tc: TestCase) {
        hegel::stateful::machine(Request::new()).steps(12).run(tc);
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
