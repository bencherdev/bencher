use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap, HashSet},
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
    error::{
        BencherResource, ErrorCode, api_error, resource_not_found_err, resource_not_found_error,
        with_auth_hint,
    },
    model::{
        project::{
            ProjectId, QueryProject,
            benchmark::BenchmarkId,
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
    RunQueryDsl as _, connection::DefaultLoadingMode, query_dsl::LoadQuery,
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
    model_json, to_index, unique,
};
use crate::{
    budget::{Budget, Part, within},
    perf::DEFAULT_REPORT_HISTORY,
    search::{
        Lookup, ReportWindow, Search, Sought, Way, heads_of_report, metrics_of_result, read_by_id,
        read_newest, read_whole, results_of_search, to_i64,
    },
};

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
    let plot = PlotQuery {
        query: query.clone(),
        read_window: Window::new(start_time, end_time),
        window,
    };
    let json = draw(conn, &project, vec![plot], Budget::REQUEST)?
        .pop()
        .ok_or_else(|| resource_not_found_error(BencherResource::Plot, &project, "no plot"))?;
    Ok((project, query, json))
}

/// A plot query over a window already resolved, as `window` echoes it. Its measures are among its
/// formulas.
pub(super) struct PlotQuery {
    pub query: JsonConsolePerfQuery<JsonFormula>,
    pub read_window: Window,
    pub window: JsonConsoleWindow,
}

/// The lines of each plot query, which are chosen within one budget.
pub(super) fn draw(
    conn: &mut DbConnection,
    project: &QueryProject,
    plots: Vec<PlotQuery>,
    budget: Budget,
) -> Result<Vec<JsonConsolePerf>, HttpError> {
    let mut asked = Vec::with_capacity(plots.len());
    let mut windows = Vec::with_capacity(plots.len());
    for PlotQuery {
        query,
        read_window,
        window,
    } in plots
    {
        asked.push(Asked::new(conn, project, query, read_window)?);
        windows.push(window);
    }
    plot_lines(conn, asked, budget)
        .map_err(resource_not_found_err!(Metric, project))?
        .into_iter()
        .zip(windows)
        .map(|(lines, window)| draw_lines(conn, project, lines, window))
        .collect()
}

fn draw_lines(
    conn: &mut DbConnection,
    project: &QueryProject,
    lines: Lines,
    window: JsonConsoleWindow,
) -> Result<JsonConsolePerf, HttpError> {
    let Lines {
        window: read_window,
        boxes,
        drawn,
        total,
        more,
    } = lines;
    let rows = plot_rows(conn, &boxes, &drawn, read_window)
        .map_err(resource_not_found_err!(Metric, project))?;
    let rows = DrawnRows::new(&boxes, &drawn, rows);

    let counterparts = Counterparts::read(conn, rows.checked_thresholds())
        .map_err(resource_not_found_err!(Threshold, project))?;
    let plot = Plot::new(drawn, rows, &counterparts);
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
    let mut json = plot.into_json(boxes, &models, window, (total, more));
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
        formulas: vec![Formula::line(measure, metric.clone())],
    };
    let lines = vec![Line::only(metric)];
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
    let mut json = plot.into_json(boxes, &models, window, (1, false));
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
        formulas: vec![Formula::line(measure, metric.clone())],
    };
    let lines = vec![Line::only(metric)];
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
    let mut json = plot.into_json(boxes, &models, window, (1, false));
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

    fn on(self, testbed_ids: Vec<TestbedId>) -> ReportWindow {
        let Self {
            start_time,
            end_time,
        } = self;
        ReportWindow::new(testbed_ids, start_time, Some(end_time), None)
    }
}

/// A plot query with its dimensions read.
struct Asked {
    window: Window,
    dimensions: Dimensions,
    parameters: Option<Vec<ParameterSet>>,
    /// The metric names in the query, or `None` where it draws every name reported in the window.
    names: Option<Vec<MetricName>>,
}

/// The dimensions a query names, resolved in their order. A value that does not
/// resolve is left out, so the rest of the query still draws.
struct Dimensions {
    branches: Vec<BranchHead>,
    testbeds: Vec<TestbedSpec>,
    benchmarks: Vec<BenchmarkRow>,
    formulas: Vec<Formula>,
}

impl Dimensions {
    fn testbed_ids(&self) -> Vec<TestbedId> {
        unique(self.testbeds.iter().map(|testbed| testbed.testbed.0))
    }
}

impl Asked {
    fn new(
        conn: &mut DbConnection,
        project: &QueryProject,
        query: JsonConsolePerfQuery<JsonFormula>,
        window: Window,
    ) -> Result<Self, HttpError> {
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
        let dimensions = Dimensions {
            branches: branch_heads(conn, project, &branches, &heads)
                .map_err(resource_not_found_err!(Branch, project))?,
            testbeds: testbed_specs(
                conn,
                project,
                &testbeds,
                #[cfg(feature = "plus")]
                &specs,
            )
            .map_err(resource_not_found_err!(Testbed, project))?,
            benchmarks: benchmark_rows(conn, project, &benchmarks)
                .map_err(resource_not_found_err!(Benchmark, project))?,
            formulas: formula_rows(conn, project, &formulas)
                .map_err(resource_not_found_err!(Measure, project))?,
        };
        Ok(Self {
            window,
            dimensions,
            parameters,
            names: metrics.map(|metrics| first_of_each(metrics, Clone::clone)),
        })
    }

    /// Whether a formula draws a line for every variant, reported in the window or not.
    fn draws_every_variant(&self) -> bool {
        self.dimensions
            .formulas
            .iter()
            .any(|formula| match &formula.draws {
                Draws::Stored { metric, .. } => metric.is_some() || self.names.is_some(),
                Draws::Derived(_) => false,
            })
    }

    /// The measures whose lines depend on what each variant reported in the window.
    fn reported_measures(&self) -> Vec<MeasureId> {
        let mut measures = Vec::new();
        for formula in &self.dimensions.formulas {
            match &formula.draws {
                Draws::Stored { measure, metric } => {
                    if metric.is_none() && self.names.is_none() {
                        measures.push(measure.0);
                    }
                },
                Draws::Derived(derived) => measures.extend(derived.measures()),
            }
        }
        unique(measures.into_iter())
    }

    /// What the reports of the window are searched for, unless no line depends on it: the variants
    /// that the filter matches while those are few, and otherwise the benchmarks, which reads only
    /// the variants that reported.
    fn sought(&self, matched: Option<&Matched>) -> Option<Sought> {
        if self.reported_measures().is_empty() {
            return None;
        }
        Some(match matched {
            Some(matched) if !matched.more && matched.total <= MAX_SOUGHT_VARIANTS => {
                Sought::Variants(matched.variant_ids.clone())
            },
            Some(_) | None => {
                let benchmarks = self.dimensions.benchmarks.iter();
                Sought::Benchmarks(benchmarks.map(|(id, ..)| *id).collect())
            },
        })
    }

