#![cfg(feature = "plus")]

use bencher_billing::{
    AttachError, Attachment, Biller, BillingError, PlanId as SubscriptionPlanId,
};
use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Patch, Post, ResponseCreated, ResponseDeleted, ResponseOk,
    SecretBody,
};
use bencher_json::{
    BENCHER_CALENDLY_URL, JsonBareMetalAlert, LicensedPlanId, MeteredPlanId, NonEmpty,
    OrganizationResourceId, PlanLevel, PlanStatus,
    organization::plan::{
        JsonNewPlan, JsonPlan, JsonPlanPortal, JsonPlanSubscription, JsonUpdatePlan,
    },
};
use bencher_rbac::organization::Permission;
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{
        BencherResource, ErrorCode, api_error, issue_error, resource_conflict_err,
        resource_conflict_error, resource_not_found_err, resource_write_err,
        service_unavailable_error, touched,
    },
    model::{
        organization::{
            QueryOrganization,
            plan::{InsertPlan, QueryPlan, with_billing_cause},
        },
        user::{
            admin::AdminUser,
            auth::{AuthUser, BearerToken},
        },
    },
    schema, write_conn,
};
use diesel::{
    BelongingToDsl as _, BoolExpressionMethods as _, ExpressionMethods as _,
    OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
};
use dropshot::{HttpError, Path, Query, RequestContext, TypedBody, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;
use slog::Logger;

#[derive(Deserialize, JsonSchema)]
pub struct OrgPlanParams {
    /// The slug or UUID for an organization.
    pub organization: OrganizationResourceId,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/organizations/{organization}/plan",
    tags = ["plan"]
}]
pub async fn org_plan_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OrgPlanParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[
        Get.into(),
        Post.into(),
        Patch.into(),
        Delete.into(),
    ]))
}

#[endpoint {
    method = GET,
    path =  "/v0/organizations/{organization}/plan",
    tags = ["plan"]
}]
pub async fn org_plan_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgPlanParams>,
) -> Result<ResponseOk<JsonPlan>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = get_one_inner(
        &rqctx.log,
        rqctx.context(),
        path_params.into_inner(),
        &auth_user,
    )
    .await?;
    Ok(Get::auth_response_ok(json))
}

async fn get_one_inner(
    log: &Logger,
    context: &ApiContext,
    path_params: OrgPlanParams,
    auth_user: &AuthUser,
) -> Result<JsonPlan, HttpError> {
    let biller = context.biller()?;

    // Get the organization
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &path_params.organization)?;
    // Check to see if user has permission to manage the organization
    context
        .rbac
        .is_allowed_organization(auth_user, Permission::Manage, &query_organization)
        .map_err(|e| api_error(ErrorCode::PermissionDenied, e))?;
    // Get the plan for the organization
    let query_plan = QueryPlan::belonging_to(&query_organization)
        .first::<QueryPlan>(auth_conn!(context))
        .map_err(resource_not_found_err!(Plan, query_organization))?;

    if let Some(json_plan) = query_plan.to_metered_plan(biller).await? {
        Ok(json_plan)
    } else if let Some(json_plan) = query_plan.to_licensed_plan(log, context, biller).await? {
        Ok(json_plan)
    } else {
        Err(issue_error(
            "Failed to find subscription for plan",
            &format!(
                "Failed to find plan (metered or licensed) for organization ({query_organization:?}) even though plan exists ({query_plan:?})."
            ),
            "Failed to find subscription for plan",
        ))
    }
}

/// Create an organization's plan
///
/// Attach a subscription to an organization: the return from a self-serve Pro checkout,
/// which needs `manage` permission for the organization and a user session (a user API key
/// or a deprecated user API token is refused), or a subscription that only a server admin
/// attaches, where a user session needs a sign-in within the last 10 minutes. A subscription
/// for a Self-Hosted deal names the Self-Hosted organization, and Bencher Cloud signs its
/// first license, which the plan keeps to copy.
#[endpoint {
    method = POST,
    path =  "/v0/organizations/{organization}/plan",
    tags = ["plan"]
}]
pub async fn org_plan_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgPlanParams>,
    body: SecretBody<JsonNewPlan>,
) -> Result<ResponseCreated<JsonPlan>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json_plan = body.into_inner();
    if matches!(json_plan, JsonNewPlan::Checkout(_)) && !auth_user.is_session() {
        return Err(api_error(
            ErrorCode::SessionRequired,
            "Only a user session can create a subscription plan.",
        ));
    }
    let json = post_inner(
        rqctx.context(),
        path_params.into_inner(),
        json_plan,
        &auth_user,
    )
    .await
    .inspect_err(|e| {
        #[cfg(feature = "sentry")]
        sentry::capture_error(e);
        #[cfg(not(feature = "sentry"))]
        let _ = e;
    })?;
    Ok(Post::auth_response_created(json))
}

