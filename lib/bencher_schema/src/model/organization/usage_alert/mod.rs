#![cfg(feature = "plus")]

//! The emails that tell an organization's Leaders that its usage nears or passes a step in its price.
//!
//! A check compares the usage of the whole billing period with the marks, and records each new mark
//! with the emails to send for it.

use bencher_billing::{MeteredPlanBilling, PriceFacts, PriceFactsError};
use bencher_json::{
    BareMetalAmount, DateTime, PlanLevel, PlanStatus, UsageAlert,
    organization::member::OrganizationRole,
};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    dsl::{count_star, max},
};
use dropshot::HttpError;
use serde::{Deserialize, Serialize};

mod email;
mod step;

pub use email::{QueuedEmail, UsageAlertEmail};
pub(crate) use step::Usage;
use step::bare_metal_amount;
pub use step::{BareMetalFacts, Mark, NextTier, Recorded, SeriesFacts, UsageFacts};

use super::{
    OrganizationId,
    bare_metal_alert::{BareMetalAlert, BareMetalAlertError},
    runner_minute::count_runner_minutes,
};
use crate::{
    ApiContext,
    context::DbConnection,
    macros::sql::last_insert_rowid,
    model::{
        project::series::count_active,
        user::{UserId, gets_alert_emails},
    },
    schema::{
        self, usage_alert as usage_alert_table, usage_alert_email as usage_alert_email_table,
    },
    write_transaction,
};

crate::macros::typed_id::typed_id!(UsageAlertId);
crate::macros::typed_id::typed_id!(UsageAlertEmailId);

