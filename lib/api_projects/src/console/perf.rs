use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap, HashSet},
    hash::Hash,
    slice,
};

use bencher_endpoint::{CorsResponse, Endpoint, Get, ResponseOk};
use bencher_json::{
    BenchmarkUuid, BranchName, BranchSlug, BranchUuid, DateTime, GitHash, HeadUuid, JsonFormula,
    JsonPerfQuery, MetricName, ParameterSet, ProjectResourceId, ReportBenchmarkUuid, ReportUuid,
    ResourceName, TestbedSlug, TestbedUuid, ThresholdUuid,
    project::{
        console::{
            JsonConsoleAlert, JsonConsoleBranch, JsonConsoleModel, JsonConsolePerf,
            JsonConsolePerfLine, JsonConsolePerfQuery, JsonConsolePerfQueryParams,
            JsonConsoleTestbed, JsonConsoleWindow, MAX_CONSOLE_PLOT_LINES,
        },
        head::VersionNumber,
        report::Iteration,
    },
};
#[cfg(feature = "plus")]
use bencher_json::{ChangepointUuid, SpecUuid, project::console::JsonConsoleLineChangepoint};
#[cfg(feature = "plus")]
use bencher_schema::model::project::threshold::{
    changepoint::ChangepointState, changepoint_watcher::ChangepointWatchers,
};
use bencher_schema::{
    actor_conn,
    context::{ApiContext, DbConnection},
    error::{ErrorCode, api_error, resource_not_found_err, with_auth_hint},
    model::{
        project::{
            ProjectId, QueryProject,
            branch::{BranchId, head::HeadId},
            measure::MeasureId,
            plot::bind_formulas,
            report::ReportId,
            testbed::TestbedId,
            threshold::{ThresholdId, model::ModelId},
            variant::VariantId,
        },
        spec::SpecId,
        user::actor::{ApiActor, PubProjectBearerToken},
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _, QueryDsl as _,
    RunQueryDsl as _,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[cfg(feature = "plus")]
use super::LineSteps;
use super::{
    AlertRow, BenchmarkRow, Counterparts, Limits, MeasureRow, ModelRow, PointReport, PointsBuilder,
    ReportOrder, SeriesBuilder, Tables, VariantRow, alert_json, before, clamp_start, fill_titles,
    formula::{Draws, Formula, Point, formula_rows},
    model_json, unique,
};
use crate::perf::DEFAULT_REPORT_HISTORY;

#[derive(Deserialize, JsonSchema)]
pub struct ProjConsolePerfParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/console/projects/{project}/perf",
    unpublished = true,
}]
pub async fn proj_console_perf_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjConsolePerfParams>,
    _query_params: Query<JsonConsolePerfQueryParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// Query a plot for the console
///
/// The lines of a plot query, as columns aligned to one shared x.
/// The lines are the product of the boxes: every branch, testbed, variant of each
/// benchmark that the `parameters` filter matches, measure, and metric name.
/// With no metric names, each branch, testbed, variant, and measure draws the names it reported
/// in the window.
/// A formula takes the place of a measure. One that is more than a measure draws lines that are
/// calculated from the metrics of each report, and none where one of its variables has no value in
/// the window.
/// Only the first 64 lines are drawn, and the response counts them all.
/// If there is no `start_time`, then the four weeks before the end are queried.
/// If the project is public, then the user does not need to be authenticated,
/// and an unauthenticated window longer than three months is cut to the three months ending at its end.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/console/projects/{project}/perf",
    unpublished = true,
}]
pub async fn proj_console_perf_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjConsolePerfParams>,
    query_params: Query<JsonConsolePerfQueryParams>,
) -> Result<ResponseOk<JsonConsolePerf>, HttpError> {
    let query = query_params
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
    let (_, _, json) = get_inner(rqctx.context(), path_params.into_inner(), query, &api_actor)
        .await
        .map_err(with_auth_hint)?;
    Ok(Get::response_ok(json, api_actor.is_auth()))
}

/// The project the plot query read, the query with every formula bound, and the plot.
pub async fn get_inner(
    context: &ApiContext,
    path_params: ProjConsolePerfParams,
    query: JsonConsolePerfQuery,
    api_actor: &ApiActor,
) -> Result<
    (
        QueryProject,
        JsonConsolePerfQuery<JsonFormula>,
        JsonConsolePerf,
    ),
    HttpError,
> {
    let project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;
    let conn = actor_conn!(context, api_actor);

    let JsonConsolePerfQuery {
        perf,
        formulas,
        metrics,
    } = query;
    let JsonPerfQuery {
        start_time,
        end_time,
        ..
    } = perf;
    let end_time = end_time.unwrap_or_else(|| context.clock.now());
    if let Some(start_time) = start_time
        && start_time.timestamp() > end_time.timestamp()
    {
        return Err(api_error(
            ErrorCode::InvalidQuery,
            format!("The start time ({start_time}) is after the end time ({end_time})"),
        ));
    }
    let requested = start_time
        .or_else(|| before(end_time, DEFAULT_REPORT_HISTORY))
        .unwrap_or(end_time);
    let (start_time, clamped) = clamp_start(api_actor, requested, end_time);
    let window = JsonConsoleWindow {
        start_time: start_time.into(),
        end_time: end_time.into(),
        clamped,
    };
    let read_window = Window::new(start_time, end_time);
    let formulas = bind_formulas(
        conn,
        &project,
        &perf.benchmarks,
        &perf.measures,
        formulas,
        ErrorCode::InvalidQuery,
    )?;
    let query = JsonConsolePerfQuery {
        perf,
        formulas,
        metrics,
    };
    let json = draw(conn, &project, &query, read_window, window)?;
    Ok((project, query, json))
}

