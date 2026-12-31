use std::{
    iter,
    sync::{Arc, LazyLock},
};

use bencher_endpoint::TotalCount;
use bencher_json::{OAuthScope, OAuthScopes};
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error},
    model::user::actor::ApiActor,
};
use dropshot::{HttpError, RequestContext};
use rmcp::model::{
    CallToolResult, ContentBlock, JsonObject, ListToolsResult, MetaObject, Tool, ToolAnnotations,
};
use schemars::{
    JsonSchema,
    schema::{InstanceType, SchemaObject},
    visit::{Visitor, visit_schema_object},
};
use serde::Serialize;
use serde_json::{Value, json};
use strum::IntoEnumIterator as _;

const SECURITY_SCHEMES: &str = "securitySchemes";

mod alerts;
mod benchmarks;
mod branches;
mod changepoints;
mod docs;
mod jobs;
mod measures;
mod perf;
mod plots;
mod projects;
mod reports;
mod run;
mod testbeds;
mod thresholds;

/// The MCP tool surface: one tool per REST operation available to a
/// project API key (`bencher_run_`), so a connected agent can never do
/// more than the credential it holds. Notably absent: deletes and renames.
/// A project API key is confined to its own project; a user API key spans
/// the user's projects, exactly as over REST.
/// The docs tools (`reads_docs`) have no REST operation: they read the
/// public docs, which take no credential.
/// `EnumIter` derives the complete tool list, so a new variant cannot be
/// omitted from `tools/list`: every `match` below is compiler-checked.
#[derive(Debug, Clone, Copy, strum::EnumIter)]
pub enum McpTool {
    SubmitRun,
    ListProjects,
    ViewProject,
    ListReports,
    CreateReport,
    ViewReport,
    ListBranches,
    CreateBranch,
    ViewBranch,
    UpdateBranch,
    ListTestbeds,
    CreateTestbed,
    ViewTestbed,
    UpdateTestbed,
    ListBenchmarks,
    CreateBenchmark,
    ViewBenchmark,
    UpdateBenchmark,
    ListMeasures,
    CreateMeasure,
    ViewMeasure,
    UpdateMeasure,
    ListThresholds,
    CreateThreshold,
    ViewThreshold,
    UpdateThreshold,
    ListAlerts,
    ViewAlert,
    UpdateAlert,
    ListChangepoints,
    ViewChangepoint,
    UpdateChangepoint,
    QueryPerf,
    ListPlots,
    CreatePlot,
    ViewPlot,
    UpdatePlot,
    ListJobs,
    ViewJob,
    SearchDocs,
    ReadDocs,
}