/// Why an organization's usage was not checked. No message holds a usage figure or a price.
#[derive(Debug, thiserror::Error)]
pub enum UsageAlertError {
    #[error("Failed to read the prices of the organization's plan: {0}")]
    PriceFacts(PriceFactsError),
    #[error("The plan's bare metal alert does not match its amount")]
    BareMetalAlert(#[from] BareMetalAlertError),
    #[error("Failed to read the organization's usage: {0}")]
    Usage(#[from] HttpError),
    #[error("Failed to read or write the usage alerts: {0}")]
    Database(#[from] diesel::result::Error),
}

/// Check the organization's usage in the billing period of `billing`, and record its new marks.
///
/// After a report, `reported` is the count of active Benchmark Series that the report left. Without
/// it, only bare metal is checked. A read decides, so a check takes the write lock only for a new
/// mark, where the rule is applied again to what is recorded by then. Each new mark wakes the task
/// that sends its emails.
pub async fn check_usage(
    context: &ApiContext,
    organization_id: OrganizationId,
    billing: &MeteredPlanBilling,
    reported: Option<u32>,
) -> Result<(), UsageAlertError> {
    if !context.messenger.sends_email() {
        return Ok(());
    }
    let price_facts = billing
        .price_facts
        .as_ref()
        .map_err(|e| UsageAlertError::PriceFacts(e.clone()))?;
    let period = Period {
        organization_id,
        start: billing.current_period_start,
        end: billing.current_period_end,
    };

    let mut steps = Vec::new();
    {
        let mut conn = context.database.get_auth_conn().await?;
        let series = reported
            .zip(price_facts.series.as_ref())
            .map(|(active_series, price)| Usage::Series {
                active_series,
                price,
            });
        let bare_metal = period.bare_metal(&mut conn, price_facts, reported)?;
        for usage in series.into_iter().chain(bare_metal) {
            let recorded = period.recorded(&mut conn, usage.into())?;
            if usage.step(recorded).is_some() {
                steps.push(usage);
            }
        }
    }

    let now = context.clock.now();
    for usage in steps {
        let is_new = write_transaction!(context, |conn| {
            let recorded = period.recorded(conn, usage.into())?;
            let Some((mark, facts)) = usage.step(recorded) else {
                return diesel::QueryResult::Ok(false);
            };
            InsertUsageAlert {
                organization_id,
                kind: usage.into(),
                period_start: period.start,
                period_end: period.end,
                mark,
                facts: UsageAlertFacts {
                    level: price_facts.level,
                    trial: billing.status == PlanStatus::Trialing,
                    cancel_at_period_end: price_facts.cancel_at_period_end,
                    usage: facts,
                },
                created: now,
            }
            .insert(conn)?;
            Ok(true)
        })?;
        if is_new {
            context.usage_alerts.wake();
        }
    }
    Ok(())
}

/// The billing period of an organization that a check covers, from `start` to before `end`.
#[derive(Clone, Copy)]
struct Period {
    organization_id: OrganizationId,
    start: DateTime,
    end: DateTime,
}

impl Period {
    /// The bare metal used, when the plan has a price for it and an amount to alert on.
    fn bare_metal(
        self,
        conn: &mut DbConnection,
        price_facts: &PriceFacts,
        reported: Option<u32>,
    ) -> Result<Option<Usage<'static>>, UsageAlertError> {
        let Self {
            organization_id,
            start,
            end,
        } = self;
        let Some(runner_minute) = price_facts.runner_minute else {
            return Ok(None);
        };
        let Some((alert, amount)) = schema::plan::table
            .filter(schema::plan::organization_id.eq(organization_id))
            .select((
                schema::plan::bare_metal_alert,
                schema::plan::bare_metal_alert_amount,
            ))
            .first::<(BareMetalAlert, Option<BareMetalAmount>)>(conn)
            .optional()?
        else {
            return Ok(None);
        };
        // Only the tier's price needs the count.
        let active_series = match (alert, reported) {
            (_, Some(active_series)) => active_series,
            (BareMetalAlert::Tier, None) => count_active(conn, organization_id, start, end)?,
            (BareMetalAlert::Amount | BareMetalAlert::Never, None) => 0,
        };
        let Some(amount) = bare_metal_amount(alert.into_json(amount)?, price_facts, active_series)
        else {
            return Ok(None);
        };
        let minutes = count_runner_minutes(conn, organization_id, start, end)?;
        Ok(Some(Usage::BareMetal {
            used: runner_minute.price(minutes),
            amount,
        }))
    }

    /// What is recorded for this kind of usage.
    fn recorded(
        self,
        conn: &mut DbConnection,
        kind: UsageAlertKind,
    ) -> diesel::QueryResult<Recorded> {
        schema::usage_alert::table
            .filter(schema::usage_alert::organization_id.eq(self.organization_id))
            .filter(schema::usage_alert::kind.eq(kind))
            .filter(schema::usage_alert::period_start.eq(self.start))
            .select((max(schema::usage_alert::mark), count_star()))
            .first(conn)
    }
}

/// A mark that an organization's usage reached in a billing period.
#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = usage_alert_table)]
struct InsertUsageAlert {
    organization_id: OrganizationId,
    kind: UsageAlertKind,
    period_start: DateTime,
    period_end: DateTime,
    mark: Mark,
    facts: UsageAlertFacts,
    created: DateTime,
}

/// An email of a usage alert still to send.
#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = usage_alert_email_table)]
struct InsertUsageAlertEmail {
    usage_alert_id: UsageAlertId,
    user_id: UserId,
}

impl InsertUsageAlert {
    /// Insert the alert and an email for each of its recipients, in the caller's transaction.
    fn insert(&self, conn: &mut DbConnection) -> diesel::QueryResult<()> {
        diesel::insert_into(usage_alert_table::table)
            .values(self)
            .execute(conn)?;
        let usage_alert_id = diesel::select(last_insert_rowid()).get_result(conn)?;
        let emails = recipients(self.organization_id)
            .select(schema::user::id)
            .load(conn)?
            .into_iter()
            .map(|user_id| InsertUsageAlertEmail {
                usage_alert_id,
                user_id,
            })
            .collect::<Vec<_>>();
        diesel::insert_into(usage_alert_email_table::table)
            .values(emails)
            .execute(conn)?;
        Ok(())
    }
}

/// The users who get the organization's usage alerts now: its Leaders who have usage alerts
/// on and get alert emails, while the organization is not deleted.
#[diesel::dsl::auto_type]
pub fn recipients(organization_id: OrganizationId) -> _ {
    let leader: OrganizationRole = OrganizationRole::Leader;
    let immediate: UsageAlert = UsageAlert::Immediate;
    schema::user::table
        .inner_join(schema::organization_role::table.inner_join(schema::organization::table))
        .filter(schema::organization_role::organization_id.eq(organization_id))
        .filter(schema::organization_role::role.eq(leader))
        .filter(schema::organization::deleted.is_null())
        .filter(schema::user::usage_alert.eq(immediate))
        .filter(gets_alert_emails())
}

/// What the email of a usage alert says, as it was when the usage reached the mark.
#[derive(
    Debug, Clone, PartialEq, Eq, Serialize, Deserialize, diesel::FromSqlRow, diesel::AsExpression,
)]
#[diesel(sql_type = diesel::sql_types::Text)]
pub struct UsageAlertFacts {
    pub level: PlanLevel,
    /// Whether the plan is in its trial, where nothing is charged.
    pub trial: bool,
    pub cancel_at_period_end: bool,
    pub usage: UsageFacts,
}

