use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use bencher_endpoint::{CorsResponse, Endpoint, Get, ResponseOk};
#[cfg(feature = "plus")]
use bencher_json::SpecUuid;
use bencher_json::{
    BenchmarkUuid, BranchUuid, Clock, DateTime, GitHash, HeadUuid, JsonBenchmark, JsonBranch,
    JsonMeasure, JsonPerf, JsonPerfQuery, JsonTestbed, MeasureUuid, MetricName, MetricUuid,
    ParameterSet, ProjectResourceId, ReportUuid, TestbedUuid,
    project::{
        alert::JsonPerfAlert,
        boundary::JsonBoundary,
        head::{JsonVersion, VersionNumber},
        metric::JsonMetricTriple,
        perf::{
            JsonMetricEntry, JsonPerfBoundary, JsonPerfLine, JsonPerfMetrics, JsonPerfQueryParams,
        },
        report::Iteration,
        threshold::JsonThresholdModel,
    },
};
#[cfg(feature = "plus")]
use bencher_schema::model::spec::QuerySpec;
use bencher_schema::model::spec::SpecId;
use bencher_schema::{
    actor_conn,
    context::{ApiContext, DbConnection},
    error::{
        BencherResource, ErrorCode, api_error, resource_not_found_err, resource_not_found_error,
        with_auth_hint,
    },
    macros::sql::jsonb_length,
    model::{
        project::{
            QueryProject,
            benchmark::{BenchmarkId, QueryBenchmark},
            branch::{
                QueryBranch,
                head::{HeadId, QueryHead},
            },
            measure::{MeasureId, QueryMeasure},
            metric::{MetricId, QueryMetric},
            report::{ReportId, report_benchmark::ReportBenchmarkId},
            testbed::{QueryTestbed, TestbedId},
            threshold::{
                QueryThreshold, ThresholdId,
                alert::QueryAlert,
                boundary::QueryBoundary,
                model::{ModelId, QueryModel},
            },
            variant::{QueryVariant, VariantId},
        },
        user::actor::{ApiActor, PubProjectBearerToken},
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _, QueryDsl as _,
    RunQueryDsl as _, SelectableHelper as _, connection::DefaultLoadingMode,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    budget::{Budget, Part, within},
    choice::{
        AskedMetrics, Chosen, Group, LineRead, LineReads, LineRow, MetricOf, Names, Sought, Wanted,
        choose,
    },
    search::{ReportWindow, read_by_id, to_i64, unique},
};

// 4 weeks, a whole number of weeks so the window always spans the same weekday mix.
pub(crate) const DEFAULT_REPORT_HISTORY: Duration = Duration::from_hours(672);

/// A permutation is one (branch, testbed, benchmark, measure). A request is for the first of them.
const MAX_PERMUTATIONS: usize = 64;

/// A line is one variant of one benchmark, on one branch, one testbed, and one
/// measure. Only a line that comes back spends one of these.
const MAX_LINES: usize = 64;

/// A row is a metric and one threshold that checked it. Each one that comes back carries its whole
/// threshold and model, so a request has fewer of them than one for columns of values does.
const BUDGET: Budget = Budget {
    rows: 1 << 17,
    ..Budget::REQUEST
};

/// A row spends one more of the budget for each of this many bytes of its threshold's parameters,
/// which it returns.
const RETURNED_PER_ROW: usize = 1 << 9;

/// A threshold spends one more, once, for each part of its parameters of at most this many bytes.
/// The request holds them in many times as much memory, and most of all when they are sets of one
/// short key, of which such a part has at most four.
const HELD_PER_ROW: usize = 1 << 4;

/// The most that a threshold spends for that, which covers a filter of as many sets and keys as one
/// may have.
const MAX_HELD_ROWS: usize = 1 << 4;

#[derive(Deserialize, JsonSchema)]
pub struct ProjPerfParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/perf",
    tags = ["projects"]
}]
pub async fn proj_perf_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjPerfParams>,
    _query_params: Query<JsonPerfQueryParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// Query project performance metrics
///
/// Query the performance metrics for a project.
/// The query results are every permutation of each branch, testbed, benchmark, and measure.
/// Each permutation returns one line per variant of its benchmark,
/// narrowed by the `parameters` filter when one is given.
/// Only the first 8 entries of each dimension list are queried,
/// and only the first 8 entries of the `parameters` filter are read.
/// A `parameters` entry that is not a valid parameter set is dropped,
/// and when every entry is dropped there are no lines.
/// There is a limit of 64 permutations and 64 lines for a single request.
/// A permutation with nothing to plot returns no line,
/// but it still counts against the permutation limit.
/// There is also a limit of 131,072 metrics for a single request,
/// where a metric counts once for each threshold that checked it,
/// and once more for each 512 bytes of the `parameters` of that threshold,
/// and where each threshold counts once for each 16 bytes of its `parameters`, or part of them,
/// at most 16 times.
/// Only the first 65,536 variants of the benchmarks are read,
/// and their metrics are looked for in at most 32,768 reports.
/// The reports that have results of the benchmarks are read up to a limit of 65,536 for a single request,
/// where a report counts 6 times, and 2 more times for each of those results.
/// A query within these limits returns every metric.
/// A query over them shares them between its lines and sets `cut`,
/// and the metrics that a line has are then its newest, by when their reports ended.
/// To read further back, query again with an earlier `end_time`.
/// The same branch, head, testbed, spec, benchmark, and measure named twice is queried once.
/// If there is no `start_time`, then the last four weeks are queried,
/// back from the `end_time` when there is one and from now when there is not.
/// The response always states the window that was queried.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/perf",
    tags = ["projects"]
}]
pub async fn proj_perf_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjPerfParams>,
    query_params: Query<JsonPerfQueryParams>,
) -> Result<ResponseOk<JsonPerf>, HttpError> {
    // Second round of marshaling
    let json_perf_query = query_params
        .into_inner()
        .try_into()
        .map_err(|e| api_error(ErrorCode::InvalidQuery, e))?;

    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = get_inner(
        &rqctx.log,
        rqctx.context(),
        path_params.into_inner(),
        json_perf_query,
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::response_ok(json, api_actor.is_auth()))
}

pub async fn get_inner(
    log: &slog::Logger,
    context: &ApiContext,
    path_params: ProjPerfParams,
    json_perf_query: JsonPerfQuery,
    api_actor: &ApiActor,
) -> Result<JsonPerf, HttpError> {
    let project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    let end_time = json_perf_query.end_time;
    let start_time = json_perf_query
        .start_time
        .or_else(|| default_start_time(&context.clock, end_time));
    let query = JsonPerfQuery {
        start_time,
        ..json_perf_query
    };
    let (results, cut) = perf_lines(
        actor_conn!(context, api_actor),
        log,
        &project,
        &query,
        BUDGET,
    )?;

    let project = actor_conn!(context, api_actor, |conn| {
        let github = context.github_linking(conn)?;
        project.into_json(conn, github)?
    });
    Ok(JsonPerf {
        project,
        start_time,
        end_time,
        cut,
        results,
    })
}

