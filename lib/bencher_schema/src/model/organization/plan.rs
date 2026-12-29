#![cfg(feature = "plus")]

use std::{pin::Pin, time::Duration};

use bencher_billing::{
    Biller, BillingError, HeldLicense, LicenseTerm, LicensedPlan, MeteredPlanBilling,
    PlanId as SubscriptionPlanId,
};
use bencher_json::{
    BareMetalAmount, DateTime, JsonBareMetalAlert, JsonPlan, Jwt, LicensedPlanId, MeteredPlanId,
    PlanLevel, PlanStatus, Priority, organization::plan::JsonReportLicense, project::Visibility,
};
use bencher_license::{LicenseClaims, LicenseError, Licensor};
use diesel::{
    BelongingToDsl as _, ExpressionMethods as _, OptionalExtension as _, QueryDsl as _,
    RunQueryDsl as _,
};
use dropshot::HttpError;
use slog::Logger;

use crate::{
    ApiContext, actor_conn, auth_conn,
    context::{DbConnection, RateLimitingError},
    error::{
        BencherResource, ErrorCode, api_error, issue_error, resource_conflict_err,
        resource_not_found_error, resource_write_err, service_unavailable_error, touched,
    },
    model::{
        organization::{
            OrganizationId, QueryOrganization, bare_metal_alert::BareMetalAlert,
            license::OrganizationLicense,
        },
        project::QueryProject,
        user::{actor::ApiActor, auth::AuthUser},
    },
    schema::{self, plan as plan_table},
    write_transaction,
};

crate::macros::typed_id::typed_id!(PlanId);

#[derive(
    Debug, Clone, diesel::Queryable, diesel::Identifiable, diesel::Associations, diesel::Selectable,
)]
#[diesel(table_name = plan_table)]
#[diesel(belongs_to(QueryOrganization, foreign_key = organization_id))]
pub struct QueryPlan {
    pub id: PlanId,
    pub organization_id: OrganizationId,
    pub metered_plan: Option<MeteredPlanId>,
    pub licensed_plan: Option<LicensedPlanId>,
    pub license: Option<Jwt>,
    pub bare_metal_alert: BareMetalAlert,
    pub bare_metal_alert_amount: Option<BareMetalAmount>,
    pub created: DateTime,
    pub modified: DateTime,
}

impl QueryPlan {
    /// The subscription that pays for the plan.
    pub fn subscription(&self) -> Option<SubscriptionPlanId> {
        self.metered_plan
            .clone()
            .map(SubscriptionPlanId::from)
            .or_else(|| self.licensed_plan.clone().map(SubscriptionPlanId::from))
    }

    /// The plan of the organization, if it has one.
    pub fn of_organization(
        conn: &mut DbConnection,
        organization_id: OrganizationId,
    ) -> diesel::QueryResult<Option<Self>> {
        schema::plan::table
            .filter(schema::plan::organization_id.eq(organization_id))
            .first(conn)
            .optional()
    }

    /// The level and the status of the subscription as Stripe has it now, unless it has ended.
    pub async fn live(
        &self,
        biller: &Biller,
    ) -> Result<Option<(PlanLevel, PlanStatus)>, BillingError> {
        let Some(subscription) = self.subscription() else {
            return Ok(None);
        };
        let subscription = biller.plan_level_status(subscription).await?;
        Ok(subscription.filter(|(_, status)| subscription_is_live(Some(*status))))
    }

    pub async fn to_metered_plan(&self, biller: &Biller) -> Result<Option<JsonPlan>, HttpError> {
        let Some(metered_plan_id) = &self.metered_plan else {
            return Ok(None);
        };

        let json_plan = biller
            .get_metered_plan(metered_plan_id)
            .await
            .map_err(|e| self.billing_error(&e))?;
        let alert = self
            .bare_metal_alert
            .into_json(self.bare_metal_alert_amount)
            .map_err(|e| {
                issue_error(
                    "Failed to read bare metal alert for plan",
                    &format!("Failed to read bare metal alert for plan ({}).", self.id),
                    e,
                )
            })?;
        Ok(Some(json_plan.with_bare_metal_alert(alert)))
    }

