use api_run::run::post_run;
use bencher_endpoint::Unquoted;
use bencher_json::{JsonNewRun, JsonReport};
use bencher_schema::{context::ApiContext, model::user::actor::ApiActor};
use dropshot::HttpError;
use rmcp::model::{CallToolResult, Tool};
use serde_json::Value;
use slog::Logger;

use super::{json_result, json_schema, parse_input};

pub fn submit_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "Submit benchmark results to create a run. \
         The `results` field takes the raw output of a benchmark harness as strings; \
         the server parses them using the adapter in `settings.adapter` (defaults to `magic` auto-detection), \
         at the BMF version in `bmf_version`, else at the project's BMF version. \
         Branch, testbed, and thresholds are created on the fly if they do not exist. \
         At BMF version 1, `settings.parameters` adds a JSON object of parameters to every benchmark variant. \
         At BMF version 1, `thresholds.models` is a list in which each threshold names its `metric`. \
         Prefer the `bencher run` CLI when benchmarks are executed from a local checkout; \
         use this tool when the results are already in hand.",
        json_schema::<JsonNewRun>(),
    )
    .with_raw_output_schema(json_schema::<JsonReport>())
}

pub async fn submit(
    log: &Logger,
    context: &ApiContext,
    api_actor: ApiActor,
    headers: &http::HeaderMap,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let Unquoted::<JsonNewRun>(json_run) = parse_input(arguments)?;
    let json = post_run(log, context, api_actor, headers, json_run).await?;
    json_result(&json)
}