    fn lookup(&self, sought: &Sought, testbed_ids: Vec<TestbedId>) -> Lookup {
        Lookup {
            window: self.window.on(testbed_ids),
            head_ids: unique(self.dimensions.branches.iter().map(|branch| branch.head_id)),
            sought: sought.clone(),
        }
    }

    /// What each variant reported, from at most `limit` metrics.
    fn reported(
        &self,
        conn: &mut DbConnection,
        lookup: &Lookup,
        search: &Search,
        limit: usize,
        names: &mut HashMap<MetricName, u32>,
    ) -> diesel::QueryResult<Part<HashSet<ReportedKey>>> {
        let Dimensions {
            branches,
            testbeds,
            benchmarks,
            formulas: _,
        } = &self.dimensions;
        let measure_ids = self.reported_measures();
        let rows = reported_rows(lookup, search, &measure_ids, limit.saturating_add(1))
            .load_iter::<ReportedRow, DefaultLoadingMode>(conn)?;
        let mut metrics = HashSet::new();
        let mut spent = 0;
        for row in rows {
            if spent == limit {
                return Ok(Part {
                    read: metrics,
                    spent,
                    cut: true,
                });
            }
            spent += 1;
            let ((head_id, testbed_id, spec_id), (benchmark_id, variant, _), measure, name) = row?;
            let (Some(branch), Some(benchmark)) = (
                branches.iter().position(|branch| branch.head_id == head_id),
                benchmarks.iter().position(|(id, ..)| *id == benchmark_id),
            ) else {
                continue;
            };
            let next = to_index(names.len());
            let metric = *names.entry(name).or_insert(next);
            for (testbed, _) in testbeds.iter().enumerate().filter(|(_, testbed)| {
                testbed.testbed.0 == testbed_id
                    && testbed.spec_id.is_none_or(|spec| spec_id == Some(spec))
            }) {
                metrics.insert(ReportedKey {
                    place: Place {
                        branch: to_index(branch),
                        testbed: to_index(testbed),
                        benchmark: to_index(benchmark),
                        variant,
                    },
                    measure,
                    metric,
                });
            }
        }
        Ok(Part {
            read: metrics,
            spent,
            cut: false,
        })
    }

    /// The variants that reported and that the filter matches, each with the formulas that it has
    /// every number for, or `None` when they are all of them with every formula.
    fn numbered(
        &self,
        conn: &mut DbConnection,
        metrics: &HashSet<ReportedKey>,
    ) -> diesel::QueryResult<Option<HashMap<VariantId, FormulaSet>>> {
        let formulas = &self.dimensions.formulas;
        if self.parameters.is_none() && !formulas.iter().any(Formula::reads_parameters) {
            return Ok(None);
        }
        let variant_ids = metrics.iter().map(|key| key.place.variant).collect();
        read_by_id(variant_ids, |ids| {
            let variants = variant_rows(conn, ids.iter().copied())?;
            Ok(variants
                .into_iter()
                .filter(|variant| {
                    self.parameters
                        .as_ref()
                        .is_none_or(|parameters| matches(parameters, variant))
                })
                .map(|(id, _, parameters)| {
                    let numbered = (0..)
                        .zip(formulas)
                        .filter(|(_, formula)| formula.has_numbers(&parameters))
                        .map(|(formula, _)| formula);
                    (id, numbered.collect())
                }))
        })
        .map(Some)
    }

    /// How the formulas name the lines, each stored line by the first formula that names it.
    fn naming(&self, reported: &[MetricName]) -> Naming {
        let numbers = self.names.as_ref().map(|names| {
            let numbers = names.iter().map(|name| metric_number(reported, name));
            numbers.collect::<Vec<_>>()
        });
        let mut naming = Naming::default();
        // The stored lines named so far, and the measures that draw each metric reported.
        let mut drawn = HashSet::<(MeasureId, &MetricName)>::new();
        let mut whole = HashSet::new();
        for (formula, Formula { draws, .. }) in (0..).zip(&self.dimensions.formulas) {
            match draws {
                Draws::Stored { measure, metric } => {
                    let measure = measure.0;
                    let metrics = match (metric, &self.names) {
                        (Some(metric), _) => slice::from_ref(metric),
                        (None, Some(names)) => names,
                        (None, None) => {
                            if whole.insert(measure) {
                                let drawn = drawn
                                    .iter()
                                    .filter(|(of, _)| *of == measure)
                                    .filter_map(|(_, name)| metric_number(reported, name));
                                let read = Read::Stored(measure, drawn.collect());
                                naming.read.push((formula, read));
                            }
                            continue;
                        },
                    };
                    let metrics = (0..)
                        .zip(metrics)
                        .filter(|(_, name)| drawn.insert((measure, *name)));
                    naming.named.extend(metrics.map(|(metric, name)| NamedLine {
                        formula,
                        metric,
                        measure,
                        before: metric_number(reported, name).filter(|_| whole.contains(&measure)),
                    }));
                },
                Draws::Derived(derived) => {
                    let own = derived.own().map(|(measure, name)| {
                        metric_number(reported, name).map(|metric| (measure, metric))
                    });
                    // With a metric that no variant reported, the formula has no line.
                    if let Some(own) = own.collect() {
                        let read = Read::Derived {
                            own,
                            paired: derived.paired().collect(),
                            names: numbers.clone(),
                        };
                        naming.read.push((formula, read));
                    }
                },
            }
        }
        naming
    }

    /// The first of the named lines of the plot, over the first variants of each benchmark.
    fn first_named(
        &self,
        variants: &[Vec<VariantRow>],
        named: &[NamedLine],
        metrics: &[ReportedKey],
    ) -> Vec<LineKey> {
        let Dimensions {
            branches, testbeds, ..
        } = &self.dimensions;
        let places = (0..).zip(branches).flat_map(|(branch, _)| {
            (0..).zip(testbeds).flat_map(move |(testbed, _)| {
                (0..).zip(variants).flat_map(move |(benchmark, variants)| {
                    variants.iter().map(move |(variant, ..)| Place {
                        branch,
                        testbed,
                        benchmark,
                        variant: *variant,
                    })
                })
            })
        });
        places
            .flat_map(|place| named.iter().map(move |line| (place, line)))
            .filter(|(place, line)| {
                line.before.is_none_or(|metric| {
                    let reported = ReportedKey {
                        place: *place,
                        measure: line.measure,
                        metric,
                    };
                    metrics.binary_search(&reported).is_err()
                })
            })
            .take(MAX_CONSOLE_PLOT_LINES)
            .map(|(place, line)| LineKey {
                place,
                formula: line.formula,
                metric: line.metric,
            })
            .collect()
    }