    /// The plan as not found, for a request to Stripe about it that failed with `error`.
    pub fn billing_error(&self, error: &BillingError) -> HttpError {
        let http_error = resource_not_found_error(
            BencherResource::Plan,
            self.id,
            "The billing provider could not read or change its subscription",
        );
        with_billing_cause(http_error, error)
    }

    /// Set the plan's bare metal alert. A plan deleted since it was read is `NotFound`.
    pub fn update_bare_metal_alert(
        &self,
        conn: &mut DbConnection,
        alert: JsonBareMetalAlert,
        now: DateTime,
    ) -> diesel::QueryResult<usize> {
        let (alert, amount) = BareMetalAlert::columns(alert);
        diesel::update(schema::plan::table.filter(schema::plan::id.eq(self.id)))
            .set((
                schema::plan::bare_metal_alert.eq(alert),
                schema::plan::bare_metal_alert_amount.eq(amount),
                schema::plan::modified.eq(now),
            ))
            .execute(conn)
            .and_then(touched)
    }

    /// The licensed plan, with the license that Bencher Cloud keeps for its Self-Hosted
    /// organization to copy, expired or not. When the subscription is active and pays for a
    /// later term than the license's, or for another count, a new license is signed and stored
    /// in its place first.
    ///
    /// A staff error in Stripe or a change of Bencher Cloud's signing key never fails the read.
    /// When an active subscription cannot pay for a new license, the license held stays and the
    /// read logs why. A new license that does not verify, as when the private key does not match
    /// the public key, is never stored, and the read logs why. A license that no longer verifies
    /// is signed again by the same rule, and one that is not signed again is left out of the
    /// plan, with a log line.
    pub async fn to_licensed_plan(
        &self,
        log: &Logger,
        context: &ApiContext,
        biller: &Biller,
    ) -> Result<Option<JsonPlan>, HttpError> {
        let Some(licensed_plan_id) = &self.licensed_plan else {
            return Ok(None);
        };

        let licensed_plan = biller
            .get_licensed_plan(licensed_plan_id)
            .await
            .map_err(|e| self.billing_error(&e))?;

        let Some(held) = self.license.clone() else {
            return Err(issue_error(
                "Failed to find license for licensed plan",
                &format!(
                    "Failed to find license for plan ({self:?}) even though licensed plan exists."
                ),
                "Failed to find license for licensed plan",
            ));
        };
        let licensor = &context.licensor;
        let (held_claims, verified) = match licensor.read(&held) {
            Ok(claims) => (claims, true),
            Err(error) => {
                self.report(log, "The license held does not verify", &error);
                // Bencher Cloud wrote the license itself, so its claims still name the
                // Self-Hosted organization and the term it was signed for.
                match LicenseClaims::read_unverified(&held) {
                    Ok(claims) => (claims, false),
                    Err(error) => {
                        self.report(log, "The license held cannot be read", &error);
                        return Ok(Some(licensed_plan.plan));
                    },
                }
            },
        };
        let held_license = if verified {
            HeldLicense::Verified(&held_claims)
        } else {
            HeldLicense::Unverified(&held_claims)
        };

        let renewed = match licensed_plan.renewal(held_license) {
            Ok(Some(term)) => {
                let renewed = term
                    .sign(licensor, held_claims.organization())
                    .map_err(|e| {
                        self.license_error("Failed to sign license for licensed plan", e)
                    })?;
                match licensor.read(&renewed) {
                    Ok(_) => Some(self.store_renewal(context, renewed, term).await?),
                    Err(error) => {
                        self.report(
                            log,
                            "The new license does not verify, so Bencher Cloud stored none",
                            &error,
                        );
                        None
                    },
                }
            },
            Ok(None) => None,
            Err(error) => {
                let what = if verified {
                    "Bencher Cloud kept the license held and signed no new license"
                } else {
                    "Bencher Cloud signed no new license, and the plan shows none"
                };
                self.report(log, what, &error);
                None
            },
        };

        let LicensedPlan { mut plan, .. } = licensed_plan;
        plan.license = renewed
            .or_else(|| verified.then_some(held))
            .map(|license| licensor.into_json(license))
            .transpose()
            .map_err(|e| self.license_error("Failed to read license for licensed plan", e))?;
        Ok(Some(plan))
    }

