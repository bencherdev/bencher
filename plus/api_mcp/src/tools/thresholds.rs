use api_projects::thresholds::{
    ProjThresholdParams, ProjThresholdQuery, ProjThresholdsPagination, ProjThresholdsParams,
    get_ls_inner, get_one_inner, post_inner, put_inner,
};
use bencher_json::{
    JsonNewThreshold, JsonThreshold, JsonThresholds,
    project::threshold::{JsonThresholdQuery, JsonThresholdQueryParams, JsonUpdateThreshold},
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
struct ListThresholdsInput {
    #[serde(flatten)]
    path: ProjThresholdsParams,
    #[serde(flatten)]
    pagination: ProjThresholdsPagination,
    #[serde(flatten)]
    query: JsonThresholdQueryParams,
}

#[derive(Deserialize, JsonSchema)]
struct CreateThresholdInput {
    #[serde(flatten)]
    path: ProjThresholdsParams,
    #[serde(flatten)]
    threshold: JsonNewThreshold,
}

#[derive(Deserialize, JsonSchema)]
struct ViewThresholdInput {
    #[serde(flatten)]
    path: ProjThresholdParams,
    #[serde(flatten)]
    query: ProjThresholdQuery,
}

#[derive(Deserialize, JsonSchema)]
struct UpdateThresholdInput {
    #[serde(flatten)]
    path: ProjThresholdParams,
    #[serde(flatten)]
    threshold: JsonUpdateThreshold,
}

pub fn list_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "List thresholds for a project. \
         A threshold is a branch, testbed, and measure with a statistical model, checking a \
         filter over the benchmark's variants and one metric name.",
        json_schema::<ListThresholdsInput>(),
    )
    .with_raw_output_schema(json_schema::<ListOutput<JsonThresholds>>())
}

pub async fn list(
    context: &ApiContext,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let ListThresholdsInput {
        path,
        pagination,
        query,
    } = parse_input(arguments)?;
    let query: JsonThresholdQuery = query
        .try_into()
        .map_err(|e| api_error(ErrorCode::InvalidQuery, e))?;
    let (json, total_count) = get_ls_inner(context, path, pagination, query, api_actor).await?;
    list_result(json, total_count)
}

pub fn create_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "Create a threshold for a project: a branch, testbed, and measure with a statistical model \
         used to detect performance regressions. \
         `parameters` is the filter over variants, and a variant is checked when any entry \
         in the filter is a subset of its parameters; the default checks every variant. \
         `metric` names the metric the threshold checks and defaults to `value`. \
         At BMF version 1 a harness measure usually has named statistics and no `value`, \
         so name the metric that the adapter's docs name to threshold first. \
         Every threshold that matches a metric row runs, so a row may earn several boundaries \
         and several alerts. \
         A threshold needs a model, a changepoint model, or both: \
         `test` sets the model, and each of the model's options needs it. \
         `changepoint_model` is the slot for a model whose test checks a line, `changepoint`. \
         Set it on the base branch only. It needs all of these, and none has a default: \
         `max_sample_size`, its window of points, from 2 to 1000, `significance`, the chance \
         of a false alarm, above 0 and below 1, and `lower_boundary`, `upper_boundary`, or \
         both, as relative changes. \
         `confirmations` is the count of scans of the line with new data that confirm a \
         changepoint, from 1 to 20, 5 when it is not set. \
         Only the `changepoint` test takes a `significance` or `confirmations`.",
        json_schema::<CreateThresholdInput>(),
    )
    .with_raw_output_schema(json_schema::<JsonThreshold>())
}

pub async fn create(
    context: &ApiContext,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let CreateThresholdInput { path, threshold } = parse_input(arguments)?;
    let json = post_inner(context, path, &threshold, api_actor).await?;
    json_result(&json)
}

pub fn view_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "View a threshold. The `threshold` argument is a threshold UUID. \
         `model` and `changepoint_model` view the threshold with a replaced model in that slot.",
        json_schema::<ViewThresholdInput>(),
    )
    .with_raw_output_schema(json_schema::<JsonThreshold>())
}

pub async fn view(
    context: &ApiContext,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let ViewThresholdInput { path, query } = parse_input(arguments)?;
    let json = get_one_inner(context, path, query, api_actor).await?;
    json_result(&json)
}

pub fn update_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "Update a threshold's statistical model, or remove the model by setting `test` to null. \
         `changepoint_model` is the slot for a model whose test checks a line, `changepoint`: \
         leave it out to keep it, or set it to null to remove it. \
         Set it on the base branch only. It needs `max_sample_size`, `significance`, and \
         `lower_boundary`, `upper_boundary`, or both, and none has a default. \
         The update changes every slot it names, or none of them.",
        json_schema::<UpdateThresholdInput>(),
    )
    .with_raw_output_schema(json_schema::<JsonThreshold>())
}

pub async fn update(
    context: &ApiContext,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let UpdateThresholdInput { path, threshold } = parse_input(arguments)?;
    let json = put_inner(context, path, threshold, api_actor).await?;
    json_result(&json)
}