/// Update an organization's metered subscription plan.
/// Schedules or clears a cancel-at-period-end for the organization's metered
/// subscription, sets its bare metal usage alert, or both.
/// Available to organization managers.
/// A cancel or a resume requires a user session:
/// a user API key or a deprecated user API token is refused.
/// An Enterprise plan ends with its contract, so its cancel and resume are refused.
#[endpoint {
    method = PATCH,
    path =  "/v0/organizations/{organization}/plan",
    tags = ["plan"]
}]
pub async fn org_plan_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgPlanParams>,
    body: TypedBody<JsonUpdatePlan>,
) -> Result<ResponseOk<JsonPlan>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json_plan = body.into_inner();
    if json_plan.cancel_at_period_end.is_some() && !auth_user.is_session() {
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OrganizationPlanUpdateBlocked);
        return Err(api_error(
            ErrorCode::SessionRequired,
            "Only a user session can cancel or resume a subscription plan.",
        ));
    }
    let json = patch_inner(
        rqctx.context(),
        path_params.into_inner(),
        json_plan,
        &auth_user,
    )
    .await?;
    Ok(Patch::auth_response_ok(json))
}

/// Update the organization's metered plan. Every check passes before anything changes, and the
/// alert, which only Bencher holds, is written once Stripe has taken the cancel or the resume.
async fn patch_inner(
    context: &ApiContext,
    path_params: OrgPlanParams,
    json_plan: JsonUpdatePlan,
    auth_user: &AuthUser,
) -> Result<JsonPlan, HttpError> {
    let biller = context.biller()?;

    // Get the organization
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &path_params.organization)?;
    // Check to see if user has permission to manage the organization
    context
        .rbac
        .is_allowed_organization(auth_user, Permission::Manage, &query_organization)
        .map_err(|e| api_error(ErrorCode::PermissionDenied, e))?;
    // Get the plan for the organization
    let query_plan = QueryPlan::belonging_to(&query_organization)
        .first::<QueryPlan>(auth_conn!(context))
        .map_err(resource_not_found_err!(Plan, query_organization))?;

    // A licensed plan is canceled immediately, so it has no period-end schedule to change, and
    // it has no bare metal to alert on.
    let Some(metered_plan_id) = query_plan.metered_plan.as_ref() else {
        return Err(api_error(
            ErrorCode::NoMeteredPlan,
            "Only a metered plan can be updated; this organization has no metered subscription",
        ));
    };
    let current = metered_plan(biller, &query_organization, &query_plan).await?;
    let JsonUpdatePlan {
        cancel_at_period_end,
        bare_metal_alert,
    } = json_plan;
    if let Some(cancel_at_period_end) = cancel_at_period_end {
        refuse_self_serve_cancel(current.level)?;
        biller
            .set_metered_cancel_at_period_end(metered_plan_id, cancel_at_period_end)
            .await
            .map_err(|e| {
                let http_error = resource_conflict_error(
                    BencherResource::Plan,
                    query_plan.id,
                    "The billing provider could not change its subscription",
                );
                with_billing_cause(http_error, &e)
            })?;
    }
    if let Some(alert) = bare_metal_alert {
        query_plan
            .update_bare_metal_alert(write_conn!(context), alert, context.clock.now())
            .map_err(resource_write_err!(Plan, query_organization))?;
    }

    let updated = if cancel_at_period_end.is_some() {
        metered_plan(biller, &query_organization, &query_plan).await?
    } else {
        current
    };
    Ok(if let Some(alert) = bare_metal_alert {
        updated.with_bare_metal_alert(alert)
    } else {
        updated
    })
}