    /// The plot of these lines. Their variants are among `variants` or read now.
    fn lines(
        self,
        conn: &mut DbConnection,
        lines: Vec<LineKey>,
        mut variants: Vec<VariantRow>,
        reported: &[MetricName],
        (total, more): (usize, bool),
    ) -> diesel::QueryResult<Lines> {
        let known = variants.iter().map(|(id, ..)| *id).collect::<HashSet<_>>();
        let unknown = lines.iter().map(|line| line.place.variant);
        let unknown = unknown.filter(|id| !known.contains(id)).collect::<Vec<_>>();
        if !unknown.is_empty() {
            variants.extend(variant_rows(conn, unknown.into_iter())?);
        }
        variants.sort_by_key(|(id, ..)| *id);

        let names = lines
            .iter()
            .map(|line| self.metric_name(*line, reported))
            .collect::<Vec<_>>();
        let Self {
            window, dimensions, ..
        } = self;
        let Dimensions {
            branches,
            testbeds,
            benchmarks,
            formulas,
        } = dimensions;
        let mut benchmarks = benchmarks
            .into_iter()
            .map(|benchmark| (benchmark, Vec::<VariantRow>::new()))
            .collect::<Vec<_>>();
        let mut drawn = Vec::with_capacity(lines.len());
        for (line, metric) in lines.into_iter().zip(names) {
            let LineKey {
                place:
                    Place {
                        branch,
                        testbed,
                        benchmark,
                        variant,
                    },
                formula,
                metric: _,
            } = line;
            let (Some((_, of_benchmark)), Some(row)) = (
                benchmarks.get_mut(benchmark as usize),
                variants
                    .binary_search_by_key(&variant, |(id, ..)| *id)
                    .ok()
                    .and_then(|position| variants.get(position)),
            ) else {
                // The variant was deleted since it was found.
                continue;
            };
            let position = of_benchmark
                .iter()
                .position(|(id, ..)| *id == variant)
                .unwrap_or_else(|| {
                    of_benchmark.push(row.clone());
                    of_benchmark.len() - 1
                });
            drawn.push(Line {
                series: Series {
                    branch: branch as usize,
                    testbed: testbed as usize,
                    benchmark: benchmark as usize,
                    variant: position,
                    formula: formula as usize,
                },
                metric,
            });
        }
        Ok(Lines {
            window,
            boxes: Boxes {
                branches,
                testbeds,
                benchmarks,
                formulas,
            },
            drawn,
            total,
            more,
        })
    }

    /// The name of the metric that a line reads, if it is one.
    fn metric_name(&self, line: LineKey, reported: &[MetricName]) -> Option<MetricName> {
        let formula = self.dimensions.formulas.get(line.formula as usize)?;
        let own = match &formula.draws {
            Draws::Stored { metric, .. } => metric.as_ref(),
            Draws::Derived(derived) if derived.paired().next().is_none() => {
                return derived.own_name().cloned();
            },
            Draws::Derived(_) => None,
        };
        let names = self.names.as_deref().unwrap_or(reported);
        own.or_else(|| names.get(line.metric as usize)).cloned()
    }
}

/// The lines of a query in the order its boxes name them: branch, testbed, benchmark, variant in
/// creation order, formula, and metric.
struct Lines {
    window: Window,
    boxes: Boxes,
    /// The first [`MAX_CONSOLE_PLOT_LINES`] of them.
    drawn: Vec<Line>,
    total: usize,
    /// Whether the budget ended before every line was counted.
    more: bool,
}

/// The lines of each plot.
fn plot_lines(
    conn: &mut DbConnection,
    asked: Vec<Asked>,
    budget: Budget,
) -> diesel::QueryResult<Vec<Lines>> {
    let matched = matched_variants(conn, &asked, budget.variants)?;
    let sought = asked
        .iter()
        .zip(&matched)
        .map(|(asked, matched)| asked.sought(matched.as_ref()))
        .collect::<Vec<_>>();
    let searched = asked
        .iter()
        .zip(&sought)
        .filter_map(|(asked, sought)| Some((asked, sought.as_ref()?)))
        .collect::<Vec<_>>();
    let (reported, names) = reported(conn, &searched, budget)?;
    let mut reported = reported.into_iter();
    asked
        .into_iter()
        .zip(matched)
        .zip(sought)
        .map(|((asked, matched), sought)| {
            let reported = sought.and_then(|_| reported.next());
            chosen_lines(
                conn,
                asked,
                matched.unwrap_or_default(),
                reported.unwrap_or_default(),
                &names,
            )
        })
        .collect()
}

/// The most variants that each report is searched for one by one.
const MAX_SOUGHT_VARIANTS: usize = 1 << 10;

/// The lines of a plot: those that every matched variant has, and those of what each variant
/// reported in the window, whose metric names are numbered by `names`.
fn chosen_lines(
    conn: &mut DbConnection,
    asked: Asked,
    matched: Matched,
    reported: Reported,
    names: &[MetricName],
) -> diesel::QueryResult<Lines> {
    let Reported { mut metrics, more } = reported;
    let numbered = asked.numbered(conn, &metrics)?;
    if let Some(numbered) = &numbered {
        metrics.retain(|key| numbered.contains_key(&key.place.variant));
    }
    let mut metrics = Vec::from_iter(metrics);
    metrics.sort_unstable();

    let Naming { named, read } = asked.naming(names);
    let Dimensions {
        branches, testbeds, ..
    } = &asked.dimensions;
    let mut total = [branches.len(), testbeds.len(), named.len()]
        .into_iter()
        .fold(matched.total, usize::saturating_mul);
    let mut lines = Vec::new();
    for reported in metrics.chunk_by(|key, next| key.place == next.place) {
        let Some(ReportedKey { place, .. }) = reported.first().copied() else {
            continue;
        };
        let numbered = numbered
            .as_ref()
            .and_then(|numbered| numbered.get(&place.variant));
        for (formula, read) in &read {
            if numbered.is_some_and(|numbered| !numbered.contains(*formula)) {
                continue;
            }
            let metrics = read.metrics(reported);
            total += metrics.len();
            let left = MAX_CONSOLE_PLOT_LINES.saturating_sub(lines.len());
            lines.extend(metrics.into_iter().take(left).map(|metric| LineKey {
                place,
                formula: *formula,
                metric,
            }));
        }
        let drawn_before = named.iter().filter(|line| line.is_drawn_before(reported));
        total = total.saturating_sub(drawn_before.count());
    }
    lines.extend(asked.first_named(&matched.variants, &named, &metrics));
    lines.sort_unstable();
    lines.truncate(MAX_CONSOLE_PLOT_LINES);

    // Once the budget ended, a line can be of a variant that was not counted.
    let total = total.max(lines.len());
    let more = more || matched.more && !named.is_empty();
    let variants = matched.variants.into_iter().flatten().collect();
    asked.lines(conn, lines, variants, names, (total, more))
}