/// The lines of a plot query over a window already resolved, as `window` echoes it. Its measures
/// are among its formulas.
pub(super) fn draw(
    conn: &mut DbConnection,
    project: &QueryProject,
    query: &JsonConsolePerfQuery<JsonFormula>,
    read_window: Window,
    window: JsonConsoleWindow,
) -> Result<JsonConsolePerf, HttpError> {
    let JsonConsolePerfQuery {
        perf,
        formulas,
        metrics,
    } = query;
    let JsonPerfQuery {
        branches,
        heads,
        testbeds,
        #[cfg(feature = "plus")]
        specs,
        benchmarks,
        parameters,
        ..
    } = perf;
    let boxes = Boxes {
        branches: branch_heads(conn, project, branches, heads)
            .map_err(resource_not_found_err!(Branch, project))?,
        testbeds: testbed_specs(
            conn,
            project,
            testbeds,
            #[cfg(feature = "plus")]
            specs,
        )
        .map_err(resource_not_found_err!(Testbed, project))?,
        benchmarks: benchmark_variants(conn, project, benchmarks, parameters.as_deref())
            .map_err(resource_not_found_err!(Benchmark, project))?,
        formulas: formula_rows(conn, project, formulas)
            .map_err(resource_not_found_err!(Measure, project))?,
    };
    let (lines, total) = Names::read(conn, &boxes, metrics.as_deref(), read_window)
        .map_err(resource_not_found_err!(Metric, project))?
        .lines(&boxes);
    let rows = plot_rows(conn, &boxes, &lines, read_window)
        .map_err(resource_not_found_err!(Metric, project))?;
    let drawn = DrawnRows::new(&boxes, &lines, rows);

    let counterparts = Counterparts::read(conn, drawn.checked_thresholds())
        .map_err(resource_not_found_err!(Threshold, project))?;
    let plot = Plot::new(lines, drawn, &counterparts);
    #[cfg(feature = "plus")]
    let plot = plot
        .with_changepoints(conn, &boxes)
        .map_err(resource_not_found_err!(Changepoint, project))?;
    #[cfg(feature = "plus")]
    let plot = plot
        .with_changepoint_models(conn, &boxes)
        .map_err(resource_not_found_err!(Threshold, project))?;
    let models =
        plot_models(conn, &plot.model_ids()).map_err(resource_not_found_err!(Model, project))?;
    let mut json = plot.into_json(boxes, &models, window, total);
    fill_titles(conn, project.id, &mut json.reports)
        .map_err(resource_not_found_err!(Commit, project))?;
    Ok(json)
}

/// One line over a window already resolved that ends at `report`, as `window` echoes it,
/// following the threshold of `followed` at every point rather than the one that checked
/// its latest. A run that ends with `report` but was taken after it is left out, as a
/// report's own window leaves it out.
pub(super) fn draw_line(
    conn: &mut DbConnection,
    project: &QueryProject,
    line: LineDimensions,
    followed: PointCheck,
    read_window: Window,
    report: ReportId,
    window: JsonConsoleWindow,
) -> Result<JsonConsolePerf, HttpError> {
    let LineDimensions {
        branch,
        head_id,
        head,
        testbed,
        benchmark,
        variant,
        measure,
        metric,
    } = line;
    let boxes = Boxes {
        branches: vec![BranchHead {
            branch,
            head_id,
            head,
        }],
        testbeds: vec![TestbedSpec {
            testbed,
            spec_id: None,
            #[cfg(feature = "plus")]
            spec: None,
        }],
        benchmarks: vec![(benchmark, vec![variant])],
        formulas: vec![Formula::line(measure, metric)],
    };
    let (lines, total) = Names::default().lines(&boxes);
    let mut rows = plot_rows(conn, &boxes, &lines, read_window)
        .map_err(resource_not_found_err!(Metric, project))?;
    let end = read_window.end_time.timestamp();
    rows.retain(|row| row.report.end_time.timestamp() < end || row.report.id <= report);
    let drawn = DrawnRows::new(&boxes, &lines, rows);
    let counterparts = Counterparts::read(
        conn,
        drawn.checked_thresholds().chain([followed.threshold_id]),
    )
    .map_err(resource_not_found_err!(Threshold, project))?;
    let plot = Plot::following(lines, drawn, &counterparts, |_, lines| {
        vec![Some(followed); lines]
    });
    #[cfg(feature = "plus")]
    let plot = plot
        .with_changepoints(conn, &boxes)
        .map_err(resource_not_found_err!(Changepoint, project))?;
    let models =
        plot_models(conn, &plot.model_ids()).map_err(resource_not_found_err!(Model, project))?;
    let mut json = plot.into_json(boxes, &models, window, total);
    fill_titles(conn, project.id, &mut json.reports)
        .map_err(resource_not_found_err!(Commit, project))?;
    Ok(json)
}

/// One line over a window already resolved, as `window` echoes it, read under `spec` as a
/// changepoint's line is, and drawn as Explore draws it.
#[cfg(feature = "plus")]
pub(super) fn draw_spec_line(
    conn: &mut DbConnection,
    project: &QueryProject,
    line: LineDimensions,
    spec: Option<(SpecId, SpecUuid)>,
    read_window: Window,
    window: JsonConsoleWindow,
) -> Result<JsonConsolePerf, HttpError> {
    let LineDimensions {
        branch,
        head_id,
        head,
        testbed,
        benchmark,
        variant,
        measure,
        metric,
    } = line;
    let boxes = Boxes {
        branches: vec![BranchHead {
            branch,
            head_id,
            head,
        }],
        testbeds: vec![TestbedSpec {
            testbed,
            spec_id: spec.map(|(id, _)| id),
            spec: spec.map(|(_, uuid)| uuid),
        }],
        benchmarks: vec![(benchmark, vec![variant])],
        formulas: vec![Formula::line(measure, metric)],
    };
    let (lines, total) = Names::default().lines(&boxes);
    let rows = plot_rows(conn, &boxes, &lines, read_window)
        .map_err(resource_not_found_err!(Metric, project))?;
    let drawn = DrawnRows::new(&boxes, &lines, rows);
    let counterparts = Counterparts::read(conn, drawn.checked_thresholds())
        .map_err(resource_not_found_err!(Threshold, project))?;
    let plot = Plot::new(lines, drawn, &counterparts)
        .with_changepoints(conn, &boxes)
        .map_err(resource_not_found_err!(Changepoint, project))?;
    let plot = plot
        .with_changepoint_models(conn, &boxes)
        .map_err(resource_not_found_err!(Threshold, project))?;
    let models =
        plot_models(conn, &plot.model_ids()).map_err(resource_not_found_err!(Model, project))?;
    let mut json = plot.into_json(boxes, &models, window, total);
    fill_titles(conn, project.id, &mut json.reports)
        .map_err(resource_not_found_err!(Commit, project))?;
    Ok(json)
}

/// The dimensions of one line, already read.
pub(super) struct LineDimensions {
    pub branch: BranchRow,
    pub head_id: HeadId,
    pub head: HeadUuid,
    pub testbed: TestbedRow,
    pub benchmark: BenchmarkRow,
    pub variant: VariantRow,
    pub measure: MeasureRow,
    pub metric: MetricName,
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    start_time: DateTime,
    end_time: DateTime,
}

impl Window {
    pub(super) const fn new(start_time: DateTime, end_time: DateTime) -> Self {
        Self {
            start_time,
            end_time,
        }
    }
}

/// The metric names that the lines of a plot are drawn from.
#[derive(Default)]
struct Names {
    /// The names in the query, or `None` where it draws every name reported in the window.
    named: Option<Vec<MetricName>>,
    /// The names that each measure reported in the window, in name order, for the measures whose
    /// lines depend on them.
    reported: HashMap<SeriesKey, Vec<MetricName>>,
}

