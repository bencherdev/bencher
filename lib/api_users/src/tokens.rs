use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, ResponseDeleted, ResponseOk, TotalCount,
};
use bencher_json::{
    JsonDirection, JsonPagination, JsonTokens, ResourceName, Search, UserResourceId,
};
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{ErrorCode, api_error, resource_conflict_err, resource_not_found_err},
    model::user::{
        QueryUser, UserId,
        auth::{AuthUser, BearerToken},
        same_user,
        token::QueryToken,
    },
    schema, write_transaction,
};
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    TextExpressionMethods as _,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize, JsonSchema)]
pub struct UserTokensParams {
    /// The slug or UUID for a user.
    pub user: UserResourceId,
}

pub type UserTokensPagination = JsonPagination<UserTokensSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserTokensSort {
    /// Sort by token name.
    #[default]
    Name,
    /// Sort by token creation date time.
    Created,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UserTokensQuery {
    /// Filter by token name, exact match.
    pub name: Option<ResourceName>,
    /// Search by token name, slug, or UUID.
    pub search: Option<Search>,
    /// If set to `true`, only returns revoked tokens.
    /// If not set or set to `false`, only returns non-revoked tokens.
    pub revoked: Option<bool>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/users/{user}/tokens",
    tags = ["tokens"]
}]
pub async fn user_tokens_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<UserTokensParams>,
    _pagination_params: Query<UserTokensPagination>,
    _query_params: Query<UserTokensQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// List tokens for a user
///
/// DEPRECATED: User API tokens have been deprecated in favor of user API keys.
/// This endpoint remains available to manage existing API tokens.
/// Create a [user API key](https://bencher.dev/docs/explanation/bencher-run/#--key-key) instead.
///
/// List all API tokens for a user.
/// Only the authenticated user themselves and server admins have access to this endpoint.
/// By default, the tokens are sorted in alphabetical order by name.
/// The HTTP response header `X-Total-Count` contains the total number of tokens.
#[endpoint {
    method = GET,
    path =  "/v0/users/{user}/tokens",
    tags = ["tokens"],
    deprecated = true,
}]
pub async fn user_tokens_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<UserTokensParams>,
    pagination_params: Query<UserTokensPagination>,
    query_params: Query<UserTokensQuery>,
) -> Result<ResponseOk<JsonTokens>, HttpError> {
    let auth_user = AuthUser::new(&rqctx).await?;
    let (json, total_count) = get_ls_inner(
        rqctx.context(),
        path_params.into_inner(),
        pagination_params.into_inner(),
        query_params.into_inner(),
        &auth_user,
    )
    .await?;
    Ok(Get::auth_response_ok_with_total_count(json, total_count))
}

async fn get_ls_inner(
    context: &ApiContext,
    path_params: UserTokensParams,
    pagination_params: UserTokensPagination,
    query_params: UserTokensQuery,
    auth_user: &AuthUser,
) -> Result<(JsonTokens, TotalCount), HttpError> {
    let query_user = QueryUser::from_resource_id(auth_conn!(context), &path_params.user)?;
    same_user!(auth_user, context.rbac, query_user.uuid);

    let tokens = get_ls_query(&pagination_params, &query_params, query_user.id)
        .offset(pagination_params.offset())
        .limit(pagination_params.limit())
        .load::<QueryToken>(auth_conn!(context))
        .map_err(resource_not_found_err!(
            Token,
            (&pagination_params, &query_params, auth_user)
        ))?;

    // Drop connection lock before iterating
    let json_tokens = tokens
        .into_iter()
        .map(|query_token| query_token.into_json_for_user(auth_user))
        .collect();

    let total_count = get_ls_query(&pagination_params, &query_params, query_user.id)
        .count()
        .get_result::<i64>(auth_conn!(context))
        .map_err(resource_not_found_err!(
            Token,
            (&pagination_params, &query_params, auth_user)
        ))?
        .try_into()?;

    Ok((json_tokens, total_count))
}

fn get_ls_query<'q>(
    pagination_params: &UserTokensPagination,
    query_params: &'q UserTokensQuery,
    user_id: UserId,
) -> schema::token::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    let mut query = schema::token::table
        .filter(schema::token::user_id.eq(user_id))
        .into_boxed();

    if let Some(true) = query_params.revoked {
        query = query.filter(schema::token::revoked.is_not_null());
    } else {
        query = query.filter(schema::token::revoked.is_null());
    }

    if let Some(name) = query_params.name.as_ref() {
        query = query.filter(schema::token::name.eq(name));
    }
    if let Some(search) = query_params.search.as_ref() {
        query = query.filter(
            schema::token::name
                .like(search)
                .or(schema::token::uuid.like(search)),
        );
    }

    match pagination_params.order() {
        UserTokensSort::Name => match pagination_params.direction {
            Some(JsonDirection::Asc) | None => {
                query.order((schema::token::name.asc(), schema::token::expiration.asc()))
            },
            Some(JsonDirection::Desc) => {
                query.order((schema::token::name.desc(), schema::token::expiration.desc()))
            },
        },
        UserTokensSort::Created => match pagination_params.direction {
            Some(JsonDirection::Asc) | None => {
                query.order((schema::token::creation.asc(), schema::token::id.asc()))
            },
            Some(JsonDirection::Desc) => {
                query.order((schema::token::creation.desc(), schema::token::id.desc()))
            },
        },
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct UserTokenParams {
    /// The slug or UUID for a user.
    pub user: UserResourceId,
    /// The UUID for a token.
    pub token: Uuid,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/users/{user}/tokens/{token}",
    tags = ["tokens"]
}]
pub async fn user_token_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<UserTokenParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Delete.into()]))
}

/// Revoke a token
///
/// DEPRECATED: User API tokens have been deprecated in favor of user API keys.
/// This endpoint remains available to manage existing API tokens.
/// Create a [user API key](https://bencher.dev/docs/explanation/bencher-run/#--key-key) instead.
///
/// Revoke an API token for a user.
/// Revocation is terminal: a revoked token can no longer authenticate any request,
/// and the revocation cannot be undone (for security — a leaked JWT must not become valid again).
/// Only the authenticated user themselves and server admins have access to this endpoint.
#[endpoint {
    method = DELETE,
    path =  "/v0/users/{user}/tokens/{token}",
    tags = ["tokens"],
    deprecated = true,
}]
pub async fn user_token_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<UserTokenParams>,
) -> Result<ResponseDeleted, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    delete_inner(rqctx.context(), path_params.into_inner(), &auth_user).await?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(
    context: &ApiContext,
    path_params: UserTokenParams,
    auth_user: &AuthUser,
) -> Result<(), HttpError> {
    let query_user = QueryUser::from_resource_id(auth_conn!(context), &path_params.user)?;
    same_user!(auth_user, context.rbac, query_user.uuid);

    let query_token = QueryToken::get_user_token(
        auth_conn!(context),
        query_user.id,
        &path_params.token.to_string(),
    )?;

    let now = context.clock.now();
    let rows = write_transaction!(context, |conn| QueryToken::revoke(
        conn,
        query_token.id,
        now
    ))
    .map_err(resource_conflict_err!(
        Token,
        (query_user.uuid, &query_token)
    ))?;
    if rows == 0 {
        return Err(api_error(
            ErrorCode::AlreadyRevoked,
            "Token has already been revoked",
        ));
    }

    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserTokenRevoke);

    Ok(())
}