async fn metered_plan(
    biller: &Biller,
    query_organization: &QueryOrganization,
    query_plan: &QueryPlan,
) -> Result<JsonPlan, HttpError> {
    query_plan.to_metered_plan(biller).await?.ok_or_else(|| {
        issue_error(
            "Failed to find subscription for plan update",
            &format!(
                "Failed to find metered plan for organization ({query_organization:?}) even though plan exists ({query_plan:?})."
            ),
            "Failed to find subscription for plan update",
        )
    })
}

async fn post_inner(
    context: &ApiContext,
    path_params: OrgPlanParams,
    json_plan: JsonNewPlan,
    auth_user: &AuthUser,
) -> Result<JsonPlan, HttpError> {
    // Only a server admin attaches a subscription that staff created, checked before any
    // Stripe call. A server admin's API key attaches; a browser session needs a fresh
    // sign-in.
    if matches!(json_plan, JsonNewPlan::Subscription(_)) {
        if !auth_user.is_admin(&context.rbac) {
            return Err(api_error(
                ErrorCode::NotAServerAdmin,
                "Only a server admin can attach a subscription",
            ));
        }
        auth_user.check_fresh_sign_in(context)?;
    }

    // Get the organization
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &path_params.organization)?;
    // Check to see if user has permission to manage the organization
    context
        .rbac
        .is_allowed_organization(auth_user, Permission::Manage, &query_organization)
        .map_err(|e| api_error(ErrorCode::PermissionDenied, e))?;
    if let JsonNewPlan::Subscription(JsonPlanSubscription { subscription, .. }) = &json_plan {
        refuse_attached_subscription(context, subscription).await?;
    }
    let biller = context.biller()?;
    // Block creating a plan when the organization still has an active plan; prune a
    // stale lapsed metered plan row first so the organization can subscribe again.
    prune_or_conflict_existing_plan(context, biller, &query_organization).await?;

    // The attach reads the plan and signs any license before it writes anything, and the row
    // is inserted only once that succeeds, so a subscription that does not read as a plan
    // leaves no row behind.
    let attachment = biller
        .attach(&json_plan, query_organization.uuid, &context.licensor)
        .await
        .map_err(attach_http_error)?;
    match attachment {
        Attachment::Metered(metered_plan_id, json_plan) => {
            InsertPlan::metered_plan(write_conn!(context), metered_plan_id, &query_organization)?;
            Ok(json_plan.with_bare_metal_alert(JsonBareMetalAlert::default()))
        },
        Attachment::Licensed(licensed_plan_id, license, json_plan) => {
            InsertPlan::licensed_plan(
                write_conn!(context),
                licensed_plan_id,
                license,
                &query_organization,
                context.clock.now(),
            )?;
            Ok(json_plan)
        },
    }
}

/// The HTTP error for an attach that did not happen: a refusal is the request's fault, Stripe not
/// having the id is not found, and a failed call or license is an issue.
fn attach_http_error(error: AttachError) -> HttpError {
    match error {
        AttachError::Refused(refusal) => {
            let http_error = api_error(ErrorCode::PlanAttachRefused, &refusal);
            with_billing_cause(http_error, &refusal.into())
        },
        AttachError::NotFound(error) => {
            let http_error = api_error(
                ErrorCode::SubscriptionNotFound,
                "Stripe has no such subscription or checkout session",
            );
            with_billing_cause(http_error, &error)
        },
        AttachError::Billing(error) => {
            let http_error = issue_error(
                "Failed to attach subscription",
                "Failed to attach subscription to an organization.",
                "The billing provider could not read or change the subscription",
            );
            with_billing_cause(http_error, &error)
        },
        AttachError::License(error) => issue_error(
            "Failed to sign license",
            "Failed to sign license for subscription attached to an organization.",
            error,
        ),
    }
}

/// The error for a request that needs to know what a plan's subscription is now, which failed with
/// `error`.
fn billing_unavailable(error: &BillingError) -> HttpError {
    let http_error = service_unavailable_error(
        ErrorCode::BillingUnavailable,
        "The billing provider could not read the plan's subscription",
    );
    with_billing_cause(http_error, error)
}