impl Names {
    fn read(
        conn: &mut DbConnection,
        boxes: &Boxes,
        named: Option<&[MetricName]>,
        window: Window,
    ) -> diesel::QueryResult<Self> {
        let named = named.map(|named| first_of_each(named.to_vec(), Clone::clone));
        let mut measures = Vec::new();
        for formula in &boxes.formulas {
            match &formula.draws {
                Draws::Stored { measure, metric } => {
                    if named.is_none() && metric.is_none() {
                        measures.push(measure.0);
                    }
                },
                Draws::Derived(derived) => measures.extend(derived.measures()),
            }
        }
        Ok(Self {
            named,
            reported: reported_names(conn, boxes, unique(measures.into_iter()), window)?,
        })
    }

    /// The lines that are drawn, and the number of lines that there are.
    fn lines(&self, boxes: &Boxes) -> (Vec<Line>, usize) {
        let mut lines = Vec::new();
        let mut total = 0;
        for series in boxes.series() {
            let names = self.of(boxes, series);
            total += names.len();
            let left = MAX_CONSOLE_PLOT_LINES - lines.len();
            lines.extend(names.into_iter().take(left).map(|metric| Line {
                series,
                metric: metric.cloned(),
            }));
        }
        (lines, total)
    }

    /// The metric name of each line of a series, in order, as [`Line`] holds it.
    fn of<'a>(&'a self, boxes: &'a Boxes, series: Series) -> Vec<Option<&'a MetricName>> {
        let Some((formula, before)) = boxes
            .formulas
            .get(..=series.formula)
            .and_then(<[_]>::split_last)
        else {
            return Vec::new();
        };
        let reported = |measure_id| {
            boxes
                .key(series, measure_id)
                .and_then(|key| self.reported.get(&key))
                .map_or(&[][..], Vec::as_slice)
        };
        let stored = |draws: &'a Draws| match draws {
            Draws::Stored { measure, metric } => {
                let names = match (metric, &self.named) {
                    (Some(metric), _) => slice::from_ref(metric),
                    (None, Some(named)) => named,
                    (None, None) => reported(measure.0),
                };
                Some((measure.0, names))
            },
            Draws::Derived(_) => None,
        };
        match &formula.draws {
            Draws::Stored { measure, .. } => {
                // The first of the formulas that name a stored line draws it.
                let drawn = before
                    .iter()
                    .filter_map(|formula| stored(&formula.draws))
                    .filter(|(measure_id, _)| *measure_id == measure.0)
                    .flat_map(|(_, names)| names)
                    .collect::<Vec<_>>();
                stored(&formula.draws)
                    .into_iter()
                    .flat_map(|(_, names)| names)
                    .filter(|name| !drawn.contains(name))
                    .map(Some)
                    .collect()
            },
            Draws::Derived(derived) => {
                boxes.variant(series).map_or_default(|(_, _, parameters)| {
                    derived.names(parameters, self.named.as_deref(), reported)
                })
            },
        }
    }
}

/// Every name that each of `measures` reported in the window, on each branch, testbed, and variant
/// of the query.
fn reported_names(
    conn: &mut DbConnection,
    boxes: &Boxes,
    measures: Vec<MeasureId>,
    window: Window,
) -> diesel::QueryResult<HashMap<SeriesKey, Vec<MetricName>>> {
    if measures.is_empty() {
        return Ok(HashMap::new());
    }
    let Window {
        start_time,
        end_time,
    } = window;
    let rows = schema::report::table
        .inner_join(
            schema::head_version::table
                .on(schema::head_version::version_id.eq(schema::report::version_id)),
        )
        .inner_join(
            schema::report_benchmark::table
                .on(schema::report_benchmark::report_id.eq(schema::report::id)),
        )
        .inner_join(
            schema::metric::table
                .on(schema::metric::report_benchmark_id.eq(schema::report_benchmark::id)),
        )
        .filter(schema::head_version::head_id.eq_any(unique(
            boxes.branches.iter().map(|branch| branch.head_id),
        )))
        .filter(schema::report::testbed_id.eq_any(unique(
            boxes.testbeds.iter().map(|testbed| testbed.testbed.0),
        )))
        .filter(schema::report_benchmark::variant_id.eq_any(unique(
            boxes
                .benchmarks
                .iter()
                .flat_map(|(_, variants)| variants)
                .map(|variant| variant.0),
        )))
        // SQLite would otherwise drive the read off `index_metric_measure`,
        // which spans every report the measure was ever in.
        .filter((schema::metric::measure_id + 0).eq_any(measures))
        .filter(schema::report::start_time.ge(start_time))
        .filter(schema::report::end_time.ge(start_time))
        .filter(schema::report::end_time.le(end_time))
        .select((
            // Selected bare, the head moves SQLite's head check after the metric
            // seeks, so every other branch's runs on the testbed are read too.
            schema::head_version::head_id + 0,
            schema::report::testbed_id,
            schema::report::spec_id,
            schema::report_benchmark::variant_id,
            schema::metric::measure_id,
            schema::metric::name,
        ))
        .distinct()
        .load::<(HeadId, TestbedId, Option<SpecId>, VariantId, MeasureId, MetricName)>(conn)?;
    let mut names: HashMap<SeriesKey, BTreeSet<MetricName>> = HashMap::new();
    for (head_id, testbed_id, spec_id, variant_id, measure_id, name) in rows {
        for testbed in boxes.testbeds_of(testbed_id, spec_id) {
            names
                .entry((head_id, testbed, variant_id, measure_id))
                .or_default()
                .insert(name.clone());
        }
    }
    Ok(names
        .into_iter()
        .map(|(key, names)| (key, names.into_iter().collect()))
        .collect())
}

/// The first of each item with the same key, in order.
fn first_of_each<T, K: Eq + Hash, F: Fn(&T) -> K>(items: Vec<T>, key: F) -> Vec<T> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(key(item)))
        .collect()
}

/// The boxes of the query, resolved in their order. A value that does not
/// resolve is left out, so the rest of the query still draws.
struct Boxes {
    branches: Vec<BranchHead>,
    testbeds: Vec<TestbedSpec>,
    benchmarks: Vec<(BenchmarkRow, Vec<VariantRow>)>,
    formulas: Vec<Formula>,
}

pub(super) type BranchRow = (BranchId, BranchUuid, BranchName, BranchSlug);
pub(super) type TestbedRow = (TestbedId, TestbedUuid, ResourceName, TestbedSlug);

struct BranchHead {
    branch: BranchRow,
    head_id: HeadId,
    head: HeadUuid,
}

impl BranchHead {
    fn json(&self) -> JsonConsoleBranch {
        let (_, uuid, name, slug) = self.branch.clone();
        JsonConsoleBranch {
            uuid,
            name,
            slug,
            head: self.head,
        }
    }
}

