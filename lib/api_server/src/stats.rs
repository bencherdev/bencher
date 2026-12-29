use bencher_endpoint::{
    CorsResponse, Endpoint, Get, Post, ResponseAccepted, ResponseOk, SecretBody,
};
use bencher_json::{
    BooleanParam, JsonServerStats, JsonUuid, SelfHostedStartup, SelfHostedStats, ServerUuid,
};
use bencher_schema::{
    HeaderMap, auth_conn,
    context::{ApiContext, DbConnection},
    error::{ErrorCode, api_error, issue_error},
    model::{
        server::QueryServer,
        user::{admin::AdminUser, auth::BearerToken},
    },
    public_conn,
};
use diesel::Connection as _;
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;
use slog::Logger;

/// The most bytes that the stats of one self-hosted server hold.
const STATS_MAX_BYTES: usize = 1 << 20;

#[endpoint {
    method = OPTIONS,
    path =  "/v0/server/stats",
    tags = ["stats"]
}]
pub async fn server_stats_options(
    _rqctx: RequestContext<ApiContext>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// View server stats
///
/// ➕ Bencher Plus: View the API server stats.
/// The user must be an admin on the server to use this route.
#[endpoint {
    method = GET,
    path =  "/v0/server/stats",
    tags = ["stats"]
}]
pub async fn server_stats_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
) -> Result<ResponseOk<JsonServerStats>, HttpError> {
    let _admin_user = AdminUser::from_token(rqctx.context(), bearer_token).await?;
    let json = get_one_inner(&rqctx.log, rqctx.context()).await?;
    Ok(Get::auth_response_ok(json))
}

async fn get_one_inner(log: &Logger, context: &ApiContext) -> Result<JsonServerStats, HttpError> {
    let query_server = QueryServer::get_server(auth_conn!(context))?;
    let conn = DbConnection::establish(context.database.path.to_string_lossy().as_ref())
        .map_err(|e| api_error(ErrorCode::StatsUnavailable, e))?;
    query_server
        .get_stats(log.clone(), conn, context.is_bencher_cloud)
        .await
}

// TODO remove in due time
// Due to a bug in the original server stats implementation,
// the endpoint was set to the API server root path
// instead of the `/v0/server/stats` path.
#[endpoint {
    method = POST,
    path =  "/",
    tags = ["stats"],
    request_body_max_bytes = STATS_MAX_BYTES,
}]
pub async fn root_server_stats_post(
    rqctx: RequestContext<ApiContext>,
    body: SecretBody<JsonServerStats>,
) -> Result<ResponseAccepted<()>, HttpError> {
    let body = body.read(&rqctx).await?;
    post_inner(
        &rqctx.log,
        rqctx.context(),
        rqctx.request.headers(),
        body.into_inner(),
    )
    .await?;
    Ok(Post::auth_response_accepted(()))
}

#[endpoint {
    method = POST,
    path =  "/v0/server/stats",
    tags = ["stats"],
    request_body_max_bytes = STATS_MAX_BYTES,
}]
pub async fn server_stats_post(
    rqctx: RequestContext<ApiContext>,
    body: SecretBody<JsonServerStats>,
) -> Result<ResponseAccepted<()>, HttpError> {
    let body = body.read(&rqctx).await?;
    post_inner(
        &rqctx.log,
        rqctx.context(),
        rqctx.request.headers(),
        body.into_inner(),
    )
    .await?;
    Ok(Post::auth_response_accepted(()))
}

async fn post_inner(
    log: &Logger,
    context: &ApiContext,
    headers: &HeaderMap,
    json_server_stats: JsonServerStats,
) -> Result<(), HttpError> {
    if let Some(remote_ip) = context.remote_ip(log, headers) {
        context.rate_limiting.public_request(remote_ip)?;
    }

    if !context.is_bencher_cloud {
        return Err(api_error(
            ErrorCode::StatsCloudOnly,
            "Self-Hosted server stats can only be sent to Bencher Cloud",
        ));
    }

    let server_stats = serde_json::to_string_pretty(&json_server_stats).map_err(|e| {
        slog::error!(log, "Failed to serialize stats: {e}");
        issue_error(
            "Failed to serialize stats",
            &format!("Failed to serialize stats: {json_server_stats:?}"),
            e,
        )
    })?;
    slog::info!(log, "Self-Hosted Stats: {server_stats:?}");
    if !context.rate_limiting.self_hosted_stats_email() {
        slog::warn!(
            log,
            "Skipping the email of these stats: the day's emails of self-hosted stats are sent"
        );
        return Ok(());
    }
    QueryServer::send_stats_to_backend(
        log,
        public_conn!(context),
        &context.messenger,
        &server_stats,
        Some(json_server_stats.server.uuid),
    )?;

    Ok(())
}

#[derive(Deserialize, JsonSchema)]
pub struct StatsParams {
    /// The UUID for the self-hosted server.
    pub server: ServerUuid,
}

#[cfg_attr(not(feature = "otel"), allow(dead_code))]
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
pub struct StatsQuery {
    /// Server startup.
    pub startup: BooleanParam<SelfHostedStartup>,
    /// Server stats.
    pub stats: BooleanParam<SelfHostedStats>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/server/stats/{server}",
    tags = ["stats"]
}]
pub async fn server_startup_stats_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<StatsParams>,
    _query_params: Query<StatsQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

#[endpoint {
    method = GET,
    path =  "/v0/server/stats/{server}",
    tags = ["stats"]
}]
pub async fn server_startup_stats_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<StatsParams>,
    query_params: Query<StatsQuery>,
) -> Result<ResponseOk<JsonUuid>, HttpError> {
    let json = get_startup_inner(
        &rqctx.log,
        &path_params.into_inner(),
        query_params.into_inner(),
    );
    Ok(Get::pub_response_ok(json))
}

fn get_startup_inner(
    log: &Logger,
    path_params: &StatsParams,
    query_params: StatsQuery,
) -> JsonUuid {
    let uuid = path_params.server.into();
    slog::debug!(log, "Self-Hosted ({uuid}) stats: {query_params:?}");

    #[cfg(feature = "otel")]
    {
        let StatsQuery { startup, stats } = query_params;

        if startup.into() {
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SelfHostedServerStartup(
                uuid,
            ));
        }

        if stats.into() {
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SelfHostedServerStats(
                uuid,
            ));
        }
    }

    JsonUuid { uuid }
}