impl McpTool {
    pub fn from_name(name: &str) -> Option<Self> {
        Self::iter().find(|tool| tool.name() == name)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::SubmitRun => "submit_run",
            Self::ListProjects => "list_projects",
            Self::ViewProject => "view_project",
            Self::ListReports => "list_reports",
            Self::CreateReport => "create_report",
            Self::ViewReport => "view_report",
            Self::ListBranches => "list_branches",
            Self::CreateBranch => "create_branch",
            Self::ViewBranch => "view_branch",
            Self::UpdateBranch => "update_branch",
            Self::ListTestbeds => "list_testbeds",
            Self::CreateTestbed => "create_testbed",
            Self::ViewTestbed => "view_testbed",
            Self::UpdateTestbed => "update_testbed",
            Self::ListBenchmarks => "list_benchmarks",
            Self::CreateBenchmark => "create_benchmark",
            Self::ViewBenchmark => "view_benchmark",
            Self::UpdateBenchmark => "update_benchmark",
            Self::ListMeasures => "list_measures",
            Self::CreateMeasure => "create_measure",
            Self::ViewMeasure => "view_measure",
            Self::UpdateMeasure => "update_measure",
            Self::ListThresholds => "list_thresholds",
            Self::CreateThreshold => "create_threshold",
            Self::ViewThreshold => "view_threshold",
            Self::UpdateThreshold => "update_threshold",
            Self::ListAlerts => "list_alerts",
            Self::ViewAlert => "view_alert",
            Self::UpdateAlert => "update_alert",
            Self::ListChangepoints => "list_changepoints",
            Self::ViewChangepoint => "view_changepoint",
            Self::UpdateChangepoint => "update_changepoint",
            Self::QueryPerf => "query_perf",
            Self::ListPlots => "list_plots",
            Self::CreatePlot => "create_plot",
            Self::ViewPlot => "view_plot",
            Self::UpdatePlot => "update_plot",
            Self::ListJobs => "list_jobs",
            Self::ViewJob => "view_job",
            Self::SearchDocs => "search_docs",
            Self::ReadDocs => "read_docs",
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::SubmitRun => "Submit run",
            Self::ListProjects => "List projects",
            Self::ViewProject => "View project",
            Self::ListReports => "List reports",
            Self::CreateReport => "Create report",
            Self::ViewReport => "View report",
            Self::ListBranches => "List branches",
            Self::CreateBranch => "Create branch",
            Self::ViewBranch => "View branch",
            Self::UpdateBranch => "Update branch",
            Self::ListTestbeds => "List testbeds",
            Self::CreateTestbed => "Create testbed",
            Self::ViewTestbed => "View testbed",
            Self::UpdateTestbed => "Update testbed",
            Self::ListBenchmarks => "List benchmarks",
            Self::CreateBenchmark => "Create benchmark",
            Self::ViewBenchmark => "View benchmark",
            Self::UpdateBenchmark => "Update benchmark",
            Self::ListMeasures => "List measures",
            Self::CreateMeasure => "Create measure",
            Self::ViewMeasure => "View measure",
            Self::UpdateMeasure => "Update measure",
            Self::ListThresholds => "List thresholds",
            Self::CreateThreshold => "Create threshold",
            Self::ViewThreshold => "View threshold",
            Self::UpdateThreshold => "Update threshold",
            Self::ListAlerts => "List alerts",
            Self::ViewAlert => "View alert",
            Self::UpdateAlert => "Update alert",
            Self::ListChangepoints => "List changepoints",
            Self::ViewChangepoint => "View changepoint",
            Self::UpdateChangepoint => "Update changepoint",
            Self::QueryPerf => "Query perf",
            Self::ListPlots => "List plots",
            Self::CreatePlot => "Create plot",
            Self::ViewPlot => "View plot",
            Self::UpdatePlot => "Update plot",
            Self::ListJobs => "List jobs",
            Self::ViewJob => "View job",
            Self::SearchDocs => "Search docs",
            Self::ReadDocs => "Read docs",
        }
    }

    const fn kind(self) -> ToolKind {
        match self {
            Self::ListProjects
            | Self::ViewProject
            | Self::ListReports
            | Self::ViewReport
            | Self::ListBranches
            | Self::ViewBranch
            | Self::ListTestbeds
            | Self::ViewTestbed
            | Self::ListBenchmarks
            | Self::ViewBenchmark
            | Self::ListMeasures
            | Self::ViewMeasure
            | Self::ListThresholds
            | Self::ViewThreshold
            | Self::ListAlerts
            | Self::ViewAlert
            | Self::ListChangepoints
            | Self::ViewChangepoint
            | Self::QueryPerf
            | Self::ListPlots
            | Self::ViewPlot
            | Self::ListJobs
            | Self::ViewJob
            | Self::SearchDocs
            | Self::ReadDocs => ToolKind::Read,
            Self::CreateBranch
            | Self::CreateTestbed
            | Self::CreateBenchmark
            | Self::CreateMeasure
            | Self::CreateThreshold
            | Self::CreatePlot => ToolKind::Create,
            Self::CreateReport => ToolKind::Report,
            Self::SubmitRun => ToolKind::Run,
            Self::UpdateBranch => ToolKind::Reset,
            Self::UpdateTestbed
            | Self::UpdateBenchmark
            | Self::UpdateMeasure
            | Self::UpdateThreshold
            | Self::UpdateAlert
            | Self::UpdateChangepoint
            | Self::UpdatePlot => ToolKind::Update,
        }
    }

    /// What the tool may do to a project, which decides the OAuth scope it needs.
    pub const fn access(self) -> ToolAccess {
        self.kind().access()
    }

    pub const fn anonymous(self) -> Anonymous {
        if matches!(self, Self::ListProjects) {
            Anonymous::Refused
        } else {
            self.kind().anonymous()
        }
    }

    /// Whether the tool reads the public docs, and no project.
    pub const fn reads_docs(self) -> bool {
        matches!(self, Self::SearchDocs | Self::ReadDocs)
    }

    pub fn list() -> ListToolsResult {
        // The tool list is static, so the schemas are generated once
        static LIST: LazyLock<ListToolsResult> = LazyLock::new(|| {
            ListToolsResult::with_all_items(McpTool::iter().map(McpTool::spec).collect())
        });
        LIST.clone()
    }

    /// The tool list for a server that offers OAuth sign-in,
    /// where each tool also says whether it needs a signed-in caller and with which scope.
    pub fn list_with_security_schemes() -> ListToolsResult {
        static LIST: LazyLock<ListToolsResult> = LazyLock::new(|| {
            ListToolsResult::with_all_items(
                McpTool::iter()
                    .map(|tool| {
                        let mut spec = tool.spec();
                        spec.meta
                            .get_or_insert_default()
                            .extend(tool.security_schemes());
                        spec
                    })
                    .collect(),
            )
        });
        LIST.clone()
    }

    fn security_schemes(self) -> MetaObject {
        let oauth2 = json!({"type": "oauth2", "scopes": [self.access().scope()]});
        let schemes = match self.anonymous() {
            Anonymous::Allowed => json!([{"type": "noauth"}, oauth2]),
            Anonymous::Refused => json!([oauth2]),
        };
        MetaObject(JsonObject::from_iter([(
            SECURITY_SCHEMES.to_owned(),
            schemes,
        )]))
    }

    fn spec(self) -> Tool {
        let tool = match self {
            Self::SubmitRun => run::submit_tool(self.name()),
            Self::ListProjects => projects::list_tool(self.name()),
            Self::ViewProject => projects::view_tool(self.name()),
            Self::ListReports => reports::list_tool(self.name()),
            Self::CreateReport => reports::create_tool(self.name()),
            Self::ViewReport => reports::view_tool(self.name()),
            Self::ListBranches => branches::list_tool(self.name()),
            Self::CreateBranch => branches::create_tool(self.name()),
            Self::ViewBranch => branches::view_tool(self.name()),
            Self::UpdateBranch => branches::update_tool(self.name()),
            Self::ListTestbeds => testbeds::list_tool(self.name()),
            Self::CreateTestbed => testbeds::create_tool(self.name()),
            Self::ViewTestbed => testbeds::view_tool(self.name()),
            Self::UpdateTestbed => testbeds::update_tool(self.name()),
            Self::ListBenchmarks => benchmarks::list_tool(self.name()),
            Self::CreateBenchmark => benchmarks::create_tool(self.name()),
            Self::ViewBenchmark => benchmarks::view_tool(self.name()),
            Self::UpdateBenchmark => benchmarks::update_tool(self.name()),
            Self::ListMeasures => measures::list_tool(self.name()),
            Self::CreateMeasure => measures::create_tool(self.name()),
            Self::ViewMeasure => measures::view_tool(self.name()),
            Self::UpdateMeasure => measures::update_tool(self.name()),
            Self::ListThresholds => thresholds::list_tool(self.name()),
            Self::CreateThreshold => thresholds::create_tool(self.name()),
            Self::ViewThreshold => thresholds::view_tool(self.name()),
            Self::UpdateThreshold => thresholds::update_tool(self.name()),
            Self::ListAlerts => alerts::list_tool(self.name()),
            Self::ViewAlert => alerts::view_tool(self.name()),
            Self::UpdateAlert => alerts::update_tool(self.name()),
            Self::ListChangepoints => changepoints::list_tool(self.name()),
            Self::ViewChangepoint => changepoints::view_tool(self.name()),
            Self::UpdateChangepoint => changepoints::update_tool(self.name()),
            Self::QueryPerf => perf::query_tool(self.name()),
            Self::ListPlots => plots::list_tool(self.name()),
            Self::CreatePlot => plots::create_tool(self.name()),
            Self::ViewPlot => plots::view_tool(self.name()),
            Self::UpdatePlot => plots::update_tool(self.name()),
            Self::ListJobs => jobs::list_tool(self.name()),
            Self::ViewJob => jobs::view_tool(self.name()),
            Self::SearchDocs => docs::search_tool(self.name()),
            Self::ReadDocs => docs::read_tool(self.name()),
        };
        let mut tool = tool
            .with_title(self.title())
            .with_annotations(self.kind().annotations(self.title()));
        tool.meta = self.meta();
        tool
    }

    /// The MCP App that draws the tool's result, for a host that renders one.
    fn meta(self) -> Option<MetaObject> {
        matches!(self, Self::QueryPerf).then(crate::ui::perf_tool_meta)
    }

    /// Run the tool, keeping a failure's status for the caller to decide how to answer it.
    pub async fn call(
        self,
        rqctx: &RequestContext<ApiContext>,
        api_actor: ApiActor,
        arguments: Value,
    ) -> Result<CallToolResult, HttpError> {
        let log = &rqctx.log;
        let context = rqctx.context();
        // Each arm is boxed so this future stays small: inlining all of the
        // endpoint handler futures into one `match` overflows the compiler's
        // `Send` bound evaluation for the enclosing dropshot endpoint
        let future: ToolFuture = match self {
            Self::SubmitRun => Box::pin(run::submit(
                log,
                context,
                api_actor,
                rqctx.request.headers(),
                arguments,
            )),
            Self::ListProjects => Box::pin(projects::list(rqctx, &api_actor, arguments)),
            Self::ViewProject => Box::pin(projects::view(context, &api_actor, arguments)),
            Self::ListReports => Box::pin(reports::list(log, context, &api_actor, arguments)),
            Self::CreateReport => Box::pin(reports::create(log, context, api_actor, arguments)),
            Self::ViewReport => Box::pin(reports::view(log, context, &api_actor, arguments)),
            Self::ListBranches => Box::pin(branches::list(context, &api_actor, arguments)),
            Self::CreateBranch => Box::pin(branches::create(log, context, &api_actor, arguments)),
            Self::ViewBranch => Box::pin(branches::view(context, &api_actor, arguments)),
            Self::UpdateBranch => Box::pin(branches::update(log, context, &api_actor, arguments)),
            Self::ListTestbeds => Box::pin(testbeds::list(context, &api_actor, arguments)),
            Self::CreateTestbed => Box::pin(testbeds::create(context, &api_actor, arguments)),
            Self::ViewTestbed => Box::pin(testbeds::view(context, &api_actor, arguments)),
            Self::UpdateTestbed => Box::pin(testbeds::update(context, &api_actor, arguments)),
            Self::ListBenchmarks => Box::pin(benchmarks::list(context, &api_actor, arguments)),
            Self::CreateBenchmark => Box::pin(benchmarks::create(context, &api_actor, arguments)),
            Self::ViewBenchmark => Box::pin(benchmarks::view(context, &api_actor, arguments)),
            Self::UpdateBenchmark => Box::pin(benchmarks::update(context, &api_actor, arguments)),
            Self::ListMeasures => Box::pin(measures::list(context, &api_actor, arguments)),
            Self::CreateMeasure => Box::pin(measures::create(context, &api_actor, arguments)),
            Self::ViewMeasure => Box::pin(measures::view(context, &api_actor, arguments)),
            Self::UpdateMeasure => Box::pin(measures::update(context, &api_actor, arguments)),
            Self::ListThresholds => Box::pin(thresholds::list(context, &api_actor, arguments)),
            Self::CreateThreshold => Box::pin(thresholds::create(context, &api_actor, arguments)),
            Self::ViewThreshold => Box::pin(thresholds::view(context, &api_actor, arguments)),
            Self::UpdateThreshold => Box::pin(thresholds::update(context, &api_actor, arguments)),
            Self::ListAlerts => Box::pin(alerts::list(context, &api_actor, arguments)),
            Self::ViewAlert => Box::pin(alerts::view(context, &api_actor, arguments)),
            Self::UpdateAlert => Box::pin(alerts::update(context, &api_actor, arguments)),
            Self::ListChangepoints => Box::pin(changepoints::list(context, &api_actor, arguments)),
            Self::ViewChangepoint => Box::pin(changepoints::view(context, &api_actor, arguments)),
            Self::UpdateChangepoint => {
                Box::pin(changepoints::update(context, &api_actor, arguments))
            },
            Self::QueryPerf => Box::pin(perf::query(context, &api_actor, arguments)),
            Self::ListPlots => Box::pin(plots::list(context, &api_actor, arguments)),
            Self::CreatePlot => Box::pin(plots::create(context, &api_actor, arguments)),
            Self::ViewPlot => Box::pin(plots::view(context, &api_actor, arguments)),
            Self::UpdatePlot => Box::pin(plots::update(context, &api_actor, arguments)),
            Self::ListJobs => Box::pin(jobs::list(context, &api_actor, arguments)),
            Self::ViewJob => Box::pin(jobs::view(log, context, &api_actor, arguments)),
            Self::SearchDocs => Box::pin(docs::search(log, context, arguments)),
            Self::ReadDocs => Box::pin(docs::read(log, context, arguments)),
        };
        future.await
    }
}