/// Refuse a subscription that a plan row already holds, as a Bencher Cloud plan or as a
/// Self-Hosted deal, before the attach names it for another organization in Stripe.
async fn refuse_attached_subscription(
    context: &ApiContext,
    subscription: &NonEmpty,
) -> Result<(), HttpError> {
    let metered_plan_id: MeteredPlanId = subscription
        .as_ref()
        .parse()
        .map_err(|e| api_error(ErrorCode::InvalidBody, e))?;
    let licensed_plan_id: LicensedPlanId = subscription
        .as_ref()
        .parse()
        .map_err(|e| api_error(ErrorCode::InvalidBody, e))?;
    let attached = schema::plan::table
        .filter(
            schema::plan::metered_plan
                .eq(&metered_plan_id)
                .or(schema::plan::licensed_plan.eq(&licensed_plan_id)),
        )
        .first::<QueryPlan>(auth_conn!(context))
        .optional()
        .map_err(resource_not_found_err!(Plan, metered_plan_id))?;
    if let Some(query_plan) = attached {
        return Err(resource_conflict_error(
            BencherResource::Plan,
            query_plan,
            "Subscription is already attached to an organization",
        ));
    }
    Ok(())
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/organizations/{organization}/plan/portal",
    tags = ["plan"]
}]
pub async fn org_plan_portal_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OrgPlanParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Open an organization's billing portal
///
/// Create a Stripe billing portal session where the customer paying for the organization's
/// plan manages their payment method, returning to the organization's billing page.
/// Available to organization managers and requires a user session:
/// a user API key or a deprecated user API token is refused.
#[endpoint {
    method = POST,
    path =  "/v0/organizations/{organization}/plan/portal",
    tags = ["plan"]
}]
pub async fn org_plan_portal_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgPlanParams>,
) -> Result<ResponseCreated<JsonPlanPortal>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    if !auth_user.is_session() {
        return Err(api_error(
            ErrorCode::SessionRequired,
            "Only a user session can open the billing portal.",
        ));
    }
    let json = portal_inner(rqctx.context(), path_params.into_inner(), &auth_user).await?;
    Ok(Post::auth_response_created(json))
}

async fn portal_inner(
    context: &ApiContext,
    path_params: OrgPlanParams,
    auth_user: &AuthUser,
) -> Result<JsonPlanPortal, HttpError> {
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &path_params.organization)?;
    context
        .rbac
        .is_allowed_organization(auth_user, Permission::Manage, &query_organization)
        .map_err(|e| api_error(ErrorCode::PermissionDenied, e))?;
    let query_plan = QueryPlan::belonging_to(&query_organization)
        .first::<QueryPlan>(auth_conn!(context))
        .map_err(resource_not_found_err!(Plan, query_organization))?;
    let biller = context.biller()?;

    let Some(plan_id) = query_plan
        .metered_plan
        .clone()
        .map(SubscriptionPlanId::from)
        .or_else(|| {
            query_plan
                .licensed_plan
                .clone()
                .map(SubscriptionPlanId::from)
        })
    else {
        return Err(issue_error(
            "Failed to find subscription for billing portal",
            &format!(
                "Failed to find plan (metered or licensed) for organization ({query_organization:?}) even though plan exists ({query_plan:?})."
            ),
            "Failed to find subscription for billing portal",
        ));
    };
    let return_url = context
        .console_url
        .clone()
        .join(&format!(
            "/console/organizations/{}/billing",
            query_organization.slug
        ))
        .unwrap_or_else(|_| context.console_url.clone());
    let url = biller
        .new_portal_session(plan_id, return_url.as_ref())
        .await
        .map_err(|e| {
            let http_error = issue_error(
                "Failed to create billing portal session",
                &format!(
                    "Failed to create billing portal session for plan ({}).",
                    query_plan.id
                ),
                "The billing provider could not open the portal",
            );
            with_billing_cause(http_error, &e)
        })?;
    Ok(JsonPlanPortal { url })
}