struct TestbedSpec {
    testbed: TestbedRow,
    spec_id: Option<SpecId>,
    #[cfg(feature = "plus")]
    spec: Option<SpecUuid>,
}

impl TestbedSpec {
    fn json(&self) -> JsonConsoleTestbed {
        let (_, uuid, name, slug) = self.testbed.clone();
        JsonConsoleTestbed {
            uuid,
            name,
            slug,
            #[cfg(feature = "plus")]
            spec: self.spec,
        }
    }
}

/// One branch, testbed, variant, and formula: a line for each metric name.
#[derive(Clone, Copy)]
struct Series {
    branch: usize,
    testbed: usize,
    benchmark: usize,
    variant: usize,
    formula: usize,
}

/// One line of a series, by its metric name, which a derived line that reads more than one has not.
struct Line {
    series: Series,
    metric: Option<MetricName>,
}

impl Boxes {
    /// Every series in the order the boxes name them.
    fn series(&self) -> Vec<Series> {
        let mut series = Vec::new();
        for branch in 0..self.branches.len() {
            for testbed in 0..self.testbeds.len() {
                for (benchmark, (_, variants)) in self.benchmarks.iter().enumerate() {
                    for variant in 0..variants.len() {
                        for formula in 0..self.formulas.len() {
                            series.push(Series {
                                branch,
                                testbed,
                                benchmark,
                                variant,
                                formula,
                            });
                        }
                    }
                }
            }
        }
        series
    }

    fn head_id(&self, series: Series) -> Option<HeadId> {
        self.branches
            .get(series.branch)
            .map(|branch| branch.head_id)
    }

    fn testbed(&self, series: Series) -> Option<&TestbedSpec> {
        self.testbeds.get(series.testbed)
    }

    fn variant(&self, series: Series) -> Option<&VariantRow> {
        self.benchmarks
            .get(series.benchmark)
            .and_then(|(_, variants)| variants.get(series.variant))
    }

    /// The measure whose stored lines a series draws.
    fn measure(&self, series: Series) -> Option<&MeasureRow> {
        match &self.formulas.get(series.formula)?.draws {
            Draws::Stored { measure, .. } => Some(measure),
            Draws::Derived(_) => None,
        }
    }

    fn key(&self, series: Series, measure_id: MeasureId) -> Option<SeriesKey> {
        Some((
            self.head_id(series)?,
            series.testbed,
            self.variant(series)?.0,
            measure_id,
        ))
    }

    /// Each metric that a line reads.
    fn reads<'a>(&'a self, line: &'a Line) -> Vec<(SeriesKey, &'a MetricName)> {
        let Line { series, metric } = line;
        let metrics = match self
            .formulas
            .get(series.formula)
            .map(|formula| &formula.draws)
        {
            Some(Draws::Stored { measure, .. }) => {
                metric.iter().map(|metric| (measure.0, metric)).collect()
            },
            Some(Draws::Derived(derived)) => derived.reads(metric.as_ref()).collect::<Vec<_>>(),
            None => Vec::new(),
        };
        metrics
            .into_iter()
            .filter_map(|(measure_id, metric)| Some((self.key(*series, measure_id)?, metric)))
            .collect()
    }

    /// The testbed entries that a report on `testbed_id` under `spec_id` is drawn under.
    fn testbeds_of(
        &self,
        testbed_id: TestbedId,
        spec_id: Option<SpecId>,
    ) -> impl Iterator<Item = usize> {
        self.testbeds
            .iter()
            .enumerate()
            .filter(move |(_, testbed)| {
                testbed.testbed.0 == testbed_id
                    && testbed.spec_id.is_none_or(|spec| spec_id == Some(spec))
            })
            .map(|(entry, _)| entry)
    }
}

/// A measure on one head, testbed entry, and variant.
type SeriesKey = (HeadId, usize, VariantId, MeasureId);

fn branch_heads(
    conn: &mut DbConnection,
    project: &QueryProject,
    branches: &[BranchUuid],
    heads: &[Option<HeadUuid>],
) -> diesel::QueryResult<Vec<BranchHead>> {
    let rows = schema::branch::table
        .left_join(schema::head::table.on(schema::head::id.nullable().eq(schema::branch::head_id)))
        .filter(schema::branch::project_id.eq(project.id))
        .filter(schema::branch::uuid.eq_any(branches))
        .select((
            (
                schema::branch::id,
                schema::branch::uuid,
                schema::branch::name,
                schema::branch::slug,
            ),
            (schema::head::id, schema::head::uuid).nullable(),
        ))
        .load::<(BranchRow, Option<(HeadId, HeadUuid)>)>(conn)?;
    let named_heads = heads.iter().flatten().copied().collect::<Vec<_>>();
    let head_rows = if named_heads.is_empty() {
        Vec::new()
    } else {
        schema::head::table
            .filter(schema::head::uuid.eq_any(named_heads))
            .select((
                schema::head::uuid,
                schema::head::id,
                schema::head::branch_id,
            ))
            .load::<(HeadUuid, HeadId, BranchId)>(conn)?
    };
    Ok(branches
        .iter()
        .zip(heads)
        .filter_map(|(branch_uuid, head_uuid)| {
            let (branch, current) = rows
                .iter()
                .find(|((_, uuid, _, _), _)| uuid == branch_uuid)?;
            // A head names one branch, so a head on another branch draws nothing.
            let (head_id, head) = match head_uuid {
                Some(head_uuid) => head_rows
                    .iter()
                    .find(|(uuid, _, branch_id)| uuid == head_uuid && *branch_id == branch.0)
                    .map(|(uuid, head_id, _)| (*head_id, *uuid))?,
                None => (*current)?,
            };
            Some(BranchHead {
                branch: branch.clone(),
                head_id,
                head,
            })
        })
        .collect::<Vec<_>>())
    .map(|branches| first_of_each(branches, |branch| (branch.branch.0, branch.head_id)))
}