    /// Store `renewed`, the license signed for `term`, in place of the license the plan holds,
    /// and return the license the plan holds after. The held license is read again under the
    /// write lock, so of two reads that renew at once, one stores its license and the other
    /// returns it, and a license for an earlier term never lands over a later one.
    async fn store_renewal(
        &self,
        context: &ApiContext,
        renewed: Jwt,
        term: LicenseTerm,
    ) -> Result<Jwt, HttpError> {
        let now = context.clock.now();
        let plan_query = schema::plan::table.filter(schema::plan::id.eq(self.id));
        write_transaction!(context, |conn| {
            let held: Option<Jwt> = plan_query.select(schema::plan::license).first(conn)?;
            if let Some(held) = held
                && context
                    .licensor
                    .read(&held)
                    .is_ok_and(|claims| !claims.replaced_by(term.series, term.term_end))
            {
                return Ok(held);
            }
            diesel::update(plan_query)
                .set((
                    schema::plan::license.eq(&renewed),
                    schema::plan::modified.eq(now),
                ))
                .execute(conn)?;
            diesel::QueryResult::Ok(renewed)
        })
        .map_err(resource_write_err!(Plan, self))
    }

    fn license_error(&self, title: &str, error: LicenseError) -> HttpError {
        issue_error(title, &format!("{title} for plan ({self:?})."), error)
    }

    /// Log `error`, which a read of this licensed plan works around, for staff.
    fn report<E>(&self, log: &Logger, what: &str, error: &E)
    where
        E: std::error::Error + 'static,
    {
        let id = self.licensed_plan.as_ref().map(AsRef::<str>::as_ref);
        slog::error!(log, "{what} for licensed plan ({id:?}): {error}");
        #[cfg(feature = "sentry")]
        sentry::capture_error(error);
    }

    pub async fn get_active_metered_plan(
        context: &ApiContext,
        biller: Option<&Biller>,
        api_actor: &ApiActor,
        query_organization: &QueryOrganization,
    ) -> Result<Option<MeteredPlanBilling>, HttpError> {
        let Some(biller) = biller else {
            return Ok(None);
        };

        let Ok(query_plan) =
            Self::belonging_to(&query_organization).first::<Self>(actor_conn!(context, api_actor))
        else {
            return Ok(None);
        };

        let Some(metered_plan_id) = query_plan.metered_plan.clone() else {
            return Ok(None);
        };

        let billing = biller
            .get_metered_plan_billing(&metered_plan_id)
            .await
            .map_err(|e| {
                let http_error = api_error(
                    ErrorCode::SubscriptionNotFound,
                    "The billing provider could not read the organization's subscription",
                );
                with_billing_cause(http_error, &e)
            })?;

        // A canceled/lapsed (inactive) subscription gracefully downgrades to
        // Free: return `None` so the caller falls through to the public/no-plan
        // logic instead of hard-erroring.
        Ok(billing.status.is_active().then_some(billing))
    }
}

/// The answer `http_error` to a request that failed on `error`, whose cause only the log and Sentry
/// get.
pub fn with_billing_cause(mut http_error: HttpError, error: &BillingError) -> HttpError {
    let cause = error.cause();
    #[cfg(feature = "sentry")]
    sentry::capture_error(cause);
    http_error.internal_message = format!("{}: {cause}", http_error.internal_message);
    http_error
}

/// The error for a request that needs a plan's subscription or checkout as Stripe has it now, which
/// failed with `error`.
pub fn billing_unavailable(error: &BillingError) -> HttpError {
    let http_error = service_unavailable_error(
        ErrorCode::BillingUnavailable,
        "The billing provider could not read or change what pays for the plan",
    );
    with_billing_cause(http_error, error)
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = plan_table)]
pub struct InsertPlan {
    pub organization_id: OrganizationId,
    pub metered_plan: Option<MeteredPlanId>,
    pub licensed_plan: Option<LicensedPlanId>,
    pub license: Option<Jwt>,
    pub bare_metal_alert: BareMetalAlert,
    pub bare_metal_alert_amount: Option<BareMetalAmount>,
    pub created: DateTime,
    pub modified: DateTime,
}