/// A window that does not convert is left unset rather than an error.
fn default_start_time(clock: &Clock, end_time: Option<DateTime>) -> Option<DateTime> {
    let end = end_time.unwrap_or_else(|| clock.now());
    let history = i64::try_from(DEFAULT_REPORT_HISTORY.as_secs()).ok()?;
    DateTime::try_from(end.timestamp().saturating_sub(history)).ok()
}

/// The variants of one benchmark that a perf query plots.
///
/// The parameters filter is resolved here, in memory, so what reaches SQL is a
/// list of row identifiers and never a JSON predicate.
struct BenchmarkVariants {
    benchmark: QueryBenchmark,
    json: JsonBenchmark,
    /// The first variants, one more than the lines a request returns when there are more. Keyed by
    /// row identifier and therefore in creation order, so the empty variant every benchmark is
    /// born with comes first.
    variants: BTreeMap<VariantId, QueryVariant>,
}

/// The variants of each benchmark that a query names, and whether the limit left any out. A
/// benchmark that does not exist has no lines, rather than an error, so the other benchmarks of
/// the same query still return theirs.
fn benchmark_variants(
    conn: &mut DbConnection,
    log: &slog::Logger,
    project: &QueryProject,
    query: &JsonPerfQuery,
    limit: usize,
) -> Result<(HashMap<BenchmarkUuid, BenchmarkVariants>, bool), HttpError> {
    let parameters = query.parameters.as_deref();
    let mut benchmarks = Vec::<QueryBenchmark>::new();
    for benchmark_uuid in &query.benchmarks {
        match QueryBenchmark::from_uuid(conn, project.id, *benchmark_uuid) {
            Ok(benchmark) if benchmarks.iter().any(|named| named.id == benchmark.id) => {},
            Ok(benchmark) => benchmarks.push(benchmark),
            Err(e) => {
                slog::info!(log, "Skipping perf query for nonexistent benchmark UUID: {benchmark_uuid}"; "error" => %e);
            },
        }
    }
    let read = within(limit, &benchmarks, |benchmark, limit| {
        first_variants(conn, benchmark.id, parameters, limit)
    })
    .map_err(resource_not_found_err!(Variant, project))?;
    let cut = read.iter().any(|part| part.cut);
    let variants = benchmarks
        .into_iter()
        .zip(read)
        .map(|(benchmark, part)| {
            let variants = BenchmarkVariants {
                json: benchmark.clone().into_json_for_project(project),
                variants: part.read,
                benchmark,
            };
            (variants.benchmark.uuid, variants)
        })
        .collect();
    Ok((variants, cut))
}

/// The first variants that the parameters filter matches, of the `limit` read.
fn first_variants(
    conn: &mut DbConnection,
    benchmark_id: BenchmarkId,
    parameters: Option<&[ParameterSet]>,
    limit: usize,
) -> diesel::QueryResult<Part<BTreeMap<VariantId, QueryVariant>>> {
    let rows = schema::variant::table
        .filter(schema::variant::benchmark_id.eq(benchmark_id))
        // The order of the benchmark's own index, so the limit ends the read.
        .order(schema::variant::parameters)
        .limit(to_i64(limit).saturating_add(1))
        .select(QueryVariant::as_select())
        .load_iter::<QueryVariant, DefaultLoadingMode>(conn)?;
    let mut first = BTreeMap::new();
    let mut spent = 0;
    let mut cut = false;
    for variant in rows {
        if spent == limit {
            cut = true;
            break;
        }
        spent += 1;
        let variant = variant?;
        if parameters.is_none_or(|parameters| {
            parameters
                .iter()
                .any(|filter| filter.is_subset_of(&variant.parameters))
        }) {
            first.insert(variant.id, variant);
            if first.len() > MAX_LINES + 1 {
                first.pop_last();
            }
        }
    }
    Ok(Part {
        read: first,
        spent,
        cut,
    })
}

/// Every row of a permutation carries the same branch, testbed, and measure, so
/// they are resolved once per distinct value instead of read off every row.
struct DimensionCache<'r> {
    log: &'r slog::Logger,
    project: &'r QueryProject,
    branches: Resolved<(BranchUuid, Option<HeadUuid>), HeadId, JsonBranch>,
    testbeds: Resolved<(TestbedUuid, Option<SpecId>), TestbedId, JsonTestbed>,
    measures: Resolved<MeasureUuid, MeasureId, JsonMeasure>,
}

/// Each value a query names, by its row identifier and its JSON, or `None` when it names nothing.
type Resolved<Key, Id, Json> = HashMap<Key, Option<(Id, Json)>>;

impl<'r> DimensionCache<'r> {
    fn new(log: &'r slog::Logger, project: &'r QueryProject) -> Self {
        Self {
            log,
            project,
            branches: HashMap::new(),
            testbeds: HashMap::new(),
            measures: HashMap::new(),
        }
    }

    /// Resolves the head the query names, which is the branch's current head when it names none.
    fn branch(
        &mut self,
        conn: &mut DbConnection,
        branch_uuid: BranchUuid,
        head_uuid: Option<HeadUuid>,
    ) -> Option<(HeadId, JsonBranch)> {
        let Self {
            log,
            project,
            branches,
            ..
        } = self;
        branches
            .entry((branch_uuid, head_uuid))
            .or_insert_with(|| {
                match branch_json(conn, project, branch_uuid, head_uuid) {
                    Ok(branch) => Some(branch),
                    Err(e) => {
                        slog::info!(log, "Skipping perf query for unresolved branch UUID: {branch_uuid}"; "error" => %e);
                        None
                    },
                }
            })
            .clone()
    }

    fn testbed(
        &mut self,
        conn: &mut DbConnection,
        testbed_uuid: TestbedUuid,
        spec_id: Option<SpecId>,
    ) -> Option<(TestbedId, JsonTestbed)> {
        let Self {
            log,
            project,
            testbeds,
            ..
        } = self;
        testbeds
            .entry((testbed_uuid, spec_id))
            .or_insert_with(|| {
                match QueryTestbed::from_uuid(conn, project.id, testbed_uuid).and_then(|testbed| {
                    let testbed_id = testbed.id;
                    let json = testbed.into_json_for_spec(conn, project, spec_id)?;
                    Ok((testbed_id, json))
                }) {
                    Ok(testbed) => Some(testbed),
                    Err(e) => {
                        slog::info!(log, "Skipping perf query for unresolved testbed UUID: {testbed_uuid}"; "error" => %e);
                        None
                    },
                }
            })
            .clone()
    }