/// Where the dimensions of a line stand in the query, but for its formula and metric.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Place {
    branch: u32,
    testbed: u32,
    benchmark: u32,
    variant: VariantId,
}

/// A line by where its dimensions stand in the query, so the order of the keys is the order in
/// which the query names the lines.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct LineKey {
    place: Place,
    formula: u32,
    /// An index into the metric names of the query, or else into those that were reported.
    metric: u32,
}

/// Some of the formulas of a plot, by where they stand in it.
#[derive(Clone, Copy, Default)]
struct FormulaSet(u64);

impl FormulaSet {
    fn contains(self, formula: u32) -> bool {
        self.0 & Self::bit(formula) != 0
    }

    fn bit(formula: u32) -> u64 {
        1u64.checked_shl(formula).unwrap_or_default()
    }
}

impl FromIterator<u32> for FormulaSet {
    fn from_iter<I: IntoIterator<Item = u32>>(iter: I) -> Self {
        Self(
            iter.into_iter()
                .fold(0, |set, formula| set | Self::bit(formula)),
        )
    }
}

/// How the formulas of a plot name its lines.
#[derive(Default)]
struct Naming {
    named: Vec<NamedLine>,
    /// Each formula whose lines depend on what a variant reported, with where it stands.
    read: Vec<(u32, Read)>,
}

/// A stored line that every variant has, whether it reported in the window or not.
struct NamedLine {
    formula: u32,
    metric: u32,
    measure: MeasureId,
    /// The metric as it is numbered among those reported, if a formula before this one draws the
    /// line of each variant that reported it.
    before: Option<u32>,
}

impl NamedLine {
    fn is_drawn_before(&self, reported: &[ReportedKey]) -> bool {
        self.before
            .is_some_and(|metric| has_metric(of_measure(reported, self.measure), metric))
    }
}

/// What a formula reads of the metrics that a variant reported in the window. A metric is numbered
/// among those reported.
enum Read {
    /// Each metric of a measure, but for those whose line a formula before it draws.
    Stored(MeasureId, Vec<u32>),
    Derived {
        /// The metrics that every line reads.
        own: Vec<(MeasureId, u32)>,
        /// The measures of which a line reads the metric that names it.
        paired: Vec<MeasureId>,
        /// The metric names in the query, each if it was reported, or `None` for every name.
        names: Option<Vec<Option<u32>>>,
    },
}

impl Read {
    /// The metric of each line of a variant, in order, as [`LineKey`] holds it.
    fn metrics(&self, reported: &[ReportedKey]) -> Vec<u32> {
        match self {
            Self::Stored(measure, drawn) => of_measure(reported, *measure)
                .iter()
                .map(|key| key.metric)
                .filter(|metric| !drawn.contains(metric))
                .collect(),
            Self::Derived { own, paired, names } => {
                let has_own = own
                    .iter()
                    .all(|(measure, metric)| has_metric(of_measure(reported, *measure), *metric));
                let paired = paired
                    .iter()
                    .map(|measure| of_measure(reported, *measure))
                    .collect::<Vec<_>>();
                let is_paired = |metric| paired.iter().all(|metrics| has_metric(metrics, metric));
                match (paired.first(), names) {
                    _ if !has_own => Vec::new(),
                    (None, _) => vec![0],
                    (Some(_), Some(names)) => (0..)
                        .zip(names)
                        .filter(|(_, metric)| metric.is_some_and(is_paired))
                        .map(|(name, _)| name)
                        .collect(),
                    (Some(first), None) => first
                        .iter()
                        .map(|key| key.metric)
                        .filter(|metric| is_paired(*metric))
                        .collect(),
                }
            },
        }
    }
}

/// The metrics of a measure, of those that a variant reported.
fn of_measure(reported: &[ReportedKey], measure: MeasureId) -> &[ReportedKey] {
    let (_, from) = reported.split_at(reported.partition_point(|key| key.measure < measure));
    let (metrics, _) = from.split_at(from.partition_point(|key| key.measure == measure));
    metrics
}

fn has_metric(of_measure: &[ReportedKey], metric: u32) -> bool {
    of_measure
        .binary_search_by_key(&metric, |key| key.metric)
        .is_ok()
}

/// The number of a metric name among those reported.
fn metric_number(reported: &[MetricName], name: &MetricName) -> Option<u32> {
    reported.binary_search(name).ok().map(to_index)
}

/// What each variant reported in a window, each metric once.
#[derive(Default)]
struct Reported {
    metrics: HashSet<ReportedKey>,
    /// Whether the budget ended before the window did.
    more: bool,
}

/// A metric that a variant reported. In order, the metrics of one place come together, and those of
/// one measure there in name order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ReportedKey {
    place: Place,
    measure: MeasureId,
    /// An index into the metric names.
    metric: u32,
}