impl InsertPlan {
    /// The plan row for a Self-Hosted deal: its subscription, and the license that Bencher
    /// Cloud signed for it. The organization that buys it holds no license of its own.
    pub fn licensed_plan(
        conn: &mut DbConnection,
        licensed_plan_id: LicensedPlanId,
        license: Jwt,
        query_organization: &QueryOrganization,
        now: DateTime,
    ) -> Result<Self, HttpError> {
        let insert_plan = Self {
            organization_id: query_organization.id,
            metered_plan: None,
            licensed_plan: Some(licensed_plan_id),
            license: Some(license),
            bare_metal_alert: BareMetalAlert::Tier,
            bare_metal_alert_amount: None,
            created: now,
            modified: now,
        };

        diesel::insert_into(schema::plan::table)
            .values(&insert_plan)
            .execute(conn)
            .map_err(resource_conflict_err!(Plan, insert_plan))?;

        Ok(insert_plan)
    }

    pub fn metered_plan(
        conn: &mut DbConnection,
        metered_plan_id: MeteredPlanId,
        query_organization: &QueryOrganization,
    ) -> Result<Self, HttpError> {
        let timestamp = DateTime::now();
        let insert_plan = Self {
            organization_id: query_organization.id,
            metered_plan: Some(metered_plan_id),
            licensed_plan: None,
            license: None,
            bare_metal_alert: BareMetalAlert::Tier,
            bare_metal_alert_amount: None,
            created: timestamp,
            modified: timestamp,
        };

        diesel::insert_into(schema::plan::table)
            .values(&insert_plan)
            .execute(conn)
            .map_err(resource_conflict_err!(Plan, insert_plan))?;

        Ok(insert_plan)
    }
}

pub enum PlanKind {
    /// An active metered (Stripe) subscription.
    Metered(MeteredPlanBilling),
    /// A valid Self-Hosted license, which is Enterprise.
    Licensed(OrganizationLicense),
    None,
}

#[derive(Debug, thiserror::Error)]
pub enum PlanKindError {
    #[error("No plan (subscription or license) found for organization ({uuid}) with private project", uuid = organization.uuid)]
    NoPlan { organization: QueryOrganization },
    #[error("The Bencher Plus Enterprise license for organization ({uuid}) is not valid, so it has no plan for a private project: {error}", uuid = organization.uuid)]
    InvalidLicense {
        organization: QueryOrganization,
        error: LicenseError,
    },
}

impl PlanKind {
    pub fn is_paid(&self) -> bool {
        match self {
            Self::Metered(_) | Self::Licensed(_) => true,
            Self::None => false,
        }
    }

    pub fn priority(&self, is_claimed: bool) -> Priority {
        if !is_claimed {
            return Priority::Unclaimed;
        }
        if self.is_paid() {
            Priority::Plus
        } else {
            Priority::Free
        }
    }

    async fn new(
        context: &ApiContext,
        biller: Option<&Biller>,
        licensor: &Licensor,
        api_actor: &ApiActor,
        query_organization: &QueryOrganization,
        visibility: Visibility,
    ) -> Result<Self, HttpError> {
        if let Some(metered_plan) =
            QueryPlan::get_active_metered_plan(context, biller, api_actor, query_organization)
                .await?
        {
            return Ok(Self::Metered(metered_plan));
        }

        let license = OrganizationLicense::get(licensor, query_organization, context.clock.now());
        if let Ok(Some(license)) = license {
            Ok(Self::Licensed(license))
        } else if visibility.is_public() {
            // A license that is not valid reads as none, so it never blocks a public project.
            Ok(Self::None)
        } else {
            let organization = query_organization.clone();
            Err(api_error(
                ErrorCode::LicenseInvalid,
                match license {
                    Err(error) => PlanKindError::InvalidLicense {
                        organization,
                        error,
                    },
                    Ok(_) => PlanKindError::NoPlan { organization },
                },
            ))
        }
    }