/// What a tool does to the project, from which its MCP annotations follow.
#[derive(Debug, Clone, Copy)]
enum ToolKind {
    Read,
    Create,
    Update,
    /// Adds a report, and may replace threshold models and the branch head.
    Report,
    /// An update that may reset the branch head, which starts a new head on every call without an idempotency key.
    Reset,
    /// A report that may also run a job, pulling its image from an outside registry
    /// and sending its callback to an outside URL.
    Run,
}

impl ToolKind {
    const fn access(self) -> ToolAccess {
        match self {
            Self::Read => ToolAccess::Read,
            Self::Create | Self::Update | Self::Report | Self::Reset | Self::Run => {
                ToolAccess::Write
            },
        }
    }

    /// Anyone may read a public project, but only a signed-in caller may write.
    const fn anonymous(self) -> Anonymous {
        match self {
            Self::Read => Anonymous::Allowed,
            Self::Create | Self::Update | Self::Report | Self::Reset | Self::Run => {
                Anonymous::Refused
            },
        }
    }

    fn annotations(self, title: &str) -> ToolAnnotations {
        let annotations = ToolAnnotations::with_title(title)
            .read_only(matches!(self.access(), ToolAccess::Read))
            .open_world(true);
        match self {
            Self::Read => annotations.destructive(false).idempotent(true),
            Self::Create => annotations.destructive(false).idempotent(false),
            Self::Update => annotations.destructive(true).idempotent(true),
            Self::Report | Self::Reset | Self::Run => {
                annotations.destructive(true).idempotent(false)
            },
        }
    }
}

