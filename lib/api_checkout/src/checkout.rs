#![cfg(feature = "plus")]

use bencher_billing::CheckoutReturn;
use bencher_endpoint::{CorsResponse, Endpoint, Post, ResponseCreated, TypedBody};
use bencher_json::{
    organization::plan::DEFAULT_PRICE_NAME,
    system::payment::{JsonCheckout, JsonNewCheckout},
};
use bencher_rbac::organization::Permission;
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{ErrorCode, api_error, issue_error, with_token_hint},
    model::{
        organization::{QueryOrganization, plan::with_billing_cause},
        user::auth::{AuthUser, BearerToken},
    },
};
use dropshot::{HttpError, RequestContext, endpoint};

#[endpoint {
    method = OPTIONS,
    path =  "/v0/checkout",
    tags = ["checkout"]
}]
pub async fn checkouts_options(
    _rqctx: RequestContext<ApiContext>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

#[endpoint {
    method = POST,
    path =  "/v0/checkout",
    tags = ["checkout"]
}]
pub async fn checkouts_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    body: TypedBody<JsonNewCheckout>,
) -> Result<ResponseCreated<JsonCheckout>, HttpError> {
    let body = body.read(&rqctx).await?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = checkouts_post_inner(rqctx.context(), body.into_inner(), &auth_user)
        .await
        .inspect_err(|e| {
            #[cfg(feature = "sentry")]
            sentry::capture_error(&e);
            #[cfg(not(feature = "sentry"))]
            let _ = e;
        })
        .map_err(with_token_hint)?;
    Ok(Post::auth_response_created(json))
}

async fn checkouts_post_inner(
    context: &ApiContext,
    json_checkout: JsonNewCheckout,
    auth_user: &AuthUser,
) -> Result<JsonCheckout, HttpError> {
    let JsonNewCheckout { organization } = json_checkout;

    // Get the organization
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &organization)?;
    // Check to see if user has permission to manage the organization
    context
        .rbac
        .is_allowed_organization(auth_user, Permission::Manage, &query_organization)
        .map_err(|e| api_error(ErrorCode::PermissionDenied, e))?;
    let biller = context.biller()?;

    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserCheckout);
    let customer = auth_user.to_customer();

    // TODO Dynamic pricing
    let price_name = DEFAULT_PRICE_NAME;
    let success = context
        .console_url
        .clone()
        .join(&format!(
            "/console/organizations/{organization}/checkout?checkout={{CHECKOUT_SESSION_ID}}",
            organization = query_organization.slug,
        ))
        .unwrap_or_else(|_| context.console_url.clone());

    biller
        .new_checkout_session(
            query_organization.uuid,
            &customer,
            price_name,
            CheckoutReturn {
                success,
                cancel: None,
                expires_at: None,
            },
        )
        .await
        .map_err(|e| {
            let http_error = issue_error(
                "Failed to create checkout session",
                &format!(
                    "Failed to create checkout session for organization ({}) using {price_name}.",
                    query_organization.id
                ),
                "The billing provider could not open the checkout",
            );
            with_billing_cause(http_error, &e)
        })
}