/// The kinds of usage that a plan charges for, each with marks of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, diesel::AsExpression)]
#[diesel(sql_type = diesel::sql_types::Integer)]
enum UsageAlertKind {
    Series,
    BareMetal,
}

const SERIES_INT: i32 = 0;
const BARE_METAL_INT: i32 = 1;

impl From<Usage<'_>> for UsageAlertKind {
    fn from(usage: Usage<'_>) -> Self {
        match usage {
            Usage::Series { .. } => Self::Series,
            Usage::BareMetal { .. } => Self::BareMetal,
        }
    }
}

impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for UsageAlertKind
where
    DB: diesel::backend::Backend,
    i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
{
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, DB>,
    ) -> diesel::serialize::Result {
        match self {
            Self::Series => SERIES_INT.to_sql(out),
            Self::BareMetal => BARE_METAL_INT.to_sql(out),
        }
    }
}

impl<DB> diesel::serialize::ToSql<diesel::sql_types::Text, DB> for UsageAlertFacts
where
    DB: diesel::backend::Backend,
    for<'a> String: diesel::serialize::ToSql<diesel::sql_types::Text, DB>
        + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
{
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, DB>,
    ) -> diesel::serialize::Result {
        out.set_value(serde_json::to_string(self)?);
        Ok(diesel::serialize::IsNull::No)
    }
}

impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Text, DB> for UsageAlertFacts
where
    DB: diesel::backend::Backend,
    String: diesel::deserialize::FromSql<diesel::sql_types::Text, DB>,
{
    fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
        Ok(serde_json::from_str(&String::from_sql(bytes)?)?)
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        DateTime, OrganizationUuid, PlanLevel, UnsubscribeScope, UsageAlert, UserUuid,
    };
    use bencher_token::{DEFAULT_SECRET_KEY, TokenKey};
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SqliteConnection,
        connection::SimpleConnection as _,
    };
    use pretty_assertions::assert_eq;

    use super::{
        BareMetalFacts, InsertUsageAlert, Mark, OrganizationId, Period, QueuedEmail, Recorded,
        UsageAlertEmail, UsageAlertFacts, UsageAlertKind, UsageFacts, UserId, recipients,
    };
    use crate::{
        context::FmtBody as _, macros::sql::last_insert_rowid, schema, test_util::setup_test_db,
    };

    fn organization(conn: &mut SqliteConnection, slug: &str) -> OrganizationId {
        diesel::insert_into(schema::organization::table)
            .values((
                schema::organization::uuid.eq(OrganizationUuid::new()),
                schema::organization::name.eq(slug),
                schema::organization::slug.eq(slug),
                schema::organization::created.eq(DateTime::TEST),
                schema::organization::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap()
    }

    /// A user with a verified email who leads each of `organizations`.
    fn leader(conn: &mut SqliteConnection, slug: &str, organizations: &[OrganizationId]) -> UserId {
        diesel::insert_into(schema::user::table)
            .values((
                schema::user::uuid.eq(UserUuid::new()),
                schema::user::name.eq(slug),
                schema::user::slug.eq(slug),
                schema::user::email.eq(format!("{slug}@example.com")),
                schema::user::email_verified.eq(DateTime::TEST),
                schema::user::time_zone.eq("UTC"),
                schema::user::digest.eq(0),
                schema::user::digest_hour.eq(9),
                schema::user::digest_through.eq(DateTime::TEST),
                schema::user::usage_alert.eq(UsageAlert::Immediate),
                schema::user::admin.eq(false),
                schema::user::locked.eq(false),
                schema::user::created.eq(DateTime::TEST),
                schema::user::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        let user_id = diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap();
        for organization_id in organizations {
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
        user_id
    }

    fn recipient_ids(conn: &mut SqliteConnection, organization_id: OrganizationId) -> Vec<UserId> {
        recipients(organization_id)
            .select(schema::user::id)
            .order(schema::user::id)
            .load(conn)
            .unwrap()
    }

    // A Leader whose email is assumed gets them too.
    // Kills: an email to a user who is locked, has usage alerts off, has no verified email, holds
    // another role or a role in another organization, or leads an organization that is deleted.
    #[test]
    fn the_recipients_are_the_leaders_with_usage_alerts_on() {
        let mut conn = setup_test_db();
        let acme = organization(&mut conn, "acme");
        let other = organization(&mut conn, "other");
        let first = leader(&mut conn, "first", &[acme]);
        let second = leader(&mut conn, "second", &[acme, other]);
        let locked = leader(&mut conn, "locked", &[acme]);
        let off = leader(&mut conn, "off", &[acme]);
        let unverified = leader(&mut conn, "unverified", &[acme]);
        let member = leader(&mut conn, "member", &[acme]);
        let outsider = leader(&mut conn, "outsider", &[other]);
        let user = |id: UserId| schema::user::table.filter(schema::user::id.eq(id));
        diesel::update(user(first))
            .set(schema::user::email_verified.eq(0i64))
            .execute(&mut conn)
            .unwrap();
        diesel::update(user(locked))
            .set(schema::user::locked.eq(true))
            .execute(&mut conn)
            .unwrap();
        diesel::update(user(off))
            .set(schema::user::usage_alert.eq(UsageAlert::Never))
            .execute(&mut conn)
            .unwrap();
        diesel::update(user(unverified))
            .set(schema::user::email_verified.eq(None::<DateTime>))
            .execute(&mut conn)
            .unwrap();
        diesel::update(
            schema::organization_role::table.filter(schema::organization_role::user_id.eq(member)),
        )
        .set(schema::organization_role::role.eq("member"))
        .execute(&mut conn)
        .unwrap();

        assert_eq!(recipient_ids(&mut conn, acme), [first, second]);
        assert_eq!(recipient_ids(&mut conn, other), [second, outsider]);

        diesel::update(schema::organization::table.filter(schema::organization::id.eq(acme)))
            .set(schema::organization::deleted.eq(DateTime::TEST))
            .execute(&mut conn)
            .unwrap();
        assert_eq!(recipient_ids(&mut conn, acme), []);
        assert_eq!(recipient_ids(&mut conn, other), [second, outsider]);
    }

    fn facts() -> UsageAlertFacts {
        UsageAlertFacts {
            level: PlanLevel::Pro,
            trial: false,
            cancel_at_period_end: true,
            usage: UsageFacts::BareMetal(BareMetalFacts {
                used: 10_001,
                amount: 10_000,
            }),
        }
    }

    fn at(seconds: i64) -> DateTime {
        DateTime::try_from(seconds).unwrap()
    }

    fn insert(
        conn: &mut SqliteConnection,
        organization_id: OrganizationId,
        kind: UsageAlertKind,
        period_start: i64,
        mark: u32,
    ) -> diesel::QueryResult<()> {
        InsertUsageAlert {
            organization_id,
            kind,
            period_start: at(period_start),
            period_end: at(period_start + 100),
            mark: Mark::from(mark),
            facts: facts(),
            created: at(period_start + 1),
        }
        .insert(conn)
    }

    // The same email reads each Leader's own dates, and its link and header turn usage alerts off for
    // that Leader and nothing else.
    // Kills: dates in UTC, the digest's token, and an email for a user who no longer gets one.
    #[test]
    fn an_email_is_its_readers_own() {
        // 2026-12-03T04:00:00Z to 2027-01-03T04:00:00Z.
        const START: i64 = 1_796_270_400;
        const END: i64 = 1_798_948_800;
        let mut conn = setup_test_db();
        let acme = organization(&mut conn, "acme");
        let leaders = [("ada", "UTC"), ("grace", "America/New_York")].map(|(slug, zone)| {
            let id = leader(&mut conn, slug, &[acme]);
            diesel::update(schema::user::table.filter(schema::user::id.eq(id)))
                .set(schema::user::time_zone.eq(zone))
                .execute(&mut conn)
                .unwrap();
            id
        });
        InsertUsageAlert {
            organization_id: acme,
            kind: UsageAlertKind::BareMetal,
            period_start: at(START),
            period_end: at(END),
            mark: Mark::from(10_000),
            facts: facts(),
            created: DateTime::TEST,
        }
        .insert(&mut conn)
        .unwrap();
        let console_url = "https://bencher.example".parse().unwrap();
        let token_key =
            TokenKey::new("https://bencher.example/".to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let queued = QueuedEmail::all(&mut conn).unwrap();
        for ((queued, id), dates) in queued
            .iter()
            .zip(leaders)
            .zip(["Dec 3 to Jan 3", "Dec 2 to Jan 2"])
        {
            let email = UsageAlertEmail::read(&mut conn, *queued).unwrap().unwrap();
            let user = email.user.clone();
            assert_eq!(user.id, id);
            let message = email
                .message(&console_url, &token_key, DateTime::TEST)
                .unwrap();
            assert_eq!(message.to_email, user.email.to_string());
            assert_eq!(
                message.subject.as_deref(),
                Some("acme has used $100 of bare metal")
            );
            let text = message.body.unwrap().text();
            assert!(text.contains(&format!(" period {dates}.")), "{text}");
            let header = message.list_unsubscribe.unwrap();
            let token = header.query().unwrap().strip_prefix("token=").unwrap();
            assert!(text.contains(&format!("#token={token}\n")), "{text}");
            let claims = token_key
                .validate_unsubscribe(&token.parse().unwrap(), DateTime::TEST)
                .unwrap();
            assert_eq!(
                (claims.sub, claims.scope),
                (user.uuid, UnsubscribeScope::UsageAlert)
            );

            diesel::update(schema::user::table.filter(schema::user::id.eq(id)))
                .set(schema::user::usage_alert.eq(UsageAlert::Never))
                .execute(&mut conn)
                .unwrap();
            assert!(UsageAlertEmail::read(&mut conn, *queued).unwrap().is_none());
        }
    }

    // Kills: a mark that hides a lower one of another organization, kind of usage, or billing period,
    // or an alert of theirs that is counted, and a lowest or latest mark taken for the highest.
    #[test]
    fn what_is_recorded_is_the_periods_own() {
        let mut conn = setup_test_db();
        let acme = organization(&mut conn, "acme");
        let other = organization(&mut conn, "other");
        for (organization_id, kind, start, mark) in [
            (acme, UsageAlertKind::Series, 1_000, 250),
            (acme, UsageAlertKind::Series, 1_000, 200),
            (acme, UsageAlertKind::Series, 2_000, 300),
            (acme, UsageAlertKind::BareMetal, 1_000, 8_000),
            (other, UsageAlertKind::Series, 1_000, 400),
        ] {
            insert(&mut conn, organization_id, kind, start, mark).unwrap();
        }
        for (organization_id, kind, start, highest, alerts) in [
            (acme, UsageAlertKind::Series, 1_000, Some(250), 2),
            (acme, UsageAlertKind::Series, 2_000, Some(300), 1),
            (acme, UsageAlertKind::Series, 3_000, None, 0),
            (acme, UsageAlertKind::BareMetal, 1_000, Some(8_000), 1),
            (acme, UsageAlertKind::BareMetal, 2_000, None, 0),
            (other, UsageAlertKind::Series, 1_000, Some(400), 1),
        ] {
            let period = Period {
                organization_id,
                start: at(start),
                end: at(start + 100),
            };
            assert_eq!(
                period.recorded(&mut conn, kind).unwrap(),
                Recorded {
                    highest: highest.map(Mark::from),
                    alerts,
                }
            );
        }
        // A mark is recorded once.
        insert(&mut conn, acme, UsageAlertKind::Series, 1_000, 250).unwrap_err();
    }

    /// Each alert's organization, and each email's user.
    fn rows(conn: &mut SqliteConnection) -> (Vec<OrganizationId>, Vec<UserId>) {
        (
            schema::usage_alert::table
                .order(schema::usage_alert::id)
                .select(schema::usage_alert::organization_id)
                .load(conn)
                .unwrap(),
            schema::usage_alert_email::table
                .order(schema::usage_alert_email::id)
                .select(schema::usage_alert_email::user_id)
                .load(conn)
                .unwrap(),
        )
    }

    // Kills: an alert that reads back other than it was, an alert left out for want of a recipient,
    // an email that outlives its alert or its user, an alert that goes with a user, and an email's id
    // given again.
    #[test]
    fn an_alert_goes_with_its_organization_and_an_email_with_its_user() {
        let mut conn = setup_test_db();
        conn.batch_execute("PRAGMA foreign_keys = ON").unwrap();
        let acme = organization(&mut conn, "acme");
        let other = organization(&mut conn, "other");
        let empty = organization(&mut conn, "empty");
        let first = leader(&mut conn, "first", &[acme, other]);
        let second = leader(&mut conn, "second", &[acme]);
        for organization_id in [acme, other, empty] {
            insert(
                &mut conn,
                organization_id,
                UsageAlertKind::BareMetal,
                1_000,
                10_000,
            )
            .unwrap();
        }
        assert_eq!(
            rows(&mut conn),
            (vec![acme, other, empty], vec![first, second, first])
        );
        let stored: Vec<UsageAlertFacts> = schema::usage_alert::table
            .select(schema::usage_alert::facts)
            .load(&mut conn)
            .unwrap();
        assert_eq!(stored, [facts(), facts(), facts()]);

        diesel::delete(schema::organization::table.filter(schema::organization::id.eq(other)))
            .execute(&mut conn)
            .unwrap();
        assert_eq!(rows(&mut conn), (vec![acme, empty], vec![first, second]));
        diesel::delete(
            schema::organization_role::table.filter(schema::organization_role::user_id.eq(first)),
        )
        .execute(&mut conn)
        .unwrap();
        diesel::delete(schema::user::table.filter(schema::user::id.eq(first)))
            .execute(&mut conn)
            .unwrap();
        assert_eq!(rows(&mut conn), (vec![acme, empty], vec![second]));

        insert(&mut conn, acme, UsageAlertKind::BareMetal, 2_000, 10_000).unwrap();
        let ids: Vec<i32> = schema::usage_alert_email::table
            .order(schema::usage_alert_email::id)
            .select(schema::usage_alert_email::id)
            .load(&mut conn)
            .unwrap();
        assert_eq!(ids, [2, 4], "the deleted email had id 3");
    }
}
