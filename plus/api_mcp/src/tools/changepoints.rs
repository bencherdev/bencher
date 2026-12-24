use api_projects::changepoints::{
    ProjChangepointParams, ProjChangepointsPagination, ProjChangepointsParams, get_ls_inner,
    get_one_inner, patch_inner,
};
use bencher_json::{
    JsonChangepoint, JsonChangepoints,
    project::changepoint::{
        JsonChangepointQuery, JsonChangepointQueryParams, JsonUpdateChangepoint,
    },
};
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error},
    model::user::actor::ApiActor,
};
use dropshot::HttpError;
use rmcp::model::{CallToolResult, Tool};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{ListOutput, json_result, json_schema, list_result, parse_input};

#[derive(Deserialize, JsonSchema)]
struct ListChangepointsInput {
    #[serde(flatten)]
    path: ProjChangepointsParams,
    #[serde(flatten)]
    pagination: ProjChangepointsPagination,
    #[serde(flatten)]
    query: JsonChangepointQueryParams,
}

#[derive(Deserialize, JsonSchema)]
struct ViewChangepointInput {
    #[serde(flatten)]
    path: ProjChangepointParams,
}

#[derive(Deserialize, JsonSchema)]
struct UpdateChangepointInput {
    #[serde(flatten)]
    path: ProjChangepointParams,
    #[serde(flatten)]
    changepoint: JsonUpdateChangepoint,
}

pub fn list_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "List changepoints for a project: the versions at which a line stepped, \
         found after the fact by a threshold's changepoint model. \
         Lists active changepoints unless `status` names another.",
        json_schema::<ListChangepointsInput>(),
    )
    .with_raw_output_schema(json_schema::<ListOutput<JsonChangepoints>>())
}

pub async fn list(
    context: &ApiContext,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let ListChangepointsInput {
        path,
        pagination,
        query,
    } = parse_input(arguments)?;
    let query =
        JsonChangepointQuery::try_from(query).map_err(|e| api_error(ErrorCode::InvalidQuery, e))?;
    let (json, total_count) = get_ls_inner(context, api_actor, path, pagination, query).await?;
    list_result(json, total_count)
}

pub fn view_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "View a changepoint, including the scans that found it, the changepoint model \
         it was judged against, and the profiles on the two sides of its step. The `changepoint` argument is a changepoint UUID.",
        json_schema::<ViewChangepointInput>(),
    )
    .with_raw_output_schema(json_schema::<JsonChangepoint>())
}

pub async fn view(
    context: &ApiContext,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let ViewChangepointInput { path } = parse_input(arguments)?;
    let json = get_one_inner(context, path, api_actor).await?;
    json_result(&json)
}

pub fn update_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "Update a changepoint's status: `dismissed` to dismiss it, or `active` to restore it. \
         A silenced or withdrawn changepoint cannot be changed.",
        json_schema::<UpdateChangepointInput>(),
    )
    .with_raw_output_schema(json_schema::<JsonChangepoint>())
}

pub async fn update(
    context: &ApiContext,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let UpdateChangepointInput { path, changepoint } = parse_input(arguments)?;
    let json = patch_inner(context, api_actor, path, changepoint).await?;
    json_result(&json)
}