    async fn check_claimable_limit(
        context: &ApiContext,
        api_actor: &ApiActor,
        query_organization: &QueryOrganization,
    ) -> Result<(), HttpError> {
        let is_claimed = query_organization.is_claimed(actor_conn!(context, api_actor))?;
        let window_usage = query_organization.window_usage(context, api_actor).await?;
        context.rate_limiting.check_claimable_limit(
            is_claimed,
            window_usage,
            |rate_limit| RateLimitingError::UnclaimedOrganization {
                organization: query_organization.clone(),
                rate_limit,
            },
            |rate_limit| RateLimitingError::ClaimedOrganization {
                organization: query_organization.clone(),
                rate_limit,
            },
        )
    }

    async fn check_plus_limit(
        context: &ApiContext,
        api_actor: &ApiActor,
        query_organization: &QueryOrganization,
    ) -> Result<(), HttpError> {
        let window_usage = query_organization.window_usage(context, api_actor).await?;
        context
            .rate_limiting
            .check_plus_limit(window_usage, |rate_limit| RateLimitingError::Organization {
                organization: query_organization.clone(),
                resource: BencherResource::Metric,
                rate_limit,
            })
    }

    /// The plan for a new report or run, held to its organization's daily metrics limit.
    pub async fn new_for_project(
        context: &ApiContext,
        biller: Option<&Biller>,
        licensor: &Licensor,
        project: &QueryProject,
        api_actor: &ApiActor,
    ) -> Result<Self, HttpError> {
        let query_organization = project.organization(actor_conn!(context, api_actor))?;
        let plan_kind = Self::new(
            context,
            biller,
            licensor,
            api_actor,
            &query_organization,
            project.visibility,
        )
        .await?;
        if plan_kind.is_paid() {
            Self::check_plus_limit(context, api_actor, &query_organization).await?;
        } else {
            Self::check_claimable_limit(context, api_actor, &query_organization).await?;
        }
        Ok(plan_kind)
    }

    /// The plan for the results of a job that has already run, which a paid plan's
    /// daily metrics limit does not refuse.
    pub async fn new_for_job_results(
        context: &ApiContext,
        project: &QueryProject,
        api_actor: &ApiActor,
    ) -> Result<Self, HttpError> {
        let query_organization = project.organization(actor_conn!(context, api_actor))?;
        let plan_kind = Self::new(
            context,
            context.biller.as_ref(),
            &context.licensor,
            api_actor,
            &query_organization,
            project.visibility,
        )
        .await?;
        if !plan_kind.is_paid() {
            Self::check_claimable_limit(context, api_actor, &query_organization).await?;
        }
        Ok(plan_kind)
    }

    pub async fn check_for_organization(
        context: &ApiContext,
        biller: Option<&Biller>,
        licensor: &Licensor,
        auth_user: &AuthUser,
        query_organization: &QueryOrganization,
        visibility: Visibility,
    ) -> Result<(), HttpError> {
        // Check if the project is public to skip having to call the billing backend
        if visibility.is_public() {
            return Ok(());
        }
        Self::new(
            context,
            biller,
            licensor,
            &auth_user.clone().into(),
            query_organization,
            visibility,
        )
        .await?;
        Ok(())
    }

    pub async fn check_for_project(
        context: &ApiContext,
        biller: Option<&Biller>,
        licensor: &Licensor,
        auth_user: AuthUser,
        query_project: &QueryProject,
        visibility: Visibility,
    ) -> Result<(), HttpError> {
        // Check if the project is public to skip having to call the billing backend
        if visibility.is_public() {
            return Ok(());
        }
        let query_organization = query_project.organization(auth_conn!(context))?;
        Self::new(
            context,
            biller,
            licensor,
            &auth_user.into(),
            &query_organization,
            visibility,
        )
        .await?;
        Ok(())
    }

    /// After a report to an organization with a license: count its active Benchmark Series,
    /// raise the peak of the license's term, and return what the report response says about the
    /// license.
    /// A license never refuses a report here, and every other plan says nothing.
    pub async fn license_after_report(
        &self,
        log: &Logger,
        context: &ApiContext,
        organization_id: OrganizationId,
    ) -> Option<JsonReportLicense> {
        match self {
            Self::Licensed(license) => license.after_report(log, context, organization_id).await,
            Self::Metered(_) | Self::None => None,
        }
    }
}

/// How long the calls to Stripe of 1 step of a request may take, all together.
const STRIPE_TIMEOUT: Duration = Duration::from_secs(10);