/// Refuse to delete an organization while it holds a live Enterprise plan, since the delete would
/// cancel its subscription and so end the contract at once. A server admin ends a plan with the
/// plan DELETE.
pub(crate) async fn refuse_enterprise_delete(
    context: &ApiContext,
    query_organization: &QueryOrganization,
) -> Result<(), HttpError> {
    // Only Bencher Cloud has a biller and plan rows.
    let Ok(biller) = context.biller() else {
        return Ok(());
    };
    let Some(query_plan) = QueryPlan::belonging_to(query_organization)
        .first::<QueryPlan>(auth_conn!(context))
        .optional()
        .map_err(resource_conflict_err!(Plan, query_organization))?
    else {
        return Ok(());
    };
    let Some(plan_id) = query_plan
        .metered_plan
        .clone()
        .map(SubscriptionPlanId::from)
        .or_else(|| {
            query_plan
                .licensed_plan
                .clone()
                .map(SubscriptionPlanId::from)
        })
    else {
        return Ok(());
    };
    // A transient Stripe error surfaces as 503, so it never lets a contract end.
    let plan = biller
        .plan_level_status(plan_id)
        .await
        .map_err(|e| billing_unavailable(&e))?;
    if delete_ends_a_contract(plan) {
        Err(api_error(
            ErrorCode::EnterprisePlanLocked,
            format!(
                "An organization with an Enterprise plan cannot be deleted while its contract runs. To end it, book a call at {BENCHER_CALENDLY_URL}"
            ),
        ))
    } else {
        Ok(())
    }
}

/// Whether deleting an organization ends a contract: its plan, by the level and status Stripe
/// has for it (`None` when Stripe has it no longer), is Enterprise and still live.
fn delete_ends_a_contract(plan: Option<(PlanLevel, PlanStatus)>) -> bool {
    plan.is_some_and(|(level, status)| {
        level == PlanLevel::Enterprise && subscription_is_live(Some(status))
    })
}

/// Block plan creation when the organization still has a plan that is active, trialing,
/// or recoverable (a dunning `past_due`/`unpaid`/`incomplete`/`paused` subscription still
/// exists in Stripe). Only a *terminal* subscription (canceled or incomplete-expired), or
/// one Stripe reports as gone, leaves a stale local plan row safe to prune so the
/// organization can subscribe again now that the daily reconciliation sweep is gone;
/// pruning a still-live subscription would orphan it and let the org create a duplicate
/// (double billing). A Self-Hosted deal's licensed row follows the same rule, so staff can
/// sell the next contract as a new subscription.
async fn prune_or_conflict_existing_plan(
    context: &ApiContext,
    biller: &Biller,
    query_organization: &QueryOrganization,
) -> Result<(), HttpError> {
    let Ok(query_plan) =
        QueryPlan::belonging_to(query_organization).first::<QueryPlan>(auth_conn!(context))
    else {
        return Ok(());
    };

    // Resolve the live subscription status (`None` => Stripe reports it gone). A transient
    // Stripe error surfaces as 503 rather than being mistaken for "gone", so we never prune a
    // subscription that might still be live.
    let status = match (&query_plan.metered_plan, &query_plan.licensed_plan) {
        (Some(metered_plan_id), _) => biller.metered_plan_status(metered_plan_id).await,
        (None, Some(licensed_plan_id)) => biller.licensed_plan_status(licensed_plan_id).await,
        (None, None) => return Err(plan_conflict(query_organization, query_plan.clone())),
    }
    .map_err(|e| billing_unavailable(&e))?;

    if subscription_is_live(status) {
        // Still live in Stripe (active, trialing, or dunning): block, so we never orphan a
        // live subscription and let the org create a duplicate.
        Err(plan_conflict(query_organization, query_plan))
    } else {
        // Gone or terminal: prune the stale row so the org can subscribe again.
        diesel::delete(schema::plan::table.filter(schema::plan::id.eq(query_plan.id)))
            .execute(write_conn!(context))
            .map_err(resource_conflict_err!(Plan, query_plan))?;
        Ok(())
    }
}

/// The conflict error returned when an organization already has a plan that blocks
/// creating a new one.
fn plan_conflict(query_organization: &QueryOrganization, query_plan: QueryPlan) -> HttpError {
    resource_conflict_error(
        BencherResource::Plan,
        (query_organization.clone(), query_plan),
        "Organization already has a plan",
    )
}