/// What each plot reported of what is sought in it, and the metric names in name order.
fn reported(
    conn: &mut DbConnection,
    plots: &[(&Asked, &Sought)],
    budget: Budget,
) -> diesel::QueryResult<(Vec<Reported>, Vec<MetricName>)> {
    let mut names = HashMap::new();
    let mut read =
        |conn: &mut DbConnection,
         (lookup, (_, asked)): &(Lookup, (usize, &Asked)),
         search: &Search,
         limit: usize| { asked.reported(conn, lookup, search, limit, &mut names) };
    let every = plots
        .iter()
        .enumerate()
        .map(|(plot, (asked, sought))| {
            let lookup = asked.lookup(sought, asked.dimensions.testbed_ids());
            (lookup, (plot, *asked))
        })
        .collect::<Vec<_>>();
    let whole = read_whole(conn, &every, budget.reports, budget.names, &mut read)?;
    let mut reported = if let Some(whole) = whole {
        whole
            .into_iter()
            .map(|metrics| Reported {
                metrics,
                more: false,
            })
            .collect()
    } else {
        let newest = plots
            .iter()
            .enumerate()
            .flat_map(|(plot, (asked, sought))| {
                let testbed_ids = asked.dimensions.testbed_ids().into_iter();
                testbed_ids.map(move |id| (asked.lookup(sought, vec![id]), (plot, *asked)))
            })
            .collect::<Vec<_>>();
        let read = read_newest(conn, &newest, budget.reports, budget.names, &mut read)?;
        let mut reported = Vec::new();
        reported.resize_with(plots.len(), Reported::default);
        for ((_, (plot, _)), (metrics, cut)) in newest.iter().zip(read) {
            if let Some(reported) = reported.get_mut(*plot) {
                reported.metrics.extend(metrics);
                reported.more |= cut;
            }
        }
        reported
    };

    // The names are numbered as they were met, in any order.
    let mut names = names.into_iter().collect::<Vec<(MetricName, u32)>>();
    names.sort_unstable();
    let order = names
        .iter()
        .enumerate()
        .map(|(position, (_, met))| (*met, to_index(position)))
        .collect::<HashMap<_, _>>();
    for Reported { metrics, .. } in &mut reported {
        *metrics = metrics
            .drain()
            .map(|key| ReportedKey {
                metric: order.get(&key.metric).copied().unwrap_or(key.metric),
                ..key
            })
            .collect();
    }
    Ok((reported, names.into_iter().map(|(name, _)| name).collect()))
}

type ReportedRow = (
    (HeadId, TestbedId, Option<SpecId>),
    (BenchmarkId, VariantId, ReportBenchmarkUuid),
    MeasureId,
    MetricName,
);

/// Every metric that the reports hold for what is sought.
fn reported_rows<'q>(
    lookup: &'q Lookup,
    search: &'q Search,
    measure_ids: &'q [MeasureId],
    limit: usize,
) -> impl LoadQuery<'q, DbConnection, ReportedRow> + use<'q> {
    let Lookup {
        window: _,
        head_ids,
        sought,
    } = lookup;
    let query = schema::report::table
        .inner_join(schema::head_version::table.on(heads_of_report()))
        .inner_join(schema::report_benchmark::table.on(results_of_search()))
        .inner_join(schema::metric::table.on(metrics_of_result()))
        .filter(search.holds())
        .filter(schema::head_version::head_id.eq_any(head_ids))
        .filter(sought.results())
        // SQLite would otherwise read every metric the measure ever had for each result.
        .filter((schema::metric::measure_id + 0).eq_any(measure_ids))
        .limit(to_i64(limit))
        .select((
            (
                schema::head_version::head_id,
                schema::report::testbed_id,
                schema::report::spec_id,
            ),
            (
                schema::report_benchmark::benchmark_id,
                schema::report_benchmark::variant_id,
                // Outside the covering report index, so SQLite seeks what is sought in a
                // report rather than scanning all of the report's rows.
                schema::report_benchmark::uuid,
            ),
            schema::metric::measure_id,
            schema::metric::name,
        ))
        .into_boxed();
    if search.way == Way::Newest {
        query.order((schema::report::end_time.desc(), schema::report::id.desc()))
    } else {
        query
    }
}

/// The first of each item with the same key, in order.
fn first_of_each<T, K: Eq + Hash, F: Fn(&T) -> K>(items: Vec<T>, key: F) -> Vec<T> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(key(item)))
        .collect()
}

/// The boxes of the query, with the variants of each benchmark that its lines draw, in creation
/// order.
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

impl Line {
    /// The one line of a plot of one line.
    fn only(metric: MetricName) -> Self {
        Self {
            series: Series {
                branch: 0,
                testbed: 0,
                benchmark: 0,
                variant: 0,
                formula: 0,
            },
            metric: Some(metric),
        }
    }
}