/// The answer of Stripe, unless it takes too long.
///
/// The type of the answer's future is erased here: it holds Stripe's own types, which nest too deep
/// for the compiler to look through them again in each caller.
pub fn in_time<'a, F, T>(answer: F) -> impl Future<Output = Result<T, HttpError>> + Send
where
    F: Future<Output = Result<T, HttpError>> + Send + 'a,
    T: 'a,
{
    let answer: Pin<Box<dyn Future<Output = Result<T, HttpError>> + Send + 'a>> = Box::pin(answer);
    async move {
        tokio::time::timeout(STRIPE_TIMEOUT, answer)
            .await
            .map_err(|elapsed| service_unavailable_error(ErrorCode::BillingUnavailable, elapsed))?
    }
}

/// Whether a subscription is still live in Stripe, given its status (`None` when Stripe
/// reports it gone via a 404).
///
/// Live means active, trialing, or in a recoverable dunning state (`past_due` / `unpaid` /
/// `incomplete` / `paused`): the subscription still exists in Stripe. Not live means gone
/// (404) or *terminal* (canceled / incomplete-expired). Matched exhaustively so a new
/// `PlanStatus` forces a decision here.
///
/// This answers the single question behind three separate decisions: plan creation blocks on
/// a live subscription (otherwise it prunes the stale row so the org can re-subscribe),
/// plan deletion cancels a live subscription (otherwise it skips, since canceling a
/// gone/terminal one would 404), and a setup offers a plan to an organization without one.
pub fn subscription_is_live(status: Option<PlanStatus>) -> bool {
    match status {
        None | Some(PlanStatus::Canceled | PlanStatus::IncompleteExpired) => false,
        Some(
            PlanStatus::Active
            | PlanStatus::Trialing
            | PlanStatus::PastDue
            | PlanStatus::Unpaid
            | PlanStatus::Incomplete
            | PlanStatus::Paused,
        ) => true,
    }
}

/// Whether a Bencher Cloud plan at `level` in `status` makes its organization Enterprise: an
/// Enterprise plan that is active or in its trial.
pub fn is_enterprise_plan(level: PlanLevel, status: PlanStatus) -> bool {
    level == PlanLevel::Enterprise && status.is_active()
}