/// What a tool may do to a project: its read-only hint and the OAuth scope it needs both follow.
#[derive(Debug, Clone, Copy, strum::EnumIter)]
pub enum ToolAccess {
    Read,
    Write,
}

impl ToolAccess {
    pub const fn scope(self) -> OAuthScope {
        match self {
            Self::Read => OAuthScope::ProjectsRead,
            Self::Write => OAuthScope::ProjectsWrite,
        }
    }

    /// The scopes a client signs in with to use a tool: a tool that writes also reads.
    pub fn sign_in_scopes(self) -> OAuthScopes {
        match self {
            Self::Read => iter::once(Self::Read.scope()).collect(),
            Self::Write => [Self::Read.scope(), Self::Write.scope()]
                .into_iter()
                .collect(),
        }
    }
}

/// Whether an anonymous caller can use a tool.
#[derive(Debug, Clone, Copy)]
pub enum Anonymous {
    Allowed,
    Refused,
}

/// A boxed tool call future, keeping the dispatch future small.
type ToolFuture<'a> =
    std::pin::Pin<Box<dyn Future<Output = Result<CallToolResult, HttpError>> + Send + 'a>>;

/// Deserialize tool arguments, mirroring the REST layer's `400 Bad Request`
/// for malformed input.
fn parse_input<T>(arguments: Value) -> Result<T, HttpError>
where
    T: serde::de::DeserializeOwned,
{
    serde_json::from_value(arguments).map_err(|err| {
        api_error(
            ErrorCode::ToolArgumentsInvalid,
            format!("Invalid tool arguments: {err}"),
        )
    })
}

