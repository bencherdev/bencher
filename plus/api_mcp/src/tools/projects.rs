use api_organizations::projects::{
    OrgProjectsPagination, OrgProjectsParams, OrgProjectsQuery, get_ls_inner,
};
use api_projects::projects::{ProjectParams, get_one_inner};
use bencher_endpoint::TotalCount;
use bencher_json::{JsonProject, JsonProjects};
use bencher_schema::{context::ApiContext, model::user::actor::ApiActor};
use dropshot::{HttpError, RequestContext};
use rmcp::model::{CallToolResult, Tool};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{json_result, json_schema, parse_input};
use crate::setup::next_step;

#[derive(Deserialize, JsonSchema)]
struct ListProjectsInput {
    #[serde(flatten)]
    path: OrgProjectsParams,
    #[serde(flatten)]
    pagination: OrgProjectsPagination,
    #[serde(flatten)]
    query: OrgProjectsQuery,
}

#[derive(Serialize, JsonSchema)]
struct ListProjectsOutput {
    data: JsonProjects,
    total_count: TotalCount,
    /// For an account that has no project yet: how to set one up, with a prompt for a coding agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    next_step: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ViewProjectInput {
    #[serde(flatten)]
    path: ProjectParams,
}

pub fn list_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "List an organization's projects. \
         The `organization` argument accepts an organization slug or UUID. \
         With a project API key (`bencher_run_`), only that project is returned; \
         with a user API key, every project in the organization is returned.",
        json_schema::<ListProjectsInput>(),
    )
    .with_raw_output_schema(json_schema::<ListProjectsOutput>())
}

pub async fn list(
    rqctx: &RequestContext<ApiContext>,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let ListProjectsInput {
        path,
        pagination,
        query,
    } = parse_input(arguments)?;
    let (data, total_count) =
        get_ls_inner(rqctx.context(), path, pagination, query, api_actor).await?;
    let next_step = if data.0.is_empty() {
        // A failed look for a next step leaves the list as it is.
        next_step(rqctx, api_actor).await.unwrap_or_default()
    } else {
        None
    };
    json_result(&ListProjectsOutput {
        data,
        total_count,
        next_step,
    })
}

pub fn view_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "View a project. The `project` argument accepts a project slug or UUID.",
        json_schema::<ViewProjectInput>(),
    )
    .with_raw_output_schema(json_schema::<JsonProject>())
}

pub async fn view(
    context: &ApiContext,
    api_actor: &ApiActor,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let ViewProjectInput { path } = parse_input(arguments)?;
    let json = get_one_inner(context, path, api_actor).await?;
    json_result(&json)
}