/// Whether a subscription is still live in Stripe, given its status (`None` when Stripe
/// reports it gone via a 404).
///
/// Live means active, trialing, or in a recoverable dunning state (`past_due` / `unpaid` /
/// `incomplete` / `paused`): the subscription still exists in Stripe. Not live means gone
/// (404) or *terminal* (canceled / incomplete-expired). Matched exhaustively so a new
/// `PlanStatus` forces a decision here.
///
/// This answers the single question behind two separate decisions: plan creation blocks on
/// a live subscription (otherwise it prunes the stale row so the org can re-subscribe), and
/// plan deletion cancels a live subscription (otherwise it skips, since canceling a
/// gone/terminal one would 404).
fn subscription_is_live(status: Option<PlanStatus>) -> bool {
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

#[derive(Deserialize, JsonSchema)]
pub struct OrgPlanQuery {
    pub remote: Option<bool>,
}

/// Delete an organization's subscription plan (admin only).
/// Immediately cancels the organization's subscription and removes the plan.
/// Restricted to Bencher server administrators.
#[endpoint {
    method = DELETE,
    path =  "/v0/organizations/{organization}/plan",
    tags = ["plan"]
}]
pub async fn org_plan_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgPlanParams>,
    query_params: Query<OrgPlanQuery>,
) -> Result<ResponseDeleted, HttpError> {
    // Admin only: an immediate hard-cancel + plan removal, usable cross-org.
    AdminUser::from_token(rqctx.context(), bearer_token).await?;
    delete_inner(
        rqctx.context(),
        path_params.into_inner(),
        query_params.into_inner(),
    )
    .await
    .inspect_err(|e| {
        #[cfg(feature = "sentry")]
        sentry::capture_error(&e);
        #[cfg(not(feature = "sentry"))]
        let _ = e;
    })?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(
    context: &ApiContext,
    path_params: OrgPlanParams,
    query_params: OrgPlanQuery,
) -> Result<(), HttpError> {
    let biller = context.biller()?;

    // Get the organization
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &path_params.organization)?;
    // Get the plan for the organization
    let query_plan = QueryPlan::belonging_to(&query_organization)
        .first::<QueryPlan>(auth_conn!(context))
        .map_err(resource_not_found_err!(Plan, query_organization))?;

    let remote = query_params.remote.unwrap_or(true);
    // Wait to return the result of the biller delete until after the plan has been deleted locally
    let delete_plan_result = delete_plan(biller, &query_organization, &query_plan, remote).await;

    // The metered subscription is canceled immediately (see
    // `cancel_metered_subscription`); remove the local plan row now.
    diesel::delete(schema::plan::table.filter(schema::plan::id.eq(query_plan.id)))
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Plan, query_plan))?;

    delete_plan_result
}

/// Cancel an organization's live Stripe subscription (if any) and remove its local plan
/// row. Called from organization deletion so no dangling subscription is left in Stripe
/// when an organization is deleted. A no-op when the server has no biller (Self-Hosted) or
/// the organization has no plan row.
///
/// The Stripe cancel cannot share a database transaction with the caller's organization
/// delete, so there is a small non-atomic window. Cancel-first ordering keeps it on the safe
/// side: if the org delete then fails, the org is briefly present with its subscription
/// already canceled (recoverable on retry) rather than deleted with a live subscription.
pub(crate) async fn cancel_and_remove_plan(
    context: &ApiContext,
    query_organization: &QueryOrganization,
) -> Result<(), HttpError> {
    // Only Bencher Cloud has a biller and plan rows; nothing to cancel otherwise.
    let Ok(biller) = context.biller() else {
        return Ok(());
    };
    // A missing plan row means nothing to cancel, but a real database error must not be
    // mistaken for "no plan" (that would delete the org while its subscription is still
    // live). `.optional()` maps only `NotFound` to `None` and propagates every other error.
    let Some(query_plan) = QueryPlan::belonging_to(query_organization)
        .first::<QueryPlan>(auth_conn!(context))
        .optional()
        .map_err(resource_conflict_err!(Plan, query_organization))?
    else {
        return Ok(());
    };

    // Cancel in Stripe first; propagate the error (aborting the organization deletion) if it
    // fails so we never delete the organization while its subscription is still live.
    delete_plan(biller, query_organization, &query_plan, true).await?;

    // The subscription is canceled (or was already gone); remove the local plan row.
    diesel::delete(schema::plan::table.filter(schema::plan::id.eq(query_plan.id)))
        .execute(write_conn!(context))
        .map_err(resource_conflict_err!(Plan, query_plan))?;

    Ok(())
}