/// Generate a self-contained JSON Schema for a tool's input or output type.
/// Subschemas are inlined because MCP clients do not resolve `$ref`s
/// against a `definitions` map. A recursive type would still need one,
/// so tool input and output types must not be recursive.
/// Generation cannot fail for the concrete tool types; the
/// `tool_specs_have_object_schemas` test guards that every schema is a
/// valid object schema, so the empty-object fallback is unreachable in practice.
fn json_schema<T>() -> Arc<JsonObject>
where
    T: JsonSchema,
{
    let settings = schemars::r#gen::SchemaSettings::draft07()
        .with(|settings| {
            settings.inline_subschemas = true;
        })
        .with_visitor(NullableEnum);
    let schema = settings.into_generator().into_root_schema_for::<T>();
    if let Ok(Value::Object(object)) = serde_json::to_value(schema.schema) {
        Arc::new(object)
    } else {
        debug_assert!(false, "Failed to generate JSON Schema object");
        Arc::new(JsonObject::new())
    }
}

/// An inlined optional enum gets `null` added to its `type` but not to its `enum`,
/// so the schema would reject the `null` that `None` serializes to.
#[derive(Debug, Clone)]
struct NullableEnum;

impl Visitor for NullableEnum {
    fn visit_schema_object(&mut self, schema: &mut SchemaObject) {
        visit_schema_object(self, schema);
        if let Some(instance_type) = &schema.instance_type
            && instance_type.contains(&InstanceType::Null)
            && let Some(values) = &mut schema.enum_values
            && !values.contains(&Value::Null)
        {
            values.push(Value::Null);
        }
    }
}