#[cfg(feature = "otel")]
impl From<&PlanKind> for bencher_otel::PlanKind {
    fn from(plan_kind: &PlanKind) -> Self {
        match plan_kind {
            PlanKind::Metered(_) => Self::Metered,
            PlanKind::Licensed(_) => Self::Licensed,
            PlanKind::None => Self::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{PlanLevel, PlanStatus};
    use diesel::{
        RunQueryDsl as _,
        connection::SimpleConnection as _,
        result::{DatabaseErrorKind, Error},
    };
    use diesel_migrations::MigrationHarness as _;

    use super::{PlanKind, is_enterprise_plan, subscription_is_live};
    use crate::{
        model::organization::license::OrganizationLicense, run_migrations, test_util::setup_test_db,
    };

    const BARE_METAL_ALERT_MIGRATION: &str = "20261225140000";
    /// Every plan column, in order, before the bare metal alert migration.
    const PLAN_COLUMNS: &str =
        "id, organization_id, metered_plan, licensed_plan, license, created, modified";
    /// Every plan column, in order, after it.
    const PLAN_COLUMNS_NOW: &str = "id, organization_id, metered_plan, licensed_plan, license, \
        bare_metal_alert, bare_metal_alert_amount, created, modified";

    #[derive(diesel::QueryableByName)]
    struct Text {
        #[diesel(sql_type = diesel::sql_types::Text)]
        text: String,
    }

    // Fails if the migration loses or changes a plan, a constraint, or a unique column, or starts a
    // plan at anything but the tier price; if down leaves a plan other than it was; if up again
    // keeps an alert; or if a server from before the migration, which names no alert, cannot insert a
    // metered or a licensed plan, or inserts one at anything but the tier price.
    #[test]
    fn bare_metal_alert_migration_keeps_every_plan() {
        let mut conn = setup_test_db();
        revert_bare_metal_alert(&mut conn);
        conn.batch_execute(
            "WITH RECURSIVE seq (id) AS (SELECT 1 UNION ALL SELECT id + 1 FROM seq WHERE id < 64)
            INSERT INTO organization (id, uuid, name, slug, created, modified)
            SELECT id, 'uuid-' || id, 'Org ' || id, 'org-' || id, 1700000000, 1700000000 FROM seq;
            INSERT INTO plan (id, organization_id, metered_plan, licensed_plan, license, created,
                modified)
            SELECT 100 + id, id, iif(id % 3 = 0, NULL, 'sub_' || id),
                iif(id % 3 = 0, 'sub_' || id, NULL), iif(id % 3 = 0, 'license_' || id, NULL),
                1700000000 + id, 1700001000 + id
            FROM organization WHERE id % 7 <> 0;",
        )
        .unwrap();
        assert_eq!(plan_columns(&mut conn), PLAN_COLUMNS);
        let uniques = unique_columns(&mut conn);
        let plans = plan_rows(&mut conn);

        for _ in 0..2 {
            // The path the server takes at startup.
            run_migrations(&mut conn).unwrap();
            assert_eq!(plan_columns(&mut conn), PLAN_COLUMNS_NOW);
            assert_eq!(unique_columns(&mut conn), uniques);
            assert_eq!(plan_rows(&mut conn), plans);
            assert_eq!(
                text(
                    &mut conn,
                    "SELECT group_concat(DISTINCT bare_metal_alert) || ', ' ||
                        COUNT(bare_metal_alert_amount) AS text FROM plan"
                ),
                "0, 0",
                "the tier price, with no amount"
            );
            for refused in [
                "UPDATE plan SET metered_plan = NULL WHERE metered_plan IS NOT NULL",
                "UPDATE plan SET license = 'license' WHERE metered_plan = 'sub_1'",
                "UPDATE plan SET license = NULL WHERE licensed_plan = 'sub_3'",
            ] {
                assert_check_refuses(&mut conn, refused);
            }

            conn.batch_execute(
                "UPDATE plan SET bare_metal_alert = 1, bare_metal_alert_amount = id",
            )
            .unwrap();
            revert_bare_metal_alert(&mut conn);
            assert_eq!(plan_columns(&mut conn), PLAN_COLUMNS);
            assert_eq!(unique_columns(&mut conn), uniques);
            assert_eq!(plan_rows(&mut conn), plans);
        }

        run_migrations(&mut conn).unwrap();
        conn.batch_execute(&format!(
            "INSERT INTO plan ({PLAN_COLUMNS})
                VALUES (207, 7, 'sub_7', NULL, NULL, 1700000000, 1700000000),
                    (214, 14, NULL, 'sub_14', 'license_14', 1700000000, 1700000000)"
        ))
        .unwrap();
        assert_eq!(
            text(
                &mut conn,
                "SELECT json_group_array(json_array(id, bare_metal_alert,
                    bare_metal_alert_amount)) AS text FROM plan WHERE id > 200"
            ),
            "[[207,0,null],[214,0,null]]",
            "the tier price, with no amount"
        );
    }

    // Fails if a plan can hold an amount without its choice, the choice without an amount, an
    // amount of zero or less, or a choice the server does not know, or cannot hold each choice.
    #[test]
    fn a_plan_holds_an_amount_exactly_when_it_is_the_choice() {
        let mut conn = setup_test_db();
        conn.batch_execute(
            "INSERT INTO organization (id, uuid, name, slug, created, modified)
                VALUES (1, 'uuid', 'Org', 'org', 1700000000, 1700000000);
            INSERT INTO plan (organization_id, metered_plan, bare_metal_alert, created, modified)
                VALUES (1, 'sub', 0, 1700000000, 1700000000);",
        )
        .unwrap();
        let set = |alert: i32, amount: &str| {
            format!(
                "UPDATE plan SET bare_metal_alert = {alert}, bare_metal_alert_amount = {amount}"
            )
        };
        for (alert, amount) in [
            (0, "30000"),
            (2, "30000"),
            (1, "NULL"),
            (1, "0"),
            (1, "-1"),
            (0, "0"),
            (3, "NULL"),
            (-1, "NULL"),
        ] {
            assert_check_refuses(&mut conn, &set(alert, amount));
        }
        for (alert, amount) in [(1, "1"), (2, "NULL"), (0, "NULL")] {
            conn.batch_execute(&set(alert, amount)).unwrap();
        }
    }