fn testbed_specs(
    conn: &mut DbConnection,
    project: &QueryProject,
    testbeds: &[TestbedUuid],
    #[cfg(feature = "plus")] specs: &[Option<SpecUuid>],
) -> diesel::QueryResult<Vec<TestbedSpec>> {
    let rows = schema::testbed::table
        .filter(schema::testbed::project_id.eq(project.id))
        .filter(schema::testbed::uuid.eq_any(testbeds))
        .select((
            schema::testbed::id,
            schema::testbed::uuid,
            schema::testbed::name,
            schema::testbed::slug,
        ))
        .load::<TestbedRow>(conn)?;
    // Each testbed's spec: `None` when the spec named does not exist, which
    // draws nothing for that testbed.
    #[cfg(feature = "plus")]
    let specs = {
        let named = specs.iter().flatten().copied().collect::<Vec<_>>();
        let spec_rows = if named.is_empty() {
            Vec::new()
        } else {
            schema::spec::table
                .filter(schema::spec::uuid.eq_any(named))
                .select((schema::spec::uuid, schema::spec::id))
                .load::<(SpecUuid, SpecId)>(conn)?
        };
        specs
            .iter()
            .map(|spec| match spec {
                Some(spec_uuid) => spec_rows
                    .iter()
                    .find(|(uuid, _)| uuid == spec_uuid)
                    .map(|(uuid, spec_id)| (Some(*spec_id), Some(*uuid))),
                None => Some((None, None)),
            })
            .collect::<Vec<_>>()
    };
    #[cfg(not(feature = "plus"))]
    let specs = vec![Some(None); testbeds.len()];
    Ok(testbeds
        .iter()
        .zip(specs)
        .filter_map(|(testbed_uuid, spec)| {
            let testbed = rows.iter().find(|(_, uuid, _, _)| uuid == testbed_uuid)?;
            Some(testbed_spec(testbed.clone(), spec?))
        })
        .collect::<Vec<_>>())
    .map(|testbeds| first_of_each(testbeds, |testbed| (testbed.testbed.0, testbed.spec_id)))
}

#[cfg(feature = "plus")]
fn testbed_spec(
    testbed: TestbedRow,
    (spec_id, spec): (Option<SpecId>, Option<SpecUuid>),
) -> TestbedSpec {
    TestbedSpec {
        testbed,
        spec_id,
        spec,
    }
}

#[cfg(not(feature = "plus"))]
fn testbed_spec(testbed: TestbedRow, spec_id: Option<SpecId>) -> TestbedSpec {
    TestbedSpec { testbed, spec_id }
}

/// Each benchmark with the variants the parameters filter matches, in creation
/// order. The filter is resolved in memory, so what reaches SQL is row
/// identifiers and never a JSON predicate. A variant that never reported, such as
/// the empty one every benchmark is born with, has nothing to draw and is left out.
fn benchmark_variants(
    conn: &mut DbConnection,
    project: &QueryProject,
    benchmarks: &[BenchmarkUuid],
    parameters: Option<&[ParameterSet]>,
) -> diesel::QueryResult<Vec<(BenchmarkRow, Vec<VariantRow>)>> {
    // The project is checked on the rows: filtered in SQL, it would draw SQLite
    // onto the project's index and through every benchmark the project has.
    let rows = schema::variant::table
        .inner_join(
            schema::benchmark::table.on(schema::benchmark::id.eq(schema::variant::benchmark_id)),
        )
        .filter(schema::benchmark::uuid.eq_any(benchmarks))
        .filter(diesel::dsl::exists(schema::report_benchmark::table.filter(
            schema::report_benchmark::variant_id.eq(schema::variant::id),
        )))
        .order(schema::variant::id)
        .select((
            schema::benchmark::project_id,
            (
                schema::benchmark::id,
                schema::benchmark::uuid,
                schema::benchmark::name,
                schema::benchmark::slug,
            ),
            (
                schema::variant::id,
                schema::variant::uuid,
                schema::variant::parameters,
            ),
        ))
        .load::<(ProjectId, BenchmarkRow, VariantRow)>(conn)?
        .into_iter()
        .filter_map(|(project_id, benchmark, variant)| {
            (project_id == project.id).then_some((benchmark, variant))
        })
        .collect::<Vec<_>>();
    Ok(benchmarks
        .iter()
        .filter_map(|benchmark_uuid| {
            let benchmark = rows
                .iter()
                .map(|(benchmark, _)| benchmark)
                .find(|(_, uuid, _, _)| uuid == benchmark_uuid)?
                .clone();
            let variants = rows
                .iter()
                .filter(|(variant_benchmark, (_, _, set))| {
                    variant_benchmark.0 == benchmark.0
                        && parameters.is_none_or(|parameters| {
                            parameters.iter().any(|filter| filter.is_subset_of(set))
                        })
                })
                .map(|(_, variant)| variant.clone())
                .collect::<Vec<_>>();
            Some((benchmark, variants))
        })
        .collect::<Vec<_>>())
    .map(|benchmarks| first_of_each(benchmarks, |(benchmark, _)| benchmark.0))
}

type PlotRowTuple = (
    (
        ReportId,
        ReportUuid,
        DateTime,
        DateTime,
        DateTime,
        Option<SpecId>,
        VersionNumber,
        Option<GitHash>,
    ),
    (HeadId, TestbedId, Iteration, ReportBenchmarkUuid),
    (VariantId, MeasureId, MetricName, f64),
    Option<(ThresholdId, ModelId, Option<f64>, Option<f64>, Option<f64>)>,
    Option<AlertRow>,
);

/// A changepoint's line, then what a plot marks of it.
#[cfg(feature = "plus")]
type ChangepointRow = (
    (
        HeadId,
        TestbedId,
        Option<SpecId>,
        VariantId,
        MeasureId,
        MetricName,
    ),
    (ChangepointUuid, VersionNumber, f64, f64, ChangepointState),
);

/// One metric of a read series, once per head it is under and per threshold
/// that checked it.
#[derive(Clone)]
struct PlotRow {
    report: PointReport,
    spec_id: Option<SpecId>,
    head_id: HeadId,
    testbed_id: TestbedId,
    iteration: Iteration,
    variant_id: VariantId,
    measure_id: MeasureId,
    metric: MetricName,
    value: f64,
    check: Option<PointCheck>,
}

/// What one threshold computed for one point. The model is read once per plot
/// rather than on every row.
#[derive(Clone, Copy)]
pub(super) struct PointCheck {
    pub threshold_id: ThresholdId,
    pub model_id: ModelId,
    pub limits: Limits,
    pub alert: Option<JsonConsoleAlert>,
}

impl PointCheck {
    /// Of the thresholds that checked one point, the line follows the one that
    /// alerted, and otherwise the oldest.
    fn choose(checks: Vec<Self>) -> Option<Self> {
        checks
            .into_iter()
            .min_by_key(|check| (check.alert.is_none(), check.threshold_id))
    }
}