    fn measure(
        &mut self,
        conn: &mut DbConnection,
        measure_uuid: MeasureUuid,
    ) -> Option<(MeasureId, JsonMeasure)> {
        let Self {
            log,
            project,
            measures,
            ..
        } = self;
        measures
            .entry(measure_uuid)
            .or_insert_with(|| {
                match QueryMeasure::from_uuid(conn, project.id, measure_uuid) {
                    Ok(measure) => Some((measure.id, measure.into_json_for_project(project))),
                    Err(e) => {
                        slog::info!(log, "Skipping perf query for unresolved measure UUID: {measure_uuid}"; "error" => %e);
                        None
                    },
                }
            })
            .clone()
    }
}

/// A missing head, or a head on another branch, has no lines.
fn branch_json(
    conn: &mut DbConnection,
    project: &QueryProject,
    branch_uuid: BranchUuid,
    head_uuid: Option<HeadUuid>,
) -> Result<(HeadId, JsonBranch), HttpError> {
    let branch = QueryBranch::from_uuid(conn, project.id, branch_uuid)?;
    let head = if let Some(head_uuid) = head_uuid {
        QueryHead::from_uuid(conn, project.id, head_uuid)?
    } else {
        let head_id = branch.head_id.ok_or_else(|| {
            resource_not_found_error(BencherResource::Head, (project, branch_uuid), "no head")
        })?;
        QueryHead::get(conn, head_id)?
    };
    if head.branch_id != branch.id {
        return Err(resource_not_found_error(
            BencherResource::Head,
            (project, branch_uuid),
            "head is on another branch",
        ));
    }
    let json = branch.into_json_for_head(conn, project, &head, None)?;
    Ok((head.id, json))
}

#[cfg(feature = "plus")]
enum QueriedSpec {
    Spec(Option<SpecId>),
    Missing,
}

/// A spec that does not exist skips its permutation rather than failing the query.
#[cfg(feature = "plus")]
fn queried_spec(
    conn: &mut DbConnection,
    log: &slog::Logger,
    spec_uuid: Option<SpecUuid>,
) -> QueriedSpec {
    let Some(spec_uuid) = spec_uuid else {
        return QueriedSpec::Spec(None);
    };
    match QuerySpec::from_uuid(conn, spec_uuid) {
        Ok(spec) => QueriedSpec::Spec(Some(spec.id)),
        Err(e) => {
            slog::info!(log, "Skipping perf query for nonexistent spec UUID: {spec_uuid}"; "error" => %e);
            QueriedSpec::Missing
        },
    }
}

/// The lines of a query in the order of its permutations, and whether the budget left out any
/// metric of theirs, or any variant or report that may have one.
fn perf_lines(
    conn: &mut DbConnection,
    log: &slog::Logger,
    project: &QueryProject,
    query: &JsonPerfQuery,
    budget: Budget,
) -> Result<(Vec<JsonPerfLine>, bool), HttpError> {
    let (variants, variants_cut) = benchmark_variants(conn, log, project, query, budget.variants)?;
    let permutations = permutations(conn, log, project, query, &variants);
    let window = ReportWindow::new(
        unique(
            permutations
                .iter()
                .map(|permutation| permutation.testbed_id),
        ),
        // A start time left unset is before every report.
        query.start_time.unwrap_or_default(),
        query.end_time,
        None,
    );
    let (points, cut) = read_points(conn, window, &permutations, budget)
        .map_err(resource_not_found_err!(Metric, project))?;
    let thresholds = ThresholdModels::read(conn, project, points.iter().flatten())
        .map_err(resource_not_found_err!(Threshold, project))?;
    let lines = permutations
        .iter()
        .zip(points)
        .flat_map(|(permutation, rows)| permutation.lines(rows, &thresholds))
        .collect();
    Ok((lines, cut || variants_cut))
}

/// One branch, testbed, benchmark, and measure, with what their lines return.
struct Permutation<'v> {
    branch: JsonBranch,
    testbed: JsonTestbed,
    measure: JsonMeasure,
    variants: &'v BenchmarkVariants,
    head_id: HeadId,
    testbed_id: TestbedId,
    spec_id: Option<SpecId>,
    measure_id: MeasureId,
}

/// The first permutations of a query, each once. One with a dimension that does not resolve has no
/// line rather than an error, but it is still one of them.
fn permutations<'v>(
    conn: &mut DbConnection,
    log: &slog::Logger,
    project: &QueryProject,
    query: &JsonPerfQuery,
    variants: &'v HashMap<BenchmarkUuid, BenchmarkVariants>,
) -> Vec<Permutation<'v>> {
    let JsonPerfQuery {
        branches,
        heads,
        testbeds,
        #[cfg(feature = "plus")]
        specs,
        benchmarks,
        parameters: _,
        measures,
        start_time: _,
        end_time: _,
    } = query;
    let mut permutations = Vec::new();
    let mut queried = HashSet::new();
    let mut dimensions_cache = DimensionCache::new(log, project);
    // It is okay to use `zip` because `JsonPerfQuery` guarantees that the lengths are the same.
    for (branch_uuid, head_uuid) in branches.iter().zip(heads.iter()) {
        #[cfg(feature = "plus")]
        let mut specs = specs.iter();
        for testbed_uuid in testbeds {
            #[cfg(feature = "plus")]
            let QueriedSpec::Spec(spec_id) =
                queried_spec(conn, log, specs.next().copied().flatten())
            else {
                continue;
            };
            #[cfg(not(feature = "plus"))]
            let spec_id: Option<SpecId> = None;

            // A benchmark whose every variant the filter excludes is not queried.
            for variants in benchmarks
                .iter()
                .filter_map(|benchmark_uuid| variants.get(benchmark_uuid))
                .filter(|variants| !variants.variants.is_empty())
            {
                for measure_uuid in measures {
                    if queried.len() == MAX_PERMUTATIONS {
                        return permutations;
                    }
                    if !queried.insert((
                        *branch_uuid,
                        *head_uuid,
                        *testbed_uuid,
                        spec_id,
                        variants.benchmark.uuid,
                        *measure_uuid,
                    )) {
                        continue;
                    }
                    let (
                        Some((head_id, branch)),
                        Some((testbed_id, testbed)),
                        Some((measure_id, measure)),
                    ) = (
                        dimensions_cache.branch(conn, *branch_uuid, *head_uuid),
                        dimensions_cache.testbed(conn, *testbed_uuid, spec_id),
                        dimensions_cache.measure(conn, *measure_uuid),
                    )
                    else {
                        continue;
                    };
                    permutations.push(Permutation {
                        branch,
                        testbed,
                        measure,
                        variants,
                        head_id,
                        testbed_id,
                        spec_id,
                        measure_id,
                    });
                }
            }
        }
    }
    permutations
}

