//! The emails of usage alerts still to send, and what each says to its reader.

use bencher_json::{DateTime, OrganizationSlug, ResourceName, UnsubscribeScope};
use bencher_token::{TokenError, TokenKey};
use diesel::{ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _};
use url::Url;

use super::{UsageAlertEmailId, UsageAlertFacts, recipients};
use crate::{
    context::{Body, DbConnection, Message, UsageAlertBody, list_unsubscribe_url},
    model::{
        organization::OrganizationId,
        user::{QueryUser, UserId, digest::UNSUBSCRIBE_TTL},
    },
    schema,
};

/// How long after its alert an email is still news, in seconds: a day.
const MAX_AGE: i64 = 24 * 60 * 60;

/// An email still to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, diesel::Queryable)]
pub struct QueuedEmail {
    pub id: UsageAlertEmailId,
    /// When its alert was recorded.
    pub created: DateTime,
}

impl QueuedEmail {
    /// Every email still to send, oldest first.
    pub fn all(conn: &mut DbConnection) -> diesel::QueryResult<Vec<Self>> {
        schema::usage_alert_email::table
            .inner_join(schema::usage_alert::table)
            .order(schema::usage_alert_email::id)
            .select((schema::usage_alert_email::id, schema::usage_alert::created))
            .load(conn)
    }

    pub fn is_stale(self, now: DateTime) -> bool {
        now.timestamp().saturating_sub(self.created.timestamp()) > MAX_AGE
    }

    /// Delete the email, whose send is settled.
    pub fn delete(self, conn: &mut DbConnection) -> diesel::QueryResult<()> {
        diesel::delete(
            schema::usage_alert_email::table.filter(schema::usage_alert_email::id.eq(self.id)),
        )
        .execute(conn)
        .map(drop)
    }
}

/// An email of a usage alert, with its reader.
pub struct UsageAlertEmail {
    pub user: QueryUser,
    pub organization: ResourceName,
    pub organization_slug: OrganizationSlug,
    pub period_start: DateTime,
    pub period_end: DateTime,
    pub facts: UsageAlertFacts,
}

impl UsageAlertEmail {
    /// Read an email, or `None` when it is gone or its user no longer gets the organization's usage
    /// alerts.
    pub fn read(conn: &mut DbConnection, queued: QueuedEmail) -> diesel::QueryResult<Option<Self>> {
        let Some((
            user_id,
            organization_id,
            organization,
            organization_slug,
            period_start,
            period_end,
            facts,
        )) = schema::usage_alert_email::table
            .inner_join(schema::usage_alert::table.inner_join(schema::organization::table))
            .filter(schema::usage_alert_email::id.eq(queued.id))
            .select((
                schema::usage_alert_email::user_id,
                schema::organization::id,
                schema::organization::name,
                schema::organization::slug,
                schema::usage_alert::period_start,
                schema::usage_alert::period_end,
                schema::usage_alert::facts,
            ))
            .first::<EmailRow>(conn)
            .optional()?
        else {
            return Ok(None);
        };
        let user = recipients(organization_id)
            .filter(schema::user::id.eq(user_id))
            .select(schema::user::all_columns)
            .first::<QueryUser>(conn)
            .optional()?;
        Ok(user.map(|user| Self {
            user,
            organization,
            organization_slug,
            period_start,
            period_end,
            facts,
        }))
    }

    /// The email, with a link that turns usage alerts off for its reader.
    pub fn message(
        self,
        console_url: &Url,
        token_key: &TokenKey,
        now: DateTime,
    ) -> Result<Message, TokenError> {
        let Self {
            user,
            organization,
            organization_slug,
            period_start,
            period_end,
            facts,
        } = self;
        let token = token_key.new_unsubscribe(
            now,
            UNSUBSCRIBE_TTL,
            user.uuid,
            UnsubscribeScope::UsageAlert,
        )?;
        let period = [period_start, period_end].map(|date_time| user.time_zone.date(date_time));
        let body = UsageAlertBody::new(
            console_url,
            &organization,
            &organization_slug,
            period,
            facts,
            &token,
        );
        Ok(Message {
            to_name: None,
            to_email: user.email.to_string(),
            subject: Some(body.subject()),
            list_unsubscribe: Some(list_unsubscribe_url(console_url, &token)),
            body: Some(Body::UsageAlert(body)),
        })
    }
}

type EmailRow = (
    UserId,
    OrganizationId,
    ResourceName,
    OrganizationSlug,
    DateTime,
    DateTime,
    UsageAlertFacts,
);