/// A successful tool result carrying the same JSON the REST endpoint returns.
fn json_result<T>(json: &T) -> Result<CallToolResult, HttpError>
where
    T: Serialize,
{
    let value = serde_json::to_value(json).map_err(|e| {
        bencher_schema::error::internal_error(format!("Failed to serialize result: {e}"))
    })?;
    Ok(success_result(value))
}

/// A successful result that is Markdown alone. A client gives a model the structured content in
/// place of the text where a result has both, and there the Markdown is one line of escaped JSON.
fn markdown_result(markdown: String) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(markdown)])
}

/// A successful list result. The REST endpoints return the total count in the
/// `X-Total-Count` header; tools have no headers, so it rides in the body.
fn list_result<T>(data: T, total_count: TotalCount) -> Result<CallToolResult, HttpError>
where
    T: Serialize,
{
    json_result(&ListOutput { data, total_count })
}

fn success_result(value: Value) -> CallToolResult {
    // MCP `structuredContent` must be a JSON object;
    // every tool returns one today and new tools must too
    debug_assert!(
        value.is_object(),
        "MCP structuredContent must be a JSON object"
    );
    // The result is deliberately carried twice, as text content and as
    // structured content, per the MCP compatibility recommendation:
    // clients that predate structured content only read the text block.
    // This roughly doubles the payload for large results; revisit if
    // response sizes become a problem in practice.
    let mut result = CallToolResult::success(vec![ContentBlock::text(value.to_string())]);
    result.structured_content = Some(value);
    result
}