/// One statement for every line: the window's reports on their heads and
/// testbeds, crossed with their variants, measures, and metric names.
fn plot_rows(
    conn: &mut DbConnection,
    boxes: &Boxes,
    lines: &[Line],
    window: Window,
) -> diesel::QueryResult<Vec<PlotRow>> {
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let reads = lines
        .iter()
        .flat_map(|line| boxes.reads(line))
        .collect::<Vec<_>>();
    let head_ids = unique(reads.iter().map(|((head_id, ..), _)| *head_id));
    let testbed_ids = unique(
        lines
            .iter()
            .filter_map(|line| boxes.testbed(line.series).map(|testbed| testbed.testbed.0)),
    );
    let variant_ids = unique(reads.iter().map(|((_, _, variant_id, _), _)| *variant_id));
    let measure_ids = unique(reads.iter().map(|((.., measure_id), _)| *measure_id));
    let metrics = unique(reads.iter().map(|(_, metric)| *metric));
    let Window {
        start_time,
        end_time,
    } = window;
    Ok(schema::report_benchmark::table
        .inner_join(schema::report::table.on(schema::report::id.eq(schema::report_benchmark::report_id)))
        .inner_join(
            schema::head_version::table
                .on(schema::head_version::version_id.eq(schema::report::version_id)),
        )
        .inner_join(schema::version::table.on(schema::version::id.eq(schema::report::version_id)))
        .inner_join(
            schema::metric::table
                .on(schema::metric::report_benchmark_id.eq(schema::report_benchmark::id)),
        )
        // Flat, with explicit `ON` clauses, so SQLite seeks each outer join
        // instead of scanning the boundary table.
        .left_join(schema::boundary::table.on(schema::boundary::metric_id.eq(schema::metric::id)))
        .left_join(schema::alert::table.on(schema::alert::boundary_id.eq(schema::boundary::id)))
        .filter(schema::head_version::head_id.eq_any(head_ids))
        .filter(schema::report::testbed_id.eq_any(testbed_ids))
        .filter(schema::report_benchmark::variant_id.eq_any(variant_ids))
        // SQLite would otherwise drive the read off `index_metric_measure`,
        // which spans every report the measure was ever in.
        .filter((schema::metric::measure_id + 0).eq_any(measure_ids))
        .filter(schema::metric::name.eq_any(metrics.into_iter().cloned()))
        .filter(schema::report::start_time.ge(start_time))
        // Implied by the start, and what bounds the index range from below.
        .filter(schema::report::end_time.ge(start_time))
        .filter(schema::report::end_time.le(end_time))
        .select((
            (
                schema::report::id,
                schema::report::uuid,
                schema::report::start_time,
                schema::report::end_time,
                schema::report::created,
                schema::report::spec_id,
                schema::version::number,
                schema::version::hash,
            ),
            (
                schema::head_version::head_id,
                schema::report::testbed_id,
                schema::report_benchmark::iteration,
                // Outside the covering report index, so SQLite seeks each variant
                // of a report rather than scanning all of the report's rows.
                schema::report_benchmark::uuid,
            ),
            (
                schema::report_benchmark::variant_id,
                schema::metric::measure_id,
                schema::metric::name,
                schema::metric::value,
            ),
            (
                schema::boundary::threshold_id,
                schema::boundary::model_id,
                schema::boundary::baseline,
                schema::boundary::lower_limit,
                schema::boundary::upper_limit,
            )
                .nullable(),
            (
                schema::alert::uuid,
                schema::alert::boundary_limit,
                schema::alert::status,
            )
                .nullable(),
        ))
        .load::<PlotRowTuple>(conn)?
        .into_iter()
        .map(plot_row)
        .collect())
}

fn plot_row(row: PlotRowTuple) -> PlotRow {
    let (
        (id, uuid, start_time, end_time, created, spec_id, version, hash),
        (head_id, testbed_id, iteration, _),
        (variant_id, measure_id, metric, value),
        boundary,
        alert,
    ) = row;
    PlotRow {
        report: PointReport {
            id,
            uuid,
            start_time,
            end_time,
            created,
            version,
            hash,
            // Read once per response, after the points name their reports.
            title: None,
        },
        spec_id,
        head_id,
        testbed_id,
        iteration,
        variant_id,
        measure_id,
        metric,
        value,
        check: boundary.map(
            |(threshold_id, model_id, baseline, lower_limit, upper_limit)| PointCheck {
                threshold_id,
                model_id,
                limits: Limits {
                    baseline,
                    lower_limit,
                    upper_limit,
                },
                alert: alert_json(alert),
            },
        ),
    }
}

/// The models, each with its threshold.
pub(super) fn plot_models(
    conn: &mut DbConnection,
    model_ids: &[ModelId],
) -> diesel::QueryResult<HashMap<ModelId, JsonConsoleModel>> {
    if model_ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(schema::model::table
        .inner_join(
            schema::threshold::table.on(schema::threshold::id.eq(schema::model::threshold_id)),
        )
        .filter(schema::model::id.eq_any(model_ids))
        .select((
            schema::model::id,
            schema::threshold::uuid,
            (
                schema::model::uuid,
                schema::model::test,
                schema::model::min_sample_size,
                schema::model::max_sample_size,
                schema::model::window,
                schema::model::lower_boundary,
                schema::model::upper_boundary,
            ),
        ))
        .load::<(ModelId, ThresholdUuid, ModelRow)>(conn)?
        .into_iter()
        .map(|(model_id, threshold, model)| (model_id, model_json(threshold, model)))
        .collect())
}

/// What the rows hold of the drawn lines, each by its place among them.
struct DrawnRows {
    /// The rows of the stored lines.
    stored: Vec<(usize, PlotRow)>,
    /// The values of the derived lines.
    derived: Vec<(usize, Point, f64)>,
    /// Every report that a derived line reads.
    reports: HashMap<ReportId, PointReport>,
}

impl DrawnRows {
    fn new(boxes: &Boxes, lines: &[Line], rows: Vec<PlotRow>) -> Self {
        let mut stored_lines: HashMap<_, Vec<usize>> = HashMap::new();
        let mut inputs = HashMap::new();
        for (position, line) in lines.iter().enumerate() {
            for read in boxes.reads(line) {
                if boxes.measure(line.series).is_some() {
                    stored_lines.entry(read).or_default().push(position);
                } else {
                    let next = inputs.len();
                    inputs.entry(read).or_insert(next);
                }
            }
        }

        let mut values = vec![HashMap::<Point, f64>::new(); inputs.len()];
        let mut reports = HashMap::new();
        let mut stored = Vec::new();
        for row in rows {
            for testbed in boxes.testbeds_of(row.testbed_id, row.spec_id) {
                let series = (row.head_id, testbed, row.variant_id, row.measure_id);
                let read = (series, &row.metric);
                if let Some(values) = inputs.get(&read).and_then(|input| values.get_mut(*input)) {
                    values.insert((row.report.id, row.iteration), row.value);
                    reports
                        .entry(row.report.id)
                        .or_insert_with(|| row.report.clone());
                }
                stored.extend(
                    stored_lines
                        .get(&read)
                        .into_iter()
                        .flatten()
                        .map(|position| (*position, row.clone())),
                );
            }
        }

        let mut derived = Vec::new();
        for (position, Line { series, metric }) in lines.iter().enumerate() {
            let (Some(formula), Some((_, _, parameters))) =
                (boxes.formulas.get(series.formula), boxes.variant(*series))
            else {
                continue;
            };
            if let Draws::Derived(calculation) = &formula.draws {
                let points =
                    calculation.points(parameters, metric.as_ref(), |measure_id, metric| {
                        let series = boxes.key(*series, measure_id)?;
                        values.get(*inputs.get(&(series, metric))?)
                    });
                derived.extend(
                    points
                        .into_iter()
                        .map(|(point, value)| (position, point, value)),
                );
            }
        }
        Self {
            stored,
            derived,
            reports,
        }
    }