async fn delete_plan(
    biller: &Biller,
    query_organization: &QueryOrganization,
    query_plan: &QueryPlan,
    remote: bool,
) -> Result<(), HttpError> {
    if let Some(metered_plan_id) = query_plan.metered_plan.as_ref() {
        if remote {
            // Only cancel a subscription still live in Stripe; a gone/terminal one is
            // already effectively canceled, so canceling it again would 404. A transient
            // Stripe error surfaces as 503 rather than being mistaken for "gone".
            let status = biller
                .metered_plan_status(metered_plan_id)
                .await
                .map_err(|e| billing_unavailable(&e))?;
            if subscription_is_live(status) {
                biller
                    .cancel_metered_subscription(metered_plan_id)
                    .await
                    .map_err(|e| query_plan.billing_error(&e))?;
            }
        }
    } else if let Some(licensed_plan_id) = query_plan.licensed_plan.as_ref() {
        if remote {
            // Only cancel a subscription still live in Stripe; a gone/terminal one is
            // already effectively canceled, so canceling it again would 404. A transient
            // Stripe error surfaces as 503 rather than being mistaken for "gone".
            let status = biller
                .licensed_plan_status(licensed_plan_id)
                .await
                .map_err(|e| billing_unavailable(&e))?;
            if subscription_is_live(status) {
                biller
                    .cancel_licensed_subscription(licensed_plan_id)
                    .await
                    .map_err(|e| query_plan.billing_error(&e))?;
            }
        }
    } else {
        return Err(issue_error(
            "Failed to find subscription for plan deletion",
            &format!(
                "Failed to find plan (metered or licensed) for organization ({query_organization:?}) even though plan exists ({query_plan:?})."
            ),
            "Failed to find subscription for plan deletion",
        ));
    }

    Ok(())
}

/// Refuse the organization's own cancel or resume of an Enterprise plan, which ends with its
/// contract.
fn refuse_self_serve_cancel(level: PlanLevel) -> Result<(), HttpError> {
    if level == PlanLevel::Enterprise {
        Err(api_error(
            ErrorCode::EnterprisePlanLocked,
            format!(
                "An Enterprise plan cannot be canceled or resumed here. To change it, book a call at {BENCHER_CALENDLY_URL}"
            ),
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bencher_billing::{AttachError, AttachRefusal, BillingCause};
    use bencher_json::{PlanLevel, PlanStatus};

    use super::{
        attach_http_error, delete_ends_a_contract, refuse_self_serve_cancel, subscription_is_live,
    };

    // Fails if deleting an organization goes ahead while its Enterprise plan is live in any status,
    // or is refused for a Pro plan, or for an Enterprise plan that has ended or that Stripe no
    // longer has.
    #[test]
    fn only_a_live_enterprise_plan_refuses_a_delete() {
        for status in [
            PlanStatus::Active,
            PlanStatus::Trialing,
            PlanStatus::PastDue,
            PlanStatus::Unpaid,
            PlanStatus::Incomplete,
            PlanStatus::Paused,
        ] {
            assert!(delete_ends_a_contract(Some((
                PlanLevel::Enterprise,
                status
            ))));
            assert!(!delete_ends_a_contract(Some((PlanLevel::Pro, status))));
        }
        for status in [PlanStatus::Canceled, PlanStatus::IncompleteExpired] {
            assert!(!delete_ends_a_contract(Some((
                PlanLevel::Enterprise,
                status
            ))));
        }
        assert!(!delete_ends_a_contract(None));
    }

    // Fails if a cancel or resume of an Enterprise plan is not refused with 403 and the Calendly
    // link, or one of a Pro plan is.
    #[test]
    fn only_an_enterprise_plan_refuses_self_serve_cancel() {
        let refusal = refuse_self_serve_cancel(PlanLevel::Enterprise).unwrap_err();
        assert_eq!(refusal.status_code.as_u16(), 403);
        assert!(
            refusal
                .external_message
                .contains("https://calendly.com/bencher/demo"),
            "{}",
            refusal.external_message
        );
        refuse_self_serve_cancel(PlanLevel::Pro).unwrap();
    }

    // Fails if an attach that Bencher refuses is not a 400, a subscription or checkout
    // session that Stripe does not have is not a 404, or a failed Stripe call is not a 500.
    #[test]
    fn attach_http_error_maps_each_error() {
        let status = |error| attach_http_error(error).status_code.as_u16();
        let cause = || BillingCause::PriceNotFound("default".to_owned()).into();
        assert_eq!(
            status(AttachError::Refused(AttachRefusal::NoBareMetal)),
            400
        );
        assert_eq!(status(AttachError::NotFound(cause())), 404);
        assert_eq!(status(AttachError::Billing(cause())), 500);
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