#[derive(Serialize, JsonSchema)]
struct ListOutput<T> {
    data: T,
    total_count: TotalCount,
}

/// Map an `HttpError` to a tool error, exposing only the status code and the
/// user-facing external message (never `internal_message`).
pub fn error_result(err: &HttpError) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(error_text(err))])
}

/// [`error_result`] with what the caller does next below it.
pub fn error_result_with_next_step(err: &HttpError, next_step: &str) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(format!(
        "{error}\n\n{next_step}",
        error = error_text(err)
    ))])
}

fn error_text(err: &HttpError) -> String {
    let code = err
        .error_code
        .as_deref()
        .map_or_else(String::new, |code| format!("\nError Code: {code}"));
    format!(
        "{status}: {message}{code}",
        status = err.status_code.as_u16(),
        message = err.external_message,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    // Kills a tool error that drops the API's error code.
    #[test]
    fn error_result_carries_the_code() {
        let result = super::error_result(&bencher_schema::error::api_error(
            bencher_schema::error::ErrorCode::InvalidQuery,
            "bad query",
        ));
        let text = serde_json::to_string(&result).unwrap();
        assert!(text.contains("400: bad query"), "{text}");
        assert!(text.contains("Error Code: invalid_query"), "{text}");
    }

    use serde_json::Value;
    use strum::IntoEnumIterator as _;

    use super::{McpTool, json_schema};

    #[test]
    fn tool_names_round_trip_and_are_unique() {
        let mut names = HashSet::new();
        for tool in McpTool::iter() {
            let name = tool.name();
            assert!(names.insert(name), "Duplicate tool name: {name}");
            assert!(
                McpTool::from_name(name).is_some(),
                "Tool name does not round trip: {name}"
            );
        }
        assert!(McpTool::from_name("no_such_tool").is_none());
    }

    #[test]
    fn optional_enum_schema_accepts_null() {
        #[derive(serde::Serialize, schemars::JsonSchema)]
        enum Sandbox {
            Firecracker,
        }
        #[derive(serde::Serialize, schemars::JsonSchema)]
        struct Spec {
            sandbox: Option<Sandbox>,
        }

        let schema = Value::Object(json_schema::<Spec>().as_ref().clone());
        for spec in [
            Spec {
                sandbox: Some(Sandbox::Firecracker),
            },
            Spec { sandbox: None },
        ] {
            let spec = serde_json::to_value(spec).expect("Failed to serialize spec");
            assert!(
                jsonschema::draft202012::is_valid(&schema, &spec),
                "{spec} does not match {schema}"
            );
        }
    }

    #[test]
    fn tool_specs_have_object_schemas() {
        let list = McpTool::list();
        assert_eq!(list.tools.len(), McpTool::iter().count());
        for tool in &list.tools {
            let name = &tool.name;
            assert!(
                tool.description.is_some(),
                "Tool is missing a description: {name}"
            );
            for schema in std::iter::once(&tool.input_schema).chain(&tool.output_schema) {
                assert_eq!(
                    schema.get("type").and_then(|t| t.as_str()),
                    Some("object"),
                    "Tool schema is not an object: {name}"
                );
                // MCP reads a schema without `$schema` as JSON Schema 2020-12
                let schema = Value::Object(schema.as_ref().clone());
                if let Err(error) = jsonschema::draft202012::new(&schema) {
                    panic!("Tool schema is not valid JSON Schema 2020-12: {name}: {error}");
                }
            }
        }
    }
}