/// The rows of each permutation's lines, for the first lines of them all, and whether the budget left
/// out any that they may have.
fn read_points(
    conn: &mut DbConnection,
    window: ReportWindow,
    permutations: &[Permutation<'_>],
    budget: Budget,
) -> diesel::QueryResult<(Vec<Vec<PerfRow>>, bool)> {
    let of_benchmarks = || permutations.iter().map(|permutation| permutation.variants);
    let variant_ids =
        unique(of_benchmarks().flat_map(|variants| variants.variants.keys().copied()));
    let wanted = Wanted {
        window,
        head_ids: unique(permutations.iter().map(|permutation| permutation.head_id)),
        testbeds: unique(permutations.iter().map(Permutation::testbed)),
        sought: Sought::new(
            Some(variant_ids.clone()),
            unique(of_benchmarks().map(|variants| variants.benchmark.id)),
        ),
    };
    let mut points = Vec::new();
    points.resize_with(permutations.len(), Vec::new);
    let Some(chosen) = choose(conn, vec![wanted], budget)?.pop() else {
        return Ok((points, false));
    };

    let mut names = Names::default();
    let FirstLines { lines, held, cut } = FirstLines::read(
        conn,
        permutations,
        &chosen,
        &variant_ids,
        budget,
        &mut names,
    )?;
    let reads = lines
        .iter()
        .map(|(position, variant_id)| {
            let permutation = permutations.get(*position);
            LineRead {
                of: permutation
                    .and_then(|permutation| permutation.group(&chosen, *variant_id))
                    .zip(Some(*variant_id)),
                metrics: permutation
                    .map(|permutation| (permutation.measure_id, None))
                    .into_iter()
                    .collect(),
            }
        })
        .collect::<Vec<_>>();
    let reads = LineReads::new(&chosen, held.as_deref(), &reads, &mut names);
    // The request holds a threshold once, whichever lines it checked.
    let mut thresholds = HashSet::new();
    let read = reads.rows(
        conn,
        budget.rows,
        &mut names,
        checked_metrics,
        |rows, limit| {
            let mut held = HashSet::new();
            let sizes = rows.iter().map(|LineRow { row, .. }| {
                row.size(|threshold_id| {
                    !thresholds.contains(&threshold_id) && held.insert(threshold_id)
                })
            });
            let size = sizes.sum::<usize>();
            (size <= limit).then(|| {
                thresholds.extend(held);
                size
            })
        },
    )?;

    let report_of = |metric: MetricOf| Some(chosen.report_of(metric.result)?.0);
    let report_ids = read.read.iter().filter_map(|row| report_of(row.metric));
    let reports = perf_reports(conn, report_ids.collect())?;
    for LineRow {
        line, metric, row, ..
    } in read.read
    {
        let permutation = lines.get(line).map(|(permutation, _)| *permutation);
        let rows = permutation.and_then(|permutation| points.get_mut(permutation));
        let report = report_of(metric).and_then(|report_id| reports.get(&report_id));
        if let (Some(rows), Some(report)) = (rows, report) {
            rows.push(PerfRow {
                variant_id: metric.variant_id,
                iteration: metric.iteration,
                report: report.clone(),
                checked: row,
            });
        }
    }
    Ok((points, cut || read.cut))
}

/// The first lines of a query, which are as many as a request returns.
struct FirstLines {
    /// Each by where its permutation stands, and its variant.
    lines: Vec<(usize, VariantId)>,
    /// Every metric of the permutations, by its result, while they are few enough to hold.
    held: Option<Vec<MetricOf>>,
    /// Whether the budget left out any metric that they, or a line before them, may have.
    cut: bool,
}

impl FirstLines {
    fn read(
        conn: &mut DbConnection,
        permutations: &[Permutation<'_>],
        chosen: &Chosen,
        variant_ids: &[VariantId],
        budget: Budget,
        names: &mut Names,
    ) -> diesel::QueryResult<Self> {
        let mut groups = Vec::new();
        let mut by_group = HashMap::<_, Vec<_>>::new();
        for (position, permutation) in permutations.iter().enumerate() {
            let measure_id = permutation.measure_id;
            for variant_id in permutation.variants.variants.keys() {
                if let Some(group) = permutation.group(chosen, *variant_id) {
                    groups.push(group);
                    let line = (group, *variant_id, measure_id);
                    by_group.entry(line).or_default().push(position);
                }
            }
        }
        let groups = unique(groups.into_iter());

        let measure_ids = unique(
            permutations
                .iter()
                .map(|permutation| permutation.measure_id),
        );
        let asked = AskedMetrics {
            measure_ids: &measure_ids,
            variant_ids: Some(variant_ids),
            names: None,
        };
        let limits = (budget.names, budget.rows);
        let Part { read, cut, .. } = chosen.every_metric(
            conn,
            &groups,
            asked,
            limits,
            names,
            |reported: &mut HashSet<_>, metric| {
                for group in chosen.reading(metric.result) {
                    let line = (group, metric.variant_id, metric.measure_id);
                    let positions = by_group.get(&line).into_iter().flatten();
                    let lines = positions.map(|position| (*position, metric.variant_id));
                    reported.extend(lines);
                }
            },
        )?;
        let (reported, held) = read;

        let mut lines = Vec::new();
        for (position, permutation) in permutations.iter().enumerate() {
            let first = MAX_LINES - lines.len();
            for variant_id in permutation.variants.variants.keys().take(first) {
                let line = (position, *variant_id);
                if reported.iter().any(|reported| reported.contains(&line)) {
                    lines.push(line);
                }
            }
        }
        Ok(Self {
            lines,
            held,
            cut: cut || groups.iter().any(|group| chosen.is_cut(*group)),
        })
    }
}

impl Permutation<'_> {
    fn testbed(&self) -> (TestbedId, Option<SpecId>) {
        (self.testbed_id, self.spec_id)
    }

    /// The group of the line of a variant.
    fn group(&self, chosen: &Chosen, variant_id: VariantId) -> Option<Group> {
        let results = (variant_id, self.variants.benchmark.id);
        chosen.group(self.head_id, self.testbed(), results)
    }

    /// The lines of the rows, by variant in creation order, each with its points in plot order.
    fn lines(&self, mut rows: Vec<PerfRow>, thresholds: &ThresholdModels) -> Vec<JsonPerfLine> {
        rows.sort_by_key(PerfRow::plot_order);
        let mut lines = Vec::new();
        let mut rows = rows.into_iter().peekable();
        while let Some(variant_id) = rows.peek().map(|row| row.variant_id) {
            let mut metrics = Vec::new();
            while let Some(first) = rows.next_if(|row| row.variant_id == variant_id) {
                let id = first.report_benchmark_id();
                let mut point = PendingMetric::new(first, thresholds);
                while let Some(row) = rows.next_if(|row| row.report_benchmark_id() == id) {
                    point.push(row.checked, thresholds);
                }
                metrics.push(point.into_json());
            }
            let Some(variant) = self.variants.variants.get(&variant_id) else {
                debug_assert!(false, "the queried variant is one of the matched ones");
                continue;
            };
            lines.push(JsonPerfLine {
                branch: self.branch.clone(),
                testbed: self.testbed.clone(),
                benchmark: self.variants.json.clone(),
                variant: variant
                    .clone()
                    .into_json_for_benchmark(&self.variants.benchmark),
                measure: self.measure.clone(),
                metrics,
            });
        }
        lines
    }
}

/// Some metrics, once for each threshold that checked them, and at most `limit` rows. Thresholds and
/// models are the same on very many rows, so they are read once each.
fn checked_metrics(
    conn: &mut DbConnection,
    metric_ids: &[MetricId],
    limit: usize,
) -> diesel::QueryResult<Vec<(MetricId, CheckedMetric)>> {
    let rows = schema::metric::table
        // Keep these joins flat with explicit `ON` clauses. SQLite cannot flatten a compound right
        // operand of an outer join, so nesting the threshold and the alert inside the boundary join
        // makes it scan the whole boundary table once per request.
        .left_join(schema::boundary::table.on(schema::boundary::metric_id.eq(schema::metric::id)))
        .left_join(
            schema::threshold::table.on(schema::threshold::id.eq(schema::boundary::threshold_id)),
        )
        .left_join(schema::alert::table.on(schema::alert::boundary_id.eq(schema::boundary::id)))
        .filter(schema::metric::id.eq_any(metric_ids))
        .limit(to_i64(limit))
        .select((
            QueryMetric::as_select(),
            Option::<QueryBoundary>::as_select(),
            jsonb_length(schema::threshold::parameters.nullable()),
            Option::<QueryAlert>::as_select(),
        ))
        .load::<CheckedMetric>(conn)?;
    Ok(rows.into_iter().map(|row| (row.metric.id, row)).collect())
}

/// Some reports with their versions.
fn perf_reports(
    conn: &mut DbConnection,
    report_ids: HashSet<ReportId>,
) -> diesel::QueryResult<HashMap<ReportId, PerfReport>> {
    read_by_id(report_ids, |ids| {
        let reports = schema::report::table
            .inner_join(
                schema::version::table.on(schema::version::id.eq(schema::report::version_id)),
            )
            .filter(schema::report::id.eq_any(ids))
            .select((
                schema::report::id,
                (
                    schema::report::uuid,
                    schema::report::start_time,
                    schema::report::end_time,
                    schema::version::number,
                    schema::version::hash,
                ),
            ))
            .load::<(ReportId, PerfReport)>(conn)?;
        Ok(reports)
    })
}

/// A metric with one of the thresholds that checked it.
#[derive(Clone, diesel::Queryable)]
struct CheckedMetric {
    metric: QueryMetric,
    boundary: Option<QueryBoundary>,
    /// The bytes of the threshold's parameters.
    parameters: Option<i32>,
    alert: Option<QueryAlert>,
}

impl CheckedMetric {
    /// What the row spends of the budget. It returns its threshold with all of its parameters, which
    /// the request holds once for every row of the threshold, so only for one that `is_new`.
    fn size<F: FnMut(ThresholdId) -> bool>(&self, mut is_new: F) -> usize {
        let (Some(boundary), Some(parameters)) = (&self.boundary, &self.parameters) else {
            return 1;
        };
        let parameters = usize::try_from(*parameters).unwrap_or_default();
        let held = if is_new(boundary.threshold_id) {
            parameters.div_ceil(HELD_PER_ROW).min(MAX_HELD_ROWS)
        } else {
            0
        };
        1 + parameters.div_euclid(RETURNED_PER_ROW) + held
    }
}

/// A report by when it ran, and its version.
type PerfReport = (
    ReportUuid,
    DateTime,
    DateTime,
    VersionNumber,
    Option<GitHash>,
);

/// One metric of a point, with one of the thresholds that checked it.
struct PerfRow {
    variant_id: VariantId,
    iteration: Iteration,
    report: PerfReport,
    checked: CheckedMetric,
}

impl PerfRow {
    /// The point that the row is part of.
    fn report_benchmark_id(&self) -> ReportBenchmarkId {
        self.checked.metric.report_benchmark_id
    }

    /// By variant in creation order, then by the version number, so that the oldest version is
    /// first. Because multiple reports can use the same version (via git hash), by the start time
    /// next. Then within a report by the iteration number, and finally by the report benchmark.
    fn plot_order(&self) -> (VariantId, u32, i64, u32, ReportBenchmarkId) {
        let (_, start_time, _, version_number, _) = self.report;
        (
            self.variant_id,
            version_number.0,
            start_time.timestamp(),
            self.iteration.0,
            self.report_benchmark_id(),
        )
    }
}

/// Each threshold as it stood with the model that a check used, and whether it is a bare one.
struct ThresholdModels(HashMap<ModelId, (bool, Arc<JsonThresholdModel>)>);

impl ThresholdModels {
    fn read<'r, I: Iterator<Item = &'r PerfRow>>(
        conn: &mut DbConnection,
        project: &QueryProject,
        rows: I,
    ) -> diesel::QueryResult<Self> {
        let (model_ids, threshold_ids): (HashSet<_>, HashSet<_>) = rows
            .filter_map(|row| row.checked.boundary.as_ref())
            .map(|boundary| (boundary.model_id, boundary.threshold_id))
            .unzip();
        let thresholds: HashMap<_, _> = read_by_id(threshold_ids, |ids| {
            let thresholds = schema::threshold::table
                .filter(schema::threshold::id.eq_any(ids))
                .select(QueryThreshold::as_select())
                .load::<QueryThreshold>(conn)?;
            Ok(thresholds
                .into_iter()
                .map(|threshold| (threshold.id, threshold)))
        })?;
        read_by_id(model_ids, |ids| {
            let models = schema::model::table
                .filter(schema::model::id.eq_any(ids))
                .select(QueryModel::as_select())
                .load::<QueryModel>(conn)?;
            Ok(models.into_iter().filter_map(|model| {
                let threshold = thresholds.get(&model.threshold_id)?.clone();
                let is_bare = threshold.is_bare();
                let json = threshold.into_threshold_model_json_for_project(project, model);
                Some((model.id, (is_bare, Arc::new(json))))
            }))
        })
        .map(Self)
    }

    /// The check of a row, and whether the threshold is a bare one.
    fn check(
        &self,
        boundary: QueryBoundary,
        alert: Option<QueryAlert>,
    ) -> Option<(bool, JsonPerfBoundary)> {
        let (is_bare, threshold) = self.0.get(&boundary.model_id)?;
        let check = JsonPerfBoundary {
            threshold: Arc::clone(threshold),
            boundary: boundary.into_json(),
            alert: alert.map(QueryAlert::into_perf_json),
        };
        Some((*is_bare, check))
    }
}

/// The deprecated metric triple needs the `value`, `lower_value`, and `upper_value`
/// rows together, which is only true once the last row has been read.
struct PendingMetric {
    report: ReportUuid,
    iteration: Iteration,
    start_time: DateTime,
    end_time: DateTime,
    version: JsonVersion,
    /// The identifier the deprecated metric triple carries.
    value_uuid: Option<MetricUuid>,
    metrics: BTreeMap<MetricName, JsonMetricEntry>,
    bare_check: Option<JsonPerfBoundary>,
}

impl PendingMetric {
    /// The point of a row.
    fn new(row: PerfRow, thresholds: &ThresholdModels) -> Self {
        let PerfRow {
            variant_id: _,
            iteration,
            report: (report, start_time, end_time, number, hash),
            checked,
        } = row;
        let mut point = Self {
            report,
            iteration,
            start_time,
            end_time,
            version: JsonVersion { number, hash },
            value_uuid: None,
            metrics: BTreeMap::new(),
            bare_check: None,
        };
        point.push(checked, thresholds);
        point
    }

    fn push(&mut self, checked: CheckedMetric, thresholds: &ThresholdModels) {
        let CheckedMetric {
            metric,
            boundary,
            parameters: _,
            alert,
        } = checked;
        let QueryMetric {
            id: _,
            uuid,
            report_benchmark_id: _,
            measure_id: _,
            name,
            value,
        } = metric;

        if name == MetricName::value() {
            self.value_uuid = Some(uuid);
        }

        let check = boundary.and_then(|boundary| thresholds.check(boundary, alert));
        if let Some((true, check)) = &check {
            self.bare_check = Some(check.clone());
        }

        // A metric repeats across rows only when several thresholds checked it.
        let entry = self.metrics.entry(name).or_insert(JsonMetricEntry {
            value: value.into(),
            boundaries: None,
        });
        if let Some((_, check)) = check {
            // Most metrics have one check, and a request holds very many of them.
            entry
                .boundaries
                .get_or_insert_with(|| Vec::with_capacity(1))
                .push(check);
        }
    }

    /// A measure with no `value` metric is still a point, but it has no deprecated
    /// metric triple.
    fn into_json(self) -> JsonPerfMetrics {
        let Self {
            report,
            iteration,
            start_time,
            end_time,
            version,
            value_uuid,
            mut metrics,
            bare_check,
        } = self;

        for entry in metrics.values_mut() {
            if let Some(boundaries) = entry.boundaries.as_mut() {
                boundaries.sort_by_key(|check| check.threshold.uuid);
            }
        }

        let value = metrics.get(&MetricName::value());
        let metric = value_uuid.zip(value).map(|(uuid, value)| JsonMetricTriple {
            uuid,
            value: value.value,
            lower_value: metrics
                .get(&MetricName::lower_value())
                .map(|entry| entry.value),
            upper_value: metrics
                .get(&MetricName::upper_value())
                .map(|entry| entry.value),
        });
        let (threshold, boundary, alert) = deprecated_check(bare_check);

        JsonPerfMetrics {
            report,
            iteration,
            start_time,
            end_time,
            version,
            metrics,
            metric,
            threshold,
            boundary,
            alert,
        }
    }
}

type DeprecatedCheck = (
    Option<Arc<JsonThresholdModel>>,
    Option<JsonBoundary>,
    Option<JsonPerfAlert>,
);

fn deprecated_check(bare_check: Option<JsonPerfBoundary>) -> DeprecatedCheck {
    let Some(JsonPerfBoundary {
        threshold,
        boundary,
        alert,
    }) = bare_check
    else {
        return (None, None, None);
    };
    (Some(threshold), Some(boundary), alert)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bencher_json::{DateTime, HeadUuid, JsonPerfQuery, project::perf::JsonPerfLine};
    use bencher_schema::schema;
    use diesel::{QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _};

    use super::{BUDGET, Budget, MAX_LINES, benchmark_variants, perf_lines};
    use crate::test_db::{On, Plotted};

    /// The lines from the first second on, and whether the budget left out any of their points.
    fn read(
        plotted: &mut Plotted,
        query: &JsonPerfQuery,
        budget: Budget,
    ) -> (Vec<JsonPerfLine>, bool) {
        let query = JsonPerfQuery {
            start_time: Some(DateTime::try_from(0).unwrap()),
            ..query.clone()
        };
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let Plotted { conn, project, .. } = plotted;
        perf_lines(conn, &log, project, &query, budget).unwrap()
    }

    /// Each line with the seconds of its points, as [`read`].
    fn lines(
        plotted: &mut Plotted,
        query: &JsonPerfQuery,
        budget: Budget,
    ) -> (Vec<(String, Vec<i64>)>, bool) {
        let (lines, cut) = read(plotted, query, budget);
        let lines = lines
            .iter()
            .map(|line| {
                let name = format!("{} {}", line.benchmark.name, line.variant.parameters);
                let points = line.metrics.iter();
                let seconds = points.map(|point| point.start_time.timestamp()).collect();
                (name, seconds)
            })
            .collect();
        (lines, cut)
    }

    fn line(benchmark: u32, size: u32, seconds: &[i64]) -> (String, Vec<i64>) {
        (
            format!(r#"benchmark-{benchmark} {{"size":{size}}}"#),
            seconds.to_vec(),
        )
    }

    // Kills: a limit that keeps the metrics SQLite reads first, one that returns the newest first,
    // and a line whose last point has only some of its checks.
    #[test]
    fn lines_over_the_budget_keep_their_newest_in_order() {
        let mut plotted = Plotted::new();
        plotted.report(1, &[(1, 1), (2, 1)]);
        plotted.threshold();
        plotted.threshold();
        for seconds in 2..=6 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let query = plotted.query.perf.clone();

        let budget = Budget { rows: 10, ..BUDGET };
        assert_eq!(
            lines(&mut plotted, &query, budget),
            (vec![line(1, 1, &[3, 4, 5, 6]), line(1, 2, &[1])], true),
            "four points of two checks in what the other line leaves"
        );
        assert_eq!(
            lines(&mut plotted, &query, BUDGET),
            (
                vec![line(1, 1, &[1, 2, 3, 4, 5, 6]), line(1, 2, &[1])],
                false
            )
        );
    }

    // Kills: a window walked to its start however many reports it holds, and one cut without a
    // sign.
    #[test]
    fn a_window_of_more_reports_than_the_budget_keeps_the_newest() {
        let mut plotted = Plotted::new();
        for seconds in [5, 1, 2, 3] {
            plotted.report(seconds, &[(1, 1)]);
        }
        let query = plotted.query.perf.clone();

        let budget = Budget {
            candidates: 2,
            ..BUDGET
        };
        // By version, as every line is, and not by when they ended.
        assert_eq!(
            lines(&mut plotted, &query, budget),
            (vec![line(1, 1, &[5, 3])], true)
        );
    }

    // Kills: permutations that each spend as much as one request may, and a query cut although it
    // is within the budget, such as for permutations that turn out to have no line.
    #[test]
    fn permutations_share_one_budget() {
        let mut plotted = Plotted::new();
        let mut query = plotted.query.perf.clone();
        query.benchmarks.push(plotted.benchmark());
        let second = On {
            benchmark: 2,
            ..On::FIRST
        };
        for seconds in 1..=8 {
            plotted.report(seconds, &[(1, 1)]);
        }
        for seconds in 9..=10 {
            plotted.report_on(second, seconds, &[(1, 1)]);
        }
        // 31 more pairs of permutations, whose branches and testbeds ran nothing.
        let mut wide = query.clone();
        for _ in 1..8 {
            wide.branches.push(plotted.branch());
            wide.heads.push(None);
        }
        for _ in 1..4 {
            wide.testbeds.push(plotted.testbed());
            #[cfg(feature = "plus")]
            wide.specs.push(None);
        }

        for (query, rows, reports, variants, first) in [
            (&query, 10, 10, 2, 1),
            (&query, 9, 10, 2, 2),
            // The newest 9 reports, of which 2 are the second benchmark's.
            (&query, 10, 9, 2, 2),
            // Each of the branches looks for the 10 results on the first testbed.
            (&wide, 10, 80, 2, 1),
            (&wide, 9, 80, 2, 2),
        ] {
            let budget = Budget {
                variants,
                candidates: reports,
                rows,
                ..BUDGET
            };
            let seconds = (first..=8).collect::<Vec<_>>();
            assert_eq!(
                lines(&mut plotted, query, budget),
                (vec![line(1, 1, &seconds), line(2, 1, &[9, 10])], first > 1),
                "{budget:?}"
            );
        }
    }

    /// Six points of one line, each checked by one of `thresholds` thresholds as it stood with one of
    /// `models` models, and each threshold with these parameters.
    fn checked(thresholds: i32, models: i32, parameters: &str) -> Plotted {
        let mut plotted = Plotted::new();
        for seconds in 1..=6 {
            plotted.report(seconds, &[(1, 1)]);
        }
        for _ in 0..thresholds {
            plotted.threshold();
        }
        plotted
            .conn
            .batch_execute(&format!(
                "UPDATE threshold SET parameters = jsonb('{parameters}');
                INSERT INTO model (uuid, threshold_id, test, upper_boundary, created)
                SELECT printf('%08x-0000-4000-8002-%012x', 0, id), 1, 0, 0.99, 0
                FROM report WHERE id BETWEEN 2 AND {models} AND {thresholds} = 1;
                INSERT INTO boundary (uuid, metric_id, threshold_id, model_id, baseline)
                SELECT printf('%08x-0000-4000-8000-%012x', 1, id), id, 1 + id % {thresholds},
                    1 + id % {models}, 1.0
                FROM metric;"
            ))
            .unwrap();
        plotted
    }

    /// One set of this many keys and values, each of 64 bytes.
    fn wide(keys: usize) -> String {
        let keys = (10..26)
            .take(keys)
            .map(|key| format!(r#""{key}{}":"{}""#, "k".repeat(62), "v".repeat(64)))
            .collect::<Vec<_>>()
            .join(",");
        format!("[{{{keys}}}]")
    }

    // Kills: a point counted as one whatever its threshold returns, which is all of its parameters
    // on every metric that it checked, thresholds that a request holds however many they are, and
    // short parameters that count as nothing.
    #[test]
    fn wide_thresholds_spend_more_of_the_budget() {
        let short =
            r#"[{"a":true},{"b":true},{"c":true},{"d":true},{"e":true},{"f":true},{"g":true}]"#;
        // What a threshold spends for each point that it checked, and once.
        for (thresholds, models, parameters, returned, held) in [
            (1, 1, wide(16).as_str(), 4, 16),
            (1, 6, &wide(16), 4, 16),
            (6, 6, &wide(16), 4, 16),
            (6, 6, short, 0, 2),
            (6, 6, &wide(1), 0, 9),
            (6, 6, r#"[{"a":true}]"#, 0, 1),
        ] {
            let mut plotted = checked(thresholds, models, parameters);
            let query = plotted.query.perf.clone();
            let rows = 6 * (1 + returned) + usize::try_from(thresholds).unwrap() * held;

            let budget = Budget { rows, ..BUDGET };
            assert_eq!(
                lines(&mut plotted, &query, budget),
                (vec![line(1, 1, &[1, 2, 3, 4, 5, 6])], false),
                "{thresholds} thresholds and {models} models of {parameters}"
            );
            let budget = Budget {
                rows: rows - 1,
                ..BUDGET
            };
            assert_eq!(
                lines(&mut plotted, &query, budget),
                (vec![line(1, 1, &[2, 3, 4, 5, 6])], true),
                "{thresholds} thresholds and {models} models of {parameters}"
            );
        }
    }

    // Kills: a threshold that spends what the request holds of it again for each permutation that it
    // checked, when all of them hold the same one.
    #[test]
    fn permutations_hold_their_thresholds_together() {
        let mut plotted = checked(1, 1, &wide(16));
        let mut query = plotted.query.perf.clone();
        let head = schema::head::table
            .select(schema::head::uuid)
            .first::<HeadUuid>(&mut plotted.conn)
            .unwrap();
        // The same points by the current head of the branch, and by the head itself.
        query.branches.push(query.branches[0]);
        query.heads.push(Some(head));
        let rows = 12 * (1 + 4) + 16;
        for (rows, whole) in [(rows, true), (rows - 1, false)] {
            let budget = Budget { rows, ..BUDGET };
            let (lines, cut) = lines(&mut plotted, &query, budget);
            assert_eq!((lines.len(), cut), (2, !whole));
            let every = line(1, 1, &[1, 2, 3, 4, 5, 6]);
            assert_eq!(lines.iter().all(|line| *line == every), whole);
        }
    }

    // Kills: the parameters of a threshold held once for each model that it had, or for each point.
    #[test]
    fn the_parameters_of_a_threshold_are_held_once() {
        for (thresholds, models) in [(1, 1), (1, 6), (6, 6)] {
            let mut plotted = checked(thresholds, models, &wide(16));
            let query = plotted.query.perf.clone();
            let (lines, _) = read(&mut plotted, &query, BUDGET);
            let checks = lines
                .iter()
                .flat_map(|line| &line.metrics)
                .flat_map(|point| point.metrics.values())
                .filter_map(|metric| metric.boundaries.as_ref())
                .flatten()
                .map(|check| {
                    let parameters = check.threshold.parameters.as_ref().unwrap();
                    (check.threshold.model.uuid, parameters.sets().as_ptr())
                })
                .collect::<Vec<_>>();
            assert_eq!(checks.len(), 6);
            let (read, held): (HashSet<_>, HashSet<_>) = checks.into_iter().unzip();
            assert_eq!(
                (read.len(), held.len()),
                (
                    usize::try_from(models).unwrap(),
                    usize::try_from(thresholds).unwrap()
                )
            );
        }
    }

    // Kills: a benchmark read for all of its variants, benchmarks that each have as many as one
    // request may read, and variants left out without a sign, even when none that was read matches.
    #[test]
    fn variants_past_the_budget_are_not_read() {
        let mut plotted = Plotted::new();
        let mut query = plotted.query.perf.clone();
        query.benchmarks.push(plotted.benchmark());
        let second = On {
            benchmark: 2,
            ..On::FIRST
        };
        plotted.report(1, &[(1, 1), (2, 1), (3, 1)]);
        plotted.report_on(second, 1, &[(1, 1)]);
        let all = [
            line(1, 1, &[1]),
            line(1, 2, &[1]),
            line(1, 3, &[1]),
            line(2, 1, &[1]),
        ];

        let mut read = |parameters: Option<&str>, variants: usize| {
            query.parameters = parameters.map(|set| vec![set.parse().unwrap()]);
            let budget = Budget { variants, ..BUDGET };
            lines(&mut plotted, &query, budget)
        };
        assert_eq!(read(None, 4), (all.to_vec(), false));
        assert_eq!(
            read(None, 3),
            (vec![all[0].clone(), all[1].clone(), all[3].clone()], true)
        );
        assert_eq!(
            read(Some(r#"{"size":3}"#), 4),
            (vec![all[2].clone()], false)
        );
        assert_eq!(read(Some(r#"{"size":3}"#), 3), (vec![], true));
    }

    // Kills: a line that is missing without a sign because the metrics read to learn which lines
    // reported ended before it.
    #[test]
    fn metrics_past_the_budget_may_be_of_more_lines() {
        let mut plotted = Plotted::new();
        plotted.report(1, &[(1, 1), (2, 1), (3, 1)]);
        let query = plotted.query.perf.clone();
        let all = [1, 2, 3].map(|size| line(1, size, &[1]));
        for (names, lines_read) in [(3, 3), (2, 2)] {
            let budget = Budget { names, ..BUDGET };
            assert_eq!(
                lines(&mut plotted, &query, budget),
                (all[..lines_read].to_vec(), lines_read < 3),
                "{names}"
            );
        }
    }

    // Kills: a line that is lost because the reports of another are newer, and one cut without a sign.
    #[test]
    fn lines_share_the_reports_that_are_looked_at() {
        let mut plotted = Plotted::new();
        let mut query = plotted.query.perf.clone();
        query.benchmarks.push(plotted.benchmark());
        let second = On {
            benchmark: 2,
            ..On::FIRST
        };
        for seconds in 1..=16 {
            let on = if (8..16).contains(&seconds) {
                second
            } else {
                On::FIRST
            };
            plotted.report_on(on, seconds, &[(1, 1)]);
        }

        let mut newest = |candidates: usize| {
            let budget = Budget {
                candidates,
                ..BUDGET
            };
            lines(&mut plotted, &query, budget)
        };
        let seconds = (8..=15).collect::<Vec<_>>();
        assert_eq!(
            newest(9),
            (vec![line(1, 1, &[16]), line(2, 1, &seconds)], true)
        );
        assert_eq!(
            newest(2),
            (vec![line(1, 1, &[16]), line(2, 1, &[15])], true)
        );
    }

    // Kills: a quiet branch cut because its testbed has more reports than a request looks at.
    #[test]
    fn a_quiet_branch_is_found_by_its_versions() {
        let mut plotted = Plotted::new();
        plotted.branch();
        let elsewhere = On {
            branch: 2,
            ..On::FIRST
        };
        for seconds in 1..=8 {
            plotted.report(seconds, &[(1, 1)]);
        }
        for seconds in 9..=16 {
            plotted.report_on(elsewhere, seconds, &[(1, 1)]);
        }
        let query = plotted.query.perf.clone();

        let all = line(1, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
        for (candidates, found, cut) in [(8, vec![all], false), (7, vec![], true)] {
            let budget = Budget {
                candidates,
                ..BUDGET
            };
            assert_eq!(
                lines(&mut plotted, &query, budget),
                (found, cut),
                "{candidates}"
            );
        }
    }

    // Kills: other lines when they are over the budget than when they are not, or more of them.
    #[test]
    fn lines_over_the_budget_are_the_same_lines() {
        let mut plotted = Plotted::new();
        let mut query = plotted.query.perf.clone();
        query.benchmarks.push(plotted.benchmark());
        let sizes = (1..=40).map(|size| (size, 1)).collect::<Vec<_>>();
        for seconds in 1..=2 {
            for benchmark in 1..=2 {
                let on = On {
                    benchmark,
                    ..On::FIRST
                };
                plotted.report_on(on, seconds, &sizes);
            }
        }

        let mut names = |rows: usize| {
            let budget = Budget { rows, ..BUDGET };
            let (lines, cut) = lines(&mut plotted, &query, budget);
            let names = lines.into_iter().map(|(name, _)| name).collect::<Vec<_>>();
            (names, cut)
        };
        let (whole, cut) = names(2 * MAX_LINES);
        assert!(!cut);
        assert_eq!(whole.len(), MAX_LINES);
        assert_eq!(names(2 * MAX_LINES - 1), (whole, true));
    }

    // Kills: lines in the order of their parameters rather than of creation, more of them than a
    // request returns, and variants held that no line can be of.
    #[test]
    fn a_query_returns_the_first_variants() {
        const VARIANTS: u32 = 70;
        let mut plotted = Plotted::new();
        let sizes = (1..=VARIANTS).rev().map(|size| (size, 1));
        let sizes = sizes.collect::<Vec<_>>();
        plotted.report(1, &sizes);
        plotted.report(2, &sizes);
        let query = plotted.query.perf.clone();

        let first = |seconds: &[i64]| {
            let first = sizes.iter().take(MAX_LINES);
            first
                .map(|(size, _)| line(1, *size, seconds))
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(&mut plotted, &query, BUDGET), (first(&[1, 2]), false));
        let budget = Budget {
            rows: 2 * MAX_LINES - 1,
            ..BUDGET
        };
        let (newest, cut) = lines(&mut plotted, &query, budget);
        assert!(cut);
        assert_eq!(newest.len(), MAX_LINES);
        assert_eq!(newest[0], first(&[2])[0]);

        let log = slog::Logger::root(slog::Discard, slog::o!());
        let Plotted { conn, project, .. } = &mut plotted;
        let (variants, _) =
            benchmark_variants(conn, &log, project, &query, BUDGET.variants).unwrap();
        assert_eq!(variants[&query.benchmarks[0]].variants.len(), MAX_LINES + 1);
    }
}