    /// Foreign keys are off as in `run_migrations`, so a later migration that rebuilds a table
    /// reverts.
    fn revert_bare_metal_alert(conn: &mut diesel::SqliteConnection) {
        conn.batch_execute("PRAGMA foreign_keys = OFF").unwrap();
        loop {
            let version = conn.revert_last_migration(crate::MIGRATIONS).unwrap();
            if version.to_string() == BARE_METAL_ALERT_MIGRATION {
                break;
            }
        }
        conn.batch_execute("PRAGMA foreign_keys = ON").unwrap();
    }

    fn assert_check_refuses(conn: &mut diesel::SqliteConnection, sql: &str) {
        let error = diesel::sql_query(sql).execute(conn).unwrap_err();
        assert!(
            matches!(
                error,
                Error::DatabaseError(DatabaseErrorKind::CheckViolation, _)
            ),
            "{sql}: {error}"
        );
    }

    fn plan_columns(conn: &mut diesel::SqliteConnection) -> String {
        text(
            conn,
            "SELECT group_concat(name, ', ') AS text FROM pragma_table_info('plan')",
        )
    }

    fn unique_columns(conn: &mut diesel::SqliteConnection) -> String {
        text(
            conn,
            "SELECT group_concat(name, ', ') AS text FROM (
                SELECT indexed.name AS name
                FROM pragma_index_list('plan') AS listed
                JOIN pragma_index_info(listed.name) AS indexed
                WHERE listed.\"unique\" = 1
                ORDER BY indexed.name
            )",
        )
    }

    /// Every plan, every column from before the alert, in order.
    fn plan_rows(conn: &mut diesel::SqliteConnection) -> String {
        text(
            conn,
            &format!(
                "SELECT json_group_array(json_array({PLAN_COLUMNS})) AS text
                    FROM (SELECT * FROM plan ORDER BY id)"
            ),
        )
    }

    fn text(conn: &mut diesel::SqliteConnection, sql: &str) -> String {
        diesel::sql_query(sql)
            .get_result::<Text>(conn)
            .unwrap()
            .text
    }

    // Fails if an Enterprise plan that is neither active nor in its trial makes its organization
    // Enterprise, an active or trialing one does not, or a Pro plan ever does.
    #[test]
    fn only_a_live_enterprise_plan_is_enterprise() {
        for status in [
            PlanStatus::Active,
            PlanStatus::Trialing,
            PlanStatus::PastDue,
            PlanStatus::Unpaid,
            PlanStatus::Incomplete,
            PlanStatus::IncompleteExpired,
            PlanStatus::Canceled,
            PlanStatus::Paused,
        ] {
            let live = matches!(status, PlanStatus::Active | PlanStatus::Trialing);
            assert_eq!(
                is_enterprise_plan(PlanLevel::Enterprise, status),
                live,
                "{status:?}"
            );
            assert!(!is_enterprise_plan(PlanLevel::Pro, status), "{status:?}");
        }
    }

    // Fails if a valid license is not a paid plan, or no plan is.
    #[test]
    fn every_license_is_paid() {
        assert!(PlanKind::Licensed(OrganizationLicense::test()).is_paid());
        assert!(!PlanKind::None.is_paid());
    }

    #[test]
    fn subscription_is_live_decides() {
        // Gone in Stripe (404) or terminal: not live, so plan creation prunes the stale row
        // and plan deletion skips canceling.
        assert!(!subscription_is_live(None));
        assert!(!subscription_is_live(Some(PlanStatus::Canceled)));
        assert!(!subscription_is_live(Some(PlanStatus::IncompleteExpired)));
        // Active, trialing, or recoverable (dunning) still exists in Stripe: live, so plan
        // creation blocks (never orphan a live subscription and let the org create a
        // duplicate) and plan deletion cancels.
        for status in [
            PlanStatus::Active,
            PlanStatus::Trialing,
            PlanStatus::PastDue,
            PlanStatus::Unpaid,
            PlanStatus::Incomplete,
            PlanStatus::Paused,
        ] {
            assert!(subscription_is_live(Some(status)));
        }
    }
}