    /// The thresholds that drew a boundary on the lines.
    fn checked_thresholds(&self) -> impl Iterator<Item = ThresholdId> {
        self.stored
            .iter()
            .filter_map(|(_, row)| row.check.map(|check| check.threshold_id))
    }
}

/// The checks of a line's latest checked point, with where that point falls.
type LatestChecks = Option<((ReportOrder, u32), Vec<PointCheck>)>;

/// A line follows the threshold that checked its latest checked point.
fn followed_checks(rows: &[(usize, PlotRow)], lines: usize) -> Vec<Option<PointCheck>> {
    let mut latest: Vec<LatestChecks> = vec![None; lines];
    for (position, row) in rows {
        let (Some(check), Some(slot)) = (row.check, latest.get_mut(*position)) else {
            continue;
        };
        let order = (row.report.order(), row.iteration.0);
        match slot.as_ref().map(|(kept, _)| order.cmp(kept)) {
            Some(Ordering::Less) => {},
            Some(Ordering::Equal) => {
                if let Some((_, checks)) = slot {
                    checks.push(check);
                }
            },
            Some(Ordering::Greater) | None => *slot = Some((order, vec![check])),
        }
    }
    latest
        .into_iter()
        .map(|latest| latest.and_then(|(_, checks)| PointCheck::choose(checks)))
        .collect()
}

/// The drawn lines with their columns.
struct Plot {
    lines: Vec<Line>,
    checks: Vec<Option<PointCheck>>,
    points: super::Points,
    series: Vec<SeriesBuilder>,
    /// The changepoint model that watches each line no threshold checked, once read.
    changepoint_models: Vec<Option<ModelId>>,
    /// Each line's changepoints, once read.
    #[cfg(feature = "plus")]
    changepoints: Vec<Vec<JsonConsoleLineChangepoint>>,
}

impl Plot {
    fn new(lines: Vec<Line>, rows: DrawnRows, counterparts: &Counterparts) -> Self {
        Self::following(lines, rows, counterparts, followed_checks)
    }

    /// The drawn lines, each following the threshold of the check that `follow`
    /// picks for it from the rows it draws, with the limits of that threshold's
    /// counterparts where it has none of its own.
    fn following<F>(
        lines: Vec<Line>,
        rows: DrawnRows,
        counterparts: &Counterparts,
        follow: F,
    ) -> Self
    where
        F: FnOnce(&[(usize, PlotRow)], usize) -> Vec<Option<PointCheck>>,
    {
        let DrawnRows {
            stored: rows,
            derived,
            reports,
        } = rows;

        let mut points = PointsBuilder::default();
        for (_, row) in &rows {
            points.add(&row.report, row.iteration);
        }
        for (_, (report_id, iteration), _) in &derived {
            if let Some(report) = reports.get(report_id) {
                points.add(report, *iteration);
            }
        }
        let points = points.build();
        let checks = follow(&rows, lines.len());

        let mut series = lines
            .iter()
            .map(|_| SeriesBuilder::new(points.json.x.len()))
            .collect::<Vec<_>>();
        for (position, row) in rows {
            let (Some(point), Some(builder)) = (
                points.index.get(&(row.report.id, row.iteration)).copied(),
                series.get_mut(position),
            ) else {
                continue;
            };
            builder.value(point, row.value);
            let followed = checks
                .get(position)
                .and_then(Option::as_ref)
                .map(|check| check.threshold_id);
            let (Some(check), Some(followed)) = (row.check, followed) else {
                continue;
            };
            if check.threshold_id == followed {
                builder.limits(point, check.limits, check.alert);
            } else if counterparts.of(followed, check.threshold_id) {
                builder.counterpart_limits(point, check.limits);
            }
        }
        for (position, point, value) in derived {
            if let (Some(point), Some(builder)) =
                (points.index.get(&point), series.get_mut(position))
            {
                builder.value(*point, value);
            }
        }

        Self {
            lines,
            checks,
            points,
            series,
            changepoint_models: Vec::new(),
            #[cfg(feature = "plus")]
            changepoints: Vec::new(),
        }
    }

    fn model_ids(&self) -> Vec<ModelId> {
        unique(
            self.checks
                .iter()
                .flatten()
                .map(|check| check.model_id)
                .chain(self.changepoint_models.iter().flatten().copied()),
        )
    }

    /// The plot with the changepoint model that watches each stored line no threshold checked, in
    /// one read for all of them, and none when there is no such line.
    #[cfg(feature = "plus")]
    fn with_changepoint_models(
        self,
        conn: &mut DbConnection,
        boxes: &Boxes,
    ) -> diesel::QueryResult<Self> {
        let places = self
            .lines
            .iter()
            .zip(&self.checks)
            .map(|(Line { series, .. }, check)| {
                if check.is_some() {
                    return None;
                }
                Some((
                    boxes.head_id(*series)?,
                    boxes.testbed(*series)?.testbed.0,
                    boxes.measure(*series)?,
                ))
            })
            .collect::<Vec<_>>();
        let heads = unique(places.iter().flatten().map(|(head_id, ..)| *head_id));
        if heads.is_empty() {
            return Ok(self);
        }
        let testbeds = unique(
            places
                .iter()
                .flatten()
                .map(|(_, testbed_id, _)| *testbed_id),
        );
        let measures = unique(places.iter().flatten().map(|(_, _, measure)| measure.0));
        let watchers = ChangepointWatchers::load(conn, &heads, &testbeds, Some(&measures))?;
        let changepoint_models = self
            .lines
            .iter()
            .zip(places)
            .map(|(Line { series, metric }, place)| {
                let (head_id, testbed_id, (_, measure, ..)) = place?;
                let (_, _, parameters) = boxes.variant(*series)?;
                watchers
                    .of_line(head_id, testbed_id, *measure, parameters, metric.as_ref()?)
                    .next()
                    .map(|watcher| watcher.model_id)
            })
            .collect();
        Ok(Self {
            changepoint_models,
            ..self
        })
    }

