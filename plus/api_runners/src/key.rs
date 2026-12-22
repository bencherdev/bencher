use bencher_endpoint::{CorsResponse, Endpoint, Post, ResponseCreated};
use bencher_json::{DateTime, JsonRunnerKey, RunnerKey, RunnerKeyHash, RunnerResourceId};
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{ErrorCode, api_error, resource_conflict_err},
    model::{
        runner::{QueryRunner, UpdateRunner},
        user::{admin::AdminUser, auth::BearerToken},
    },
    schema, write_conn,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::{HttpError, Path, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
pub struct RunnerKeyParams {
    /// The slug or UUID for a runner.
    pub runner: RunnerResourceId,
}

#[endpoint {
    method = OPTIONS,
    path = "/v0/runners/{runner}/key",
    tags = ["runners"]
}]
pub async fn runner_key_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<RunnerKeyParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Rotate runner key
///
/// ➕ Bencher Plus: Generate a new key for a runner, invalidating the old one.
/// The user must be an admin to use this endpoint.
/// A user session needs a sign-in within the last 10 minutes.
/// Returns the new key which is only shown once.
#[endpoint {
    method = POST,
    path = "/v0/runners/{runner}/key",
    tags = ["runners"]
}]
pub async fn runner_key_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<RunnerKeyParams>,
) -> Result<ResponseCreated<JsonRunnerKey>, HttpError> {
    let admin_user = AdminUser::from_token(rqctx.context(), bearer_token).await?;
    admin_user.user().check_fresh_sign_in(rqctx.context())?;
    let json = post_inner(rqctx.context(), path_params.into_inner()).await?;
    Ok(Post::auth_response_created(json))
}

async fn post_inner(
    context: &ApiContext,
    path_params: RunnerKeyParams,
) -> Result<JsonRunnerKey, HttpError> {
    let query_runner = QueryRunner::from_resource_id(auth_conn!(context), &path_params.runner)?;

    if query_runner.is_archived() {
        return Err(api_error(
            ErrorCode::RunnerArchived,
            "Cannot rotate key for an archived runner",
        ));
    }

    let key = RunnerKey::generate();
    let key_hash = RunnerKeyHash::from(&key);

    let update_runner = UpdateRunner {
        key_hash: Some(key_hash),
        modified: Some(DateTime::now()),
        ..Default::default()
    };

    diesel::update(schema::runner::table.filter(schema::runner::id.eq(query_runner.id)))
        .set(&update_runner)
        .execute(write_conn!(context))
        .map_err(resource_conflict_err!(Runner, query_runner))?;

    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerKeyRotate);

    Ok(JsonRunnerKey {
        uuid: query_runner.uuid,
        key,
    })
}