impl Boxes {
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

fn benchmark_rows(
    conn: &mut DbConnection,
    project: &QueryProject,
    benchmarks: &[BenchmarkUuid],
) -> diesel::QueryResult<Vec<BenchmarkRow>> {
    // The project is checked on the rows: filtered in SQL, it would draw SQLite
    // onto the project's index and through every benchmark the project has.
    let rows = schema::benchmark::table
        .filter(schema::benchmark::uuid.eq_any(benchmarks))
        .select((
            schema::benchmark::project_id,
            (
                schema::benchmark::id,
                schema::benchmark::uuid,
                schema::benchmark::name,
                schema::benchmark::slug,
            ),
        ))
        .load::<(ProjectId, BenchmarkRow)>(conn)?;
    Ok(benchmarks
        .iter()
        .filter_map(|benchmark_uuid| {
            rows.iter()
                .find(|(project_id, (_, uuid, ..))| {
                    uuid == benchmark_uuid && *project_id == project.id
                })
                .map(|(_, benchmark)| benchmark.clone())
        })
        .collect::<Vec<_>>())
    .map(|benchmarks| first_of_each(benchmarks, |benchmark| benchmark.0))
}

/// The variants a query matches.
#[derive(Default)]
struct Matched {
    /// The first that match of each benchmark, in creation order, as many as a plot draws.
    variants: Vec<Vec<VariantRow>>,
    /// All that match, while they are no more than [`MAX_SOUGHT_VARIANTS`].
    variant_ids: Vec<VariantId>,
    /// How many match over every benchmark, of those read.
    total: usize,
    /// Whether the budget ended before every variant was read.
    more: bool,
}

/// The variants that each plot matches, or `None` for a plot that only asks for those that
/// reported.
fn matched_variants(
    conn: &mut DbConnection,
    asked: &[Asked],
    limit: usize,
) -> diesel::QueryResult<Vec<Option<Matched>>> {
    let mut matched = asked
        .iter()
        .map(|asked| {
            (asked.draws_every_variant() || asked.parameters.is_some()).then(Matched::default)
        })
        .collect::<Vec<_>>();
    let reads = asked
        .iter()
        .zip(&matched)
        .enumerate()
        .filter(|(_, (_, matched))| matched.is_some())
        .flat_map(|(plot, (asked, _))| {
            let benchmarks = asked.dimensions.benchmarks.iter();
            benchmarks.map(move |(id, ..)| (plot, *id, asked.parameters.as_deref()))
        })
        .collect::<Vec<_>>();
    let read = within(limit, &reads, |(_, benchmark_id, parameters), limit| {
        first_matches(conn, *benchmark_id, *parameters, limit)
    })?;
    for ((plot, ..), part) in reads.iter().zip(read) {
        if let Some(Some(matched)) = matched.get_mut(*plot) {
            let FirstMatches {
                variants,
                variant_ids,
                total,
            } = part.read;
            matched.variants.push(variants);
            matched.variant_ids.extend(variant_ids);
            matched.total += total;
            matched.more |= part.cut;
        }
    }
    Ok(matched)
}

/// The variants of a benchmark that a parameters filter matches, as [`Matched`] holds them.
struct FirstMatches {
    variants: Vec<VariantRow>,
    variant_ids: Vec<VariantId>,
    total: usize,
}

/// The first variants of a benchmark that the parameters filter matches, and how many it matches,
/// of the `limit` read. The filter is resolved in memory, so what reaches SQL is row identifiers
/// and never a JSON predicate. A variant that never reported, such as the empty one every
/// benchmark is born with, has nothing to draw and is left out.
fn first_matches(
    conn: &mut DbConnection,
    benchmark_id: BenchmarkId,
    parameters: Option<&[ParameterSet]>,
    limit: usize,
) -> diesel::QueryResult<Part<FirstMatches>> {
    let rows = schema::variant::table
        .filter(schema::variant::benchmark_id.eq(benchmark_id))
        // The order of the benchmark's own index, so the limit ends the read.
        .order(schema::variant::parameters)
        .limit(to_i64(limit).saturating_add(1))
        .select((
            (
                schema::variant::id,
                schema::variant::uuid,
                schema::variant::parameters,
            ),
            diesel::dsl::exists(
                schema::report_benchmark::table
                    .filter(schema::report_benchmark::variant_id.eq(schema::variant::id)),
            ),
        ))
        .load_iter::<(VariantRow, bool), DefaultLoadingMode>(conn)?;
    let mut first = BTreeMap::new();
    let mut variant_ids = Vec::new();
    let mut total = 0;
    let mut spent = 0;
    let mut cut = false;
    for row in rows {
        if spent == limit {
            cut = true;
            break;
        }
        spent += 1;
        let (variant, reported) = row?;
        if reported && parameters.is_none_or(|parameters| matches(parameters, &variant)) {
            total += 1;
            if total <= MAX_SOUGHT_VARIANTS {
                variant_ids.push(variant.0);
            }
            first.insert(variant.0, variant);
            if first.len() > MAX_CONSOLE_PLOT_LINES {
                first.pop_last();
            }
        }
    }
    Ok(Part {
        read: FirstMatches {
            variants: first.into_values().collect(),
            variant_ids,
            total,
        },
        spent,
        cut,
    })
}

fn matches(parameters: &[ParameterSet], (_, _, set): &VariantRow) -> bool {
    parameters.iter().any(|filter| filter.is_subset_of(set))
}

fn variant_rows<I: Iterator<Item = VariantId>>(
    conn: &mut DbConnection,
    variant_ids: I,
) -> diesel::QueryResult<Vec<VariantRow>> {
    schema::variant::table
        .filter(schema::variant::id.eq_any(unique(variant_ids)))
        .select((
            schema::variant::id,
            schema::variant::uuid,
            schema::variant::parameters,
        ))
        .load(conn)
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
        (total, more): (usize, bool),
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
                        to_index(branches.len() - 1)
                    });
                let testbed = *testbed_index
                    .entry((testbed_spec.testbed.0, testbed_spec.spec_id))
                    .or_insert_with(|| {
                        testbeds.push(testbed_spec.json());
                        to_index(testbeds.len() - 1)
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
                    formula: to_index(line.formula),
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
            total: to_index(total),
            more,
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

#[cfg(test)]
mod tests {
    use bencher_json::{
        DateTime, JsonFormula, MetricName,
        project::console::{JsonConsolePerf, JsonConsolePerfQuery},
    };
    use diesel::connection::SimpleConnection as _;
    use serde_json::json;

    use super::{
        BenchmarkId, Budget, FirstMatches, JsonConsoleWindow, MAX_CONSOLE_PLOT_LINES,
        MAX_SOUGHT_VARIANTS, PlotQuery, Window, draw, first_matches,
    };
    use crate::test_db::{On, Plotted};

    /// The plots of every report in the first `seconds`, within one budget.
    fn plots(
        plotted: &mut Plotted,
        queries: &[JsonConsolePerfQuery<JsonFormula>],
        seconds: i64,
        budget: Budget,
    ) -> Vec<JsonConsolePerf> {
        let start_time = DateTime::try_from(0).unwrap();
        let end_time = DateTime::try_from(seconds).unwrap();
        let queries = queries
            .iter()
            .map(|query| PlotQuery {
                query: query.clone(),
                read_window: Window::new(start_time, end_time),
                window: JsonConsoleWindow {
                    start_time: start_time.into(),
                    end_time: end_time.into(),
                    clamped: false,
                },
            })
            .collect();
        draw(&mut plotted.conn, &plotted.project, queries, budget).unwrap()
    }

    fn plot(plotted: &mut Plotted, seconds: i64, budget: Budget) -> JsonConsolePerf {
        let query = plotted.query.clone();
        plots(plotted, &[query], seconds, budget).pop().unwrap()
    }

    /// Each line's parameters with the values it draws, oldest first.
    fn drawn(perf: &JsonConsolePerf) -> Vec<(String, Vec<f64>)> {
        perf.lines
            .iter()
            .map(|line| {
                (
                    perf.variants[line.variant as usize].parameters.to_string(),
                    line.series.y.iter().copied().flatten().collect(),
                )
            })
            .collect()
    }

    /// `expression` over variables that each read what `variables` binds them to.
    fn formula(expression: &str, variables: &serde_json::Value) -> JsonFormula {
        serde_json::from_value(json!({
            "expression": expression,
            "variables": variables,
            "units": "units",
        }))
        .unwrap()
    }

    /// The measure of a formula that is only one, as a variable of another formula reads it.
    fn every(formula: &JsonFormula) -> serde_json::Value {
        json!({ "measure": formula.only_measure() })
    }

    fn line(size: u32, values: &[f64]) -> (String, Vec<f64>) {
        (format!(r#"{{"size":{size}}}"#), values.to_vec())
    }

    // Kills: names read from the oldest reports up to the budget, and lines left uncounted without
    // a sign.
    #[test]
    fn names_over_the_budget_come_from_the_newest_reports() {
        let mut plotted = Plotted::new();
        plotted.report(3, &[(3, 1), (4, 1)]);
        plotted.report(1, &[(1, 1)]);
        plotted.report(2, &[(2, 1)]);
        plotted.query.metrics = None;

        let budget = Budget {
            names: 2,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(drawn(&perf), vec![line(3, &[3.0]), line(4, &[3.0])]);
        assert_eq!(perf.total, 2);
        assert!(perf.more);

        let whole = plot(&mut plotted, 10, Budget::REQUEST);
        assert_eq!(whole.total, 4);
        assert!(!whole.more);
    }

    /// A plot of the first benchmark, which ran in 8 reports, and one of a second, which ran in
    /// the 2 after them, each time the size 1 or the next size.
    fn two_plots(sizes: bool) -> (Plotted, [JsonConsolePerfQuery<JsonFormula>; 2]) {
        let mut plotted = Plotted::new();
        let first = plotted.query.clone();
        let mut second = first.clone();
        second.perf.benchmarks = vec![plotted.benchmark()];
        for (benchmark, seconds) in [(1, 1..=8), (2, 9..=10)] {
            let on = On {
                benchmark,
                ..On::FIRST
            };
            for (size, seconds) in (1..).zip(seconds) {
                plotted.report_on(on, seconds, &[(if sizes { size } else { 1 }, 1)]);
            }
        }
        (plotted, [first, second])
    }

    // Kills: plots of a page whose lines are each looked for as far as one request may, and a count
    // of them that stops without a sign.
    #[test]
    fn the_plots_of_a_page_share_its_variants_and_names() {
        let request = Budget::REQUEST;
        for (budget, named, first) in [
            (
                Budget {
                    variants: 10,
                    ..request
                },
                true,
                8,
            ),
            (
                Budget {
                    variants: 9,
                    ..request
                },
                true,
                7,
            ),
            (
                Budget {
                    names: 10,
                    ..request
                },
                false,
                8,
            ),
            (
                Budget {
                    names: 9,
                    ..request
                },
                false,
                7,
            ),
            (
                Budget {
                    reports: 10,
                    ..request
                },
                false,
                8,
            ),
            (
                Budget {
                    reports: 9,
                    ..request
                },
                false,
                5,
            ),
        ] {
            let (mut plotted, mut queries) = two_plots(true);
            if !named {
                for query in &mut queries {
                    query.metrics = None;
                }
            }
            let page = plots(&mut plotted, &queries, 10, budget);
            assert_eq!(
                page.iter()
                    .map(|plot| (plot.total, plot.more))
                    .collect::<Vec<_>>(),
                [(first, first < 8), (2, false)],
                "{budget:?}"
            );
        }
    }

    // Kills: the names of one testbed read as far as those of all of them may be, and names found on
    // one testbed drawn on another.
    #[test]
    fn the_testbeds_of_a_plot_share_its_names() {
        let mut plotted = Plotted::new();
        let testbed = plotted.testbed();
        plotted.query.perf.testbeds.push(testbed);
        #[cfg(feature = "plus")]
        plotted.query.perf.specs.push(None);
        plotted.query.metrics = None;
        for size in 1..=8 {
            plotted.report(i64::from(size), &[(size, 1)]);
        }
        let elsewhere = On {
            testbed: 2,
            ..On::FIRST
        };
        for size in 9..=10 {
            plotted.report_on(elsewhere, i64::from(size), &[(size, 1)]);
        }

        for (names, total) in [(10, 10), (9, 9)] {
            let budget = Budget {
                names,
                ..Budget::REQUEST
            };
            let perf = plot(&mut plotted, 10, budget);
            assert_eq!((perf.total, perf.more), (total, total < 10));
            let on = perf.lines.iter().map(|line| line.testbed);
            assert_eq!(on.filter(|testbed| *testbed == 1).count(), 2);
        }
    }

    // Kills: lines looked for only among the variants that the filter matched before the budget
    // ended, without a sign, and lines that the filter excludes drawn or counted once it did.
    #[test]
    fn a_filter_over_the_budget_draws_every_line_that_it_matches() {
        let mut plotted = Plotted::new();
        let second = plotted.benchmark();
        plotted.query.perf.benchmarks.push(second);
        plotted.query.metrics = None;
        for benchmark in 1..=2 {
            let on = On {
                benchmark,
                ..On::FIRST
            };
            plotted.report_on(on, 1, &[(1, 1), (2, 1), (3, 1)]);
        }

        for (filter, sizes) in [("{}", 1..=3), (r#"{"size":2}"#, 2..=2)] {
            plotted.query.perf.parameters = Some(vec![filter.parse().unwrap()]);
            for variants in [1, Budget::REQUEST.variants] {
                let budget = Budget {
                    variants,
                    ..Budget::REQUEST
                };
                let perf = plot(&mut plotted, 10, budget);
                let of_both = sizes.clone().chain(sizes.clone());
                let lines = of_both.map(|size| line(size, &[1.0]));
                assert_eq!(drawn(&perf), lines.collect::<Vec<_>>(), "{filter}");
                assert_eq!(perf.total as usize, perf.lines.len());
                assert!(!perf.more, "each of them was found in the window");
            }
        }
    }

    // Kills: every variant that a filter matches held, when a plot draws or looks for only so many of
    // the first, all of what a plot looks for held when it draws fewer, and lines looked for only among
    // those that are held.
    #[test]
    fn only_the_first_variants_of_a_benchmark_are_held() {
        let mut plotted = Plotted::new();
        let last = u32::try_from(MAX_SOUGHT_VARIANTS).unwrap() + 2;
        let sizes = (1..=last).rev().map(|size| (size, 1)).collect::<Vec<_>>();
        plotted.report(1, &sizes);

        let benchmark_id = BenchmarkId::try_from_raw(1).unwrap();
        let limit = Budget::REQUEST.variants;
        let part = first_matches(&mut plotted.conn, benchmark_id, None, limit).unwrap();
        let FirstMatches {
            variants,
            variant_ids,
            total,
        } = part.read;
        assert_eq!(total, MAX_SOUGHT_VARIANTS + 2);
        assert_eq!(variant_ids.len(), MAX_SOUGHT_VARIANTS);
        let sizes = (3..=last).rev().take(MAX_CONSOLE_PLOT_LINES);
        assert_eq!(
            variants
                .iter()
                .map(|(_, _, parameters)| parameters.to_string())
                .collect::<Vec<_>>(),
            sizes
                .map(|size| format!(r#"{{"size":{size}}}"#))
                .collect::<Vec<_>>()
        );

        plotted.query.metrics = None;
        plotted.query.perf.parameters = Some(vec!["{}".parse().unwrap()]);
        let perf = plot(&mut plotted, 10, Budget::REQUEST);
        assert_eq!(perf.total as usize, total, "each of them reported");
    }

    // Kills: a formula that pairs a metric with one of another report, variant, or name, a line of
    // a formula that lacks a metric only because the budget ended, without a sign, and a formula
    // that is drawn from what no report of the window has.
    #[test]
    fn a_formula_over_the_budget_draws_the_newest_that_has_every_metric() {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].clone();
        let bytes = JsonFormula::of_measure(plotted.measure("bytes"), None);
        for seconds in 1..=4 {
            let size = u32::try_from(seconds).unwrap();
            plotted.report(seconds, &[(size, 1)]);
        }
        plotted.also(1..=4, 2, "value", 10.0);
        plotted.query.metrics = None;
        plotted.query.formulas = vec![formula(
            "b / t",
            &json!({ "b": every(&bytes), "t": every(&latency) }),
        )];

        // The two metrics of the last report, and one of the report before it.
        let budget = Budget {
            names: 3,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(drawn(&perf), vec![line(4, &[10.0])]);
        assert_eq!((perf.total, perf.more), (1, true));

        let whole = plot(&mut plotted, 10, Budget::REQUEST);
        let every = (1..=4).map(|size| line(size, &[10.0]));
        assert_eq!(drawn(&whole), every.collect::<Vec<_>>());
        assert_eq!((whole.total, whole.more), (4, false));
    }

    // Kills: lines that every variant has drawn before or after all of those that depend on what
    // each reported, or left out of the first ones because the others fill the plot.
    #[test]
    fn the_first_lines_are_those_that_the_query_names_first() {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].clone();
        let sizes = (1..=40).map(|size| (size, 1)).collect::<Vec<_>>();
        plotted.report(1, &sizes);
        // A variant that reported before the window has the named line, and it is empty.
        plotted.report(-5, &[(41, 1)]);
        plotted.query.metrics = None;
        let named =
            JsonFormula::of_measure(latency.only_measure().unwrap(), Some(MetricName::value()));
        let derived = formula("t * 2", &json!({ "t": every(&latency) }));

        for (formulas, of_each) in [
            (vec![named.clone(), derived.clone()], [1.0, 2.0]),
            (vec![derived, named], [2.0, 1.0]),
        ] {
            plotted.query.formulas = formulas;
            let perf = plot(&mut plotted, 10, Budget::REQUEST);
            let first = (1..=32).flat_map(|size| of_each.map(|value| line(size, &[value])));
            assert_eq!(drawn(&perf), first.collect::<Vec<_>>());
            assert_eq!((perf.total, perf.more), (81, false));
        }
    }

    // Kills: a line drawn twice when a formula names it and one before it draws every metric, one
    // left out where the first of them has nothing to draw, and fewer lines counted than drawn.
    #[test]
    fn a_line_of_two_formulas_is_of_the_first() {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].clone();
        plotted.report(1, &[(1, 1), (2, 1)]);
        plotted.report(-5, &[(3, 1)]);
        plotted.query.metrics = None;
        let named =
            JsonFormula::of_measure(latency.only_measure().unwrap(), Some(MetricName::value()));

        for (formulas, of) in [
            ([latency.clone(), named.clone()], [0, 0, 1]),
            ([named, latency], [0, 0, 0]),
        ] {
            plotted.query.formulas = formulas.to_vec();
            let perf = plot(&mut plotted, 10, Budget::REQUEST);
            let lines = vec![line(1, &[1.0]), line(2, &[1.0]), line(3, &[])];
            assert_eq!(drawn(&perf), lines);
            assert!(perf.lines.iter().map(|line| line.formula).eq(of));
            assert_eq!((perf.total, perf.more), (3, false));

            let budget = Budget {
                variants: 1,
                ..Budget::REQUEST
            };
            let perf = plot(&mut plotted, 10, budget);
            assert!(perf.total as usize >= perf.lines.len());
            assert!(perf.more);
        }
    }

    // Kills: a line drawn and counted twice when one formula names its metric and the query names
    // it for another.
    #[test]
    fn a_line_that_a_formula_and_the_query_name_is_drawn_once() {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].clone();
        plotted.report(1, &[(1, 1)]);
        let named =
            JsonFormula::of_measure(latency.only_measure().unwrap(), Some(MetricName::value()));

        for formulas in [[named.clone(), latency.clone()], [latency, named]] {
            plotted.query.formulas = formulas.to_vec();
            let perf = plot(&mut plotted, 10, Budget::REQUEST);
            assert_eq!(drawn(&perf), vec![line(1, &[1.0])]);
            assert_eq!((perf.lines[0].formula, perf.total), (0, 1));
        }
    }

    // Kills: a formula whose variables all name their metric drawn only beside another that reads
    // the same measures.
    #[test]
    fn a_formula_of_named_metrics_alone_has_its_line() {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].only_measure();
        let bytes = plotted.measure("bytes");
        plotted.report(1, &[(1, 1)]);
        plotted.also(1..=1, 2, "peak", 10.0);
        plotted.query.formulas = vec![formula(
            "p / t",
            &json!({
                "p": { "measure": bytes, "metric": "peak" },
                "t": { "measure": latency, "metric": "value" },
            }),
        )];
        let perf = plot(&mut plotted, 10, Budget::REQUEST);
        assert_eq!(drawn(&perf), vec![line(1, &[10.0])]);
    }

    // Kills: a formula drawn for a variant that has no number for a parameter that it reads, one
    // that is not drawn although it reads none, and the parameters of so many variants read in one
    // statement, which SQLite refuses past its 32,766 bound values.
    #[test]
    fn a_formula_is_of_the_variants_that_have_its_parameters() {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].clone();
        plotted
            .conn
            .batch_execute(
                "WITH RECURSIVE sizes(size) AS (
                    SELECT 1 UNION ALL SELECT size + 1 FROM sizes WHERE size < 33000
                )
                INSERT INTO variant (uuid, benchmark_id, parameters, created, modified)
                SELECT printf('%08x-0000-4000-8000-%012x', 0, size), 1,
                    jsonb_object('size', iif(size % 2 = 0, size, 's' || size)), 0, 0
                FROM sizes;",
            )
            .unwrap();
        plotted.report(1, &[]);
        plotted
            .conn
            .batch_execute(
                "INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
                SELECT uuid, 1, 0, 1, id FROM variant;
                INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
                SELECT uuid, id, 1, 'value', 3.0 FROM report_benchmark;",
            )
            .unwrap();
        plotted.query.metrics = None;
        plotted.query.formulas = vec![
            formula(
                "t * n",
                &json!({ "t": every(&latency), "n": { "parameter": "size" } }),
            ),
            formula("t + 1", &json!({ "t": every(&latency) })),
        ];

        let perf = plot(&mut plotted, 10, Budget::REQUEST);
        assert_eq!((perf.total, perf.more), (16_500 + 33_000, false));
        assert_eq!(
            &drawn(&perf)[..3],
            [
                (r#"{"size":"s1"}"#.to_owned(), vec![4.0]),
                line(2, &[6.0]),
                line(2, &[4.0]),
            ]
        );
    }
}