    /// The plot with each line's active and dismissed changepoints on a version it has a point
    /// at, in version order. A line read under a spec takes the changepoints read under it, and
    /// one read under every spec takes each spec's, as its points are.
    #[cfg(feature = "plus")]
    fn with_changepoints(
        self,
        conn: &mut DbConnection,
        boxes: &Boxes,
    ) -> diesel::QueryResult<Self> {
        let versions = self.points.versions();
        let numbers = versions.iter().flatten().map(|version| version.0);
        let (Some(first), Some(last)) = (numbers.clone().min(), numbers.max()) else {
            return Ok(self);
        };
        let rows = changepoint_rows(
            conn,
            boxes,
            &self.lines,
            (VersionNumber(first), VersionNumber(last)),
        )?;
        let changepoints = self
            .lines
            .iter()
            .zip(&self.series)
            .map(|(Line { series, metric }, builder)| {
                let (Some(head_id), Some(testbed), Some(variant), Some(measure)) = (
                    boxes.head_id(*series),
                    boxes.testbed(*series),
                    boxes.variant(*series),
                    boxes.measure(*series),
                ) else {
                    return Vec::new();
                };
                let read = rows
                    .iter()
                    .filter(
                        |(
                            (row_head, row_testbed, row_spec, row_variant, row_measure, row_metric),
                            _,
                        )| {
                            *row_head == head_id
                                && *row_testbed == testbed.testbed.0
                                && testbed.spec_id.is_none_or(|spec| *row_spec == Some(spec))
                                && *row_variant == variant.0
                                && *row_measure == measure.0
                                && Some(row_metric) == metric.as_ref()
                        },
                    )
                    .filter_map(|(_, (uuid, version, mean_before, mean_after, state))| {
                        Some(JsonConsoleLineChangepoint {
                            uuid: *uuid,
                            version: *version,
                            mean_before: *mean_before,
                            mean_after: *mean_after,
                            status: state.status()?,
                        })
                    })
                    .collect();
                LineSteps::new(&builder.y, &versions, read).changepoints
            })
            .collect();
        Ok(Self {
            changepoints,
            ..self
        })
    }

    fn into_json(
        self,
        boxes: Boxes,
        models: &HashMap<ModelId, JsonConsoleModel>,
        window: JsonConsoleWindow,
        total: usize,
    ) -> JsonConsolePerf {
        let Self {
            lines,
            checks,
            points,
            series,
            changepoint_models,
            #[cfg(feature = "plus")]
            changepoints,
        } = self;
        let mut changepoint_models = changepoint_models.into_iter();
        #[cfg(feature = "plus")]
        let mut changepoints = changepoints.into_iter();
        let mut tables = Tables::default();
        let mut branches = Vec::new();
        let mut branch_index = HashMap::new();
        let mut testbeds = Vec::new();
        let mut testbed_index = HashMap::new();
        let lines = lines
            .into_iter()
            .zip(checks)
            .zip(series)
            .filter_map(|((line, check), series)| {
                let Line {
                    series: line,
                    metric,
                } = line;
                // Taken first, so a line left out below leaves its own with it.
                let changepoint_model = changepoint_models.next().flatten();
                #[cfg(feature = "plus")]
                let changepoints = changepoints.next().unwrap_or_default();
                let branch_head = boxes.branches.get(line.branch)?;
                let testbed_spec = boxes.testbed(line)?;
                let (benchmark, _) = boxes.benchmarks.get(line.benchmark)?;
                let variant = boxes.variant(line)?;
                let branch = *branch_index
                    .entry((branch_head.branch.0, branch_head.head_id))
                    .or_insert_with(|| {
                        branches.push(branch_head.json());
                        super::to_index(branches.len() - 1)
                    });
                let testbed = *testbed_index
                    .entry((testbed_spec.testbed.0, testbed_spec.spec_id))
                    .or_insert_with(|| {
                        testbeds.push(testbed_spec.json());
                        super::to_index(testbeds.len() - 1)
                    });
                let benchmark = tables.benchmark(benchmark);
                let variant = tables.variant(variant, benchmark);
                let measure = boxes.measure(line).map(|measure| tables.measure(measure));
                let model = check
                    .and_then(|check| models.get(&check.model_id))
                    .map(|model| tables.model_json(*model));
                let changepoint_model = changepoint_model
                    .and_then(|model_id| models.get(&model_id))
                    .map(|model| tables.model_json(*model));
                Some(JsonConsolePerfLine {
                    branch,
                    testbed,
                    benchmark,
                    variant,
                    formula: super::to_index(line.formula),
                    measure,
                    metric,
                    model,
                    changepoint_model,
                    series: series.build(),
                    #[cfg(feature = "plus")]
                    changepoints,
                })
            })
            .collect();
        let Tables {
            benchmarks,
            variants,
            measures,
            models,
            ..
        } = tables;
        JsonConsolePerf {
            window,
            total: u32::try_from(total).unwrap_or(u32::MAX),
            lines,
            points: points.json,
            reports: points.reports,
            branches,
            testbeds,
            benchmarks,
            variants,
            measures,
            formulas: boxes
                .formulas
                .into_iter()
                .map(|formula| formula.json)
                .collect(),
            models,
        }
    }
}

/// The active and dismissed changepoints on the lines' heads, testbeds, variants, and measures,
/// on a version from `first` to `last`, in version order.
#[cfg(feature = "plus")]
fn changepoint_rows(
    conn: &mut DbConnection,
    boxes: &Boxes,
    lines: &[Line],
    (first, last): (VersionNumber, VersionNumber),
) -> diesel::QueryResult<Vec<ChangepointRow>> {
    // No changepoint is found on a derived line.
    let series = || {
        lines
            .iter()
            .map(|line| line.series)
            .filter(|series| boxes.measure(*series).is_some())
    };
    schema::changepoint::table
        .inner_join(
            schema::version::table.on(schema::version::id.eq(schema::changepoint::version_id)),
        )
        .filter(
            schema::changepoint::head_id
                .eq_any(unique(series().filter_map(|series| boxes.head_id(series)))),
        )
        .filter(schema::changepoint::testbed_id.eq_any(unique(
            series().filter_map(|series| boxes.testbed(series).map(|testbed| testbed.testbed.0)),
        )))
        .filter(schema::changepoint::variant_id.eq_any(unique(
            series().filter_map(|series| boxes.variant(series).map(|variant| variant.0)),
        )))
        .filter(schema::changepoint::measure_id.eq_any(unique(
            series().filter_map(|series| boxes.measure(series).map(|measure| measure.0)),
        )))
        .filter(
            schema::changepoint::status
                .eq_any([ChangepointState::Active, ChangepointState::Dismissed]),
        )
        .filter(schema::version::number.between(first, last))
        .order((schema::version::number, schema::changepoint::id))
        .select((
            (
                schema::changepoint::head_id,
                schema::changepoint::testbed_id,
                schema::changepoint::spec_id,
                schema::changepoint::variant_id,
                schema::changepoint::measure_id,
                schema::changepoint::metric,
            ),
            (
                schema::changepoint::uuid,
                schema::version::number,
                schema::changepoint::mean_before,
                schema::changepoint::mean_after,
                schema::changepoint::status,
            ),
        ))
        .load::<ChangepointRow>(conn)
}
