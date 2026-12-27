use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap, HashSet},
    hash::Hash,
    slice,
};

use bencher_endpoint::{CorsResponse, Endpoint, Get, ResponseOk};
use bencher_json::{
    BenchmarkUuid, BranchName, BranchSlug, BranchUuid, DateTime, GitHash, HeadUuid, JsonFormula,
    JsonPerfQuery, MetricName, ParameterSet, ProjectResourceId, ReportUuid, ResourceName,
    TestbedSlug, TestbedUuid, ThresholdUuid,
    project::{
        console::{
            JsonConsoleAlert, JsonConsoleBranch, JsonConsoleModel, JsonConsolePerf,
            JsonConsolePerfLine, JsonConsolePerfQuery, JsonConsolePerfQueryParams,
            JsonConsoleTestbed, JsonConsoleWindow, MAX_CONSOLE_PLOT_LINES,
        },
        head::VersionNumber,
    },
};
#[cfg(feature = "plus")]
use bencher_json::{ChangepointUuid, SpecUuid, project::console::JsonConsoleLineChangepoint};
#[cfg(feature = "plus")]
use bencher_schema::model::project::threshold::{
    changepoint::ChangepointState, changepoint_watcher::UncheckedLine,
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
            metric::MetricId,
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
    RunQueryDsl as _, connection::DefaultLoadingMode,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{
    AlertRow, BenchmarkRow, Counterparts, Limits, MeasureRow, ModelRow, PointReport, PointsBuilder,
    ReportOrder, SeriesBuilder, Tables, VariantRow, before, clamp_start, fill_titles,
    formula::{Draws, Formula, LineValue, formula_rows},
    model_json,
    readings::{BoundaryRow, Reading, Readings, followed_and_checked, hold, point_check},
    to_index, unique,
};
#[cfg(feature = "plus")]
use super::{LineSteps, watchers::first_watchers};
use crate::{
    budget::{Budget, Part, share, within},
    choice::{
        AskedMetrics, Chosen, LineRead, LineReads, LineRow, MAX_SOUGHT_VARIANTS, MetricOf, Names,
        Sought, Wanted, choose,
    },
    perf::DEFAULT_REPORT_HISTORY,
    search::{ReportWindow, read_by_id, to_i64},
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
        cut: false,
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

/// The lines of each plot query, which share one budget.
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
    let mut names = Names::default();
    let plots = plot_lines(conn, asked, budget, &mut names)
        .map_err(resource_not_found_err!(Metric, project))?;
    let readings = plot_readings(conn, &plots, budget, &mut names)
        .map_err(resource_not_found_err!(Metric, project))?;
    #[cfg(feature = "plus")]
    let watchers = plot_watchers(conn, &plots, &readings, budget)
        .map_err(resource_not_found_err!(Threshold, project))?;
    #[cfg(not(feature = "plus"))]
    let watchers = vec![Vec::new(); plots.len()];
    plots
        .into_iter()
        .zip(readings)
        .zip(watchers)
        .zip(windows)
        .map(|(((plot, readings), watchers), window)| {
            draw_readings(
                conn,
                project,
                plot.lines,
                readings,
                window,
                Follows::Latest(watchers),
            )
        })
        .collect()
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
    let read_window = Window {
        last: Some(report),
        ..read_window
    };
    let lines = line.lines(read_window, |testbed| TestbedSpec {
        testbed,
        spec_id: None,
        #[cfg(feature = "plus")]
        spec: None,
    });
    let (plot, readings) = line_readings(conn, project, lines)?;
    let follows = Follows::Threshold(followed);
    draw_readings(conn, project, plot.lines, readings, window, follows)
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
    let lines = line.lines(read_window, |testbed| TestbedSpec {
        testbed,
        spec_id: spec.map(|(id, _)| id),
        spec: spec.map(|(_, uuid)| uuid),
    });
    let (plot, readings) = line_readings(conn, project, lines)?;
    let (plots, read) = (slice::from_ref(&plot), slice::from_ref(&readings));
    let watchers = plot_watchers(conn, plots, read, Budget::REQUEST)
        .map_err(resource_not_found_err!(Threshold, project))?
        .pop()
        .unwrap_or_default();
    let follows = Follows::Latest(watchers);
    draw_readings(conn, project, plot.lines, readings, window, follows)
}

fn line_readings(
    conn: &mut DbConnection,
    project: &QueryProject,
    lines: Lines,
) -> Result<(ChosenLines, Readings), HttpError> {
    let budget = Budget::REQUEST;
    let chosen = choose(conn, vec![lines.wanted()], budget)
        .map_err(resource_not_found_err!(Metric, project))?
        .pop()
        .ok_or_else(|| resource_not_found_error(BencherResource::Plot, project, "no plot"))?;
    let plot = ChosenLines {
        lines,
        chosen,
        held: None,
    };
    let plots = slice::from_ref(&plot);
    let readings = plot_readings(conn, plots, budget, &mut Names::default())
        .map_err(resource_not_found_err!(Metric, project))?
        .pop()
        .unwrap_or_default();
    Ok((plot, readings))
}

/// What the lines of a plot follow.
enum Follows {
    /// The threshold of one check, at every point.
    Threshold(PointCheck),
    /// The threshold that checked the line's latest checked point, or else the changepoint model
    /// that watches the line, given for each line.
    Latest(Vec<Option<ModelId>>),
}

fn draw_readings(
    conn: &mut DbConnection,
    project: &QueryProject,
    lines: Lines,
    readings: Readings,
    window: JsonConsoleWindow,
    follows: Follows,
) -> Result<JsonConsolePerf, HttpError> {
    let Lines {
        window: _,
        boxes,
        drawn,
        total,
        more,
    } = lines;
    let Readings {
        rows: readings,
        cut,
    } = readings;
    let reports =
        point_reports(conn, &readings).map_err(resource_not_found_err!(Report, project))?;
    let (checks, changepoint_models) = match follows {
        Follows::Threshold(followed) => (vec![Some(followed); drawn.len()], Vec::new()),
        Follows::Latest(watchers) => (followed_checks(&readings, &reports, drawn.len()), watchers),
    };
    let counterparts = Counterparts::read(
        conn,
        followed_and_checked(&readings, |line| {
            Some(checks.get(line)?.as_ref()?.threshold_id)
        }),
    )
    .map_err(resource_not_found_err!(Threshold, project))?;
    let plot = Plot::new(
        drawn,
        checks,
        changepoint_models,
        readings,
        &reports,
        &counterparts,
    );
    #[cfg(feature = "plus")]
    let plot = plot
        .with_changepoints(conn, &boxes)
        .map_err(resource_not_found_err!(Changepoint, project))?;
    let models =
        plot_models(conn, &plot.model_ids()).map_err(resource_not_found_err!(Model, project))?;
    let mut json = plot.into_json(
        boxes,
        &models,
        JsonConsoleWindow { cut, ..window },
        (total, more),
    );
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

impl LineDimensions {
    /// The one line as a plot's.
    fn lines<F: FnOnce(TestbedRow) -> TestbedSpec>(self, window: Window, spec: F) -> Lines {
        let Self {
            branch,
            head_id,
            head,
            testbed,
            benchmark,
            variant,
            measure,
            metric,
        } = self;
        Lines {
            window,
            boxes: Boxes {
                branches: vec![BranchHead {
                    branch,
                    head_id,
                    head,
                }],
                testbeds: vec![spec(testbed)],
                benchmarks: vec![(benchmark, vec![variant])],
                formulas: vec![Formula::line(measure, metric.clone())],
            },
            drawn: vec![Line::only(metric)],
            total: 1,
            more: false,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    start_time: DateTime,
    end_time: DateTime,
    /// The last report read of those that ended at the end time, or every one.
    last: Option<ReportId>,
}

impl Window {
    pub(super) const fn new(start_time: DateTime, end_time: DateTime) -> Self {
        Self {
            start_time,
            end_time,
            last: None,
        }
    }

    fn on(self, testbed_ids: Vec<TestbedId>) -> ReportWindow {
        let Self {
            start_time,
            end_time,
            last,
        } = self;
        ReportWindow::new(testbed_ids, start_time, Some(end_time), last)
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

    /// What the lines that depend on what each variant reported are read from: the variants that the
    /// filter matches while those are few, and otherwise every one of the benchmarks.
    fn wanted(&self, matched: Option<&Matched>) -> Wanted {
        let Dimensions {
            branches,
            testbeds,
            benchmarks,
            formulas: _,
        } = &self.dimensions;
        let variant_ids = matched
            .filter(|matched| !matched.more && matched.variant_ids.len() == matched.total)
            .map(|matched| matched.variant_ids.clone());
        Wanted {
            window: self
                .window
                .on(unique(testbeds.iter().map(|testbed| testbed.testbed.0))),
            head_ids: branches.iter().map(|branch| branch.head_id).collect(),
            testbeds: testbeds.iter().map(TestbedSpec::ids).collect(),
            sought: Sought::new(variant_ids, benchmarks.iter().map(|(id, ..)| *id).collect()),
        }
    }

    /// What each variant reported, from at most `limit` metrics of the results chosen for
    /// [`Self::wanted`]. The metrics themselves are held while they are no more than `held`.
    fn reported(
        &self,
        conn: &mut DbConnection,
        chosen: &Chosen,
        (limit, held): (usize, usize),
        names: &mut Names,
    ) -> diesel::QueryResult<Part<Reported>> {
        let measure_ids = self.reported_measures();
        let asked = AskedMetrics {
            measure_ids: &measure_ids,
            variant_ids: None,
            names: None,
        };
        let groups = chosen.groups();
        let limits = (limit, held);
        let Part { read, spent, cut } = chosen.every_metric(
            conn,
            &groups,
            asked,
            limits,
            names,
            |metrics: &mut HashSet<_>, metric| {
                metrics.extend(self.reported_keys(chosen, metric));
            },
        )?;
        let (metrics, every) = read;
        Ok(Part {
            read: Reported {
                metrics: metrics.into_iter().flatten().collect(),
                every,
                more: cut || groups.iter().any(|group| chosen.is_cut(*group)),
            },
            spent,
            cut,
        })
    }

    /// The metric as each branch and testbed whose lines read its result reported it.
    fn reported_keys(
        &self,
        chosen: &Chosen,
        metric: MetricOf,
    ) -> impl Iterator<Item = ReportedKey> {
        let MetricOf {
            result,
            benchmark_id,
            variant_id,
            measure_id,
            name,
            ..
        } = metric;
        let mut benchmarks = self.dimensions.benchmarks.iter();
        let benchmark = benchmarks.position(|(id, ..)| *id == benchmark_id);
        benchmark.into_iter().flat_map(move |benchmark| {
            chosen.reading(result).map(move |group| ReportedKey {
                place: Place {
                    branch: to_index(group.head),
                    testbed: to_index(group.testbed),
                    benchmark: to_index(benchmark),
                    variant: variant_id,
                },
                measure: measure_id,
                metric: name,
            })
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

/// The lines of a plot, with the results that they are read from.
struct ChosenLines {
    lines: Lines,
    chosen: Chosen,
    /// Every metric that the lines read, by its result, unless they are to be read yet.
    held: Option<Vec<MetricOf>>,
}

/// A plot whose lines are known before any report is read, or one with lines that depend on what
/// each variant reported.
enum PlotLines {
    Known(Lines),
    Reported(Asked, Matched),
}

/// The lines of each plot.
fn plot_lines(
    conn: &mut DbConnection,
    asked: Vec<Asked>,
    budget: Budget,
    names: &mut Names,
) -> diesel::QueryResult<Vec<ChosenLines>> {
    let matched = matched_variants(conn, &asked, budget.variants)?;
    let mut wanted = Vec::with_capacity(asked.len());
    let mut plots = Vec::with_capacity(asked.len());
    for (asked, matched) in asked.into_iter().zip(matched) {
        plots.push(if asked.reported_measures().is_empty() {
            let matched = matched.unwrap_or_default();
            let lines = chosen_lines(conn, asked, matched, HashSet::new(), false, &[])?;
            wanted.push(lines.wanted());
            PlotLines::Known(lines)
        } else {
            wanted.push(asked.wanted(matched.as_ref()));
            PlotLines::Reported(asked, matched.unwrap_or_default())
        });
    }
    let plots = plots
        .into_iter()
        .zip(choose(conn, wanted, budget)?)
        .collect::<Vec<_>>();
    let (reported, names) = reported(conn, &plots, budget, names)?;
    let mut reported = reported.into_iter();
    plots
        .into_iter()
        .map(|(plot, chosen)| match plot {
            PlotLines::Known(lines) => Ok(ChosenLines {
                lines,
                chosen,
                held: None,
            }),
            PlotLines::Reported(asked, matched) => {
                let Reported {
                    metrics,
                    every,
                    more,
                } = reported.next().unwrap_or_default();
                let measures = asked.reported_measures();
                let lines = chosen_lines(conn, asked, matched, metrics, more, &names)?;
                let is_held = lines
                    .values()
                    .iter()
                    .flatten()
                    .flat_map(LineValue::metrics)
                    .all(|(measure, _)| measures.contains(&measure));
                Ok(ChosenLines {
                    lines,
                    chosen,
                    held: every.filter(|_| is_held),
                })
            },
        })
        .collect()
}

/// The lines of a plot: those that every matched variant has, and those of the `metrics` that each
/// variant reported in the window, whose names are numbered by `names`. There may be `more` of the
/// latter.
fn chosen_lines(
    conn: &mut DbConnection,
    asked: Asked,
    matched: Matched,
    mut metrics: HashSet<ReportedKey>,
    more: bool,
    names: &[MetricName],
) -> diesel::QueryResult<Lines> {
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

/// What each variant of a plot reported in the window.
#[derive(Default)]
struct Reported {
    /// Each metric once.
    metrics: HashSet<ReportedKey>,
    /// Every one of the metrics, by its result, while they are few enough to hold.
    every: Option<Vec<MetricOf>>,
    /// Whether the budget left out any that a variant may have reported.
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

/// What each plot reported that has lines of it, and the metric names in name order, by which its
/// metrics are numbered.
fn reported(
    conn: &mut DbConnection,
    plots: &[(PlotLines, Chosen)],
    budget: Budget,
    names: &mut Names,
) -> diesel::QueryResult<(Vec<Reported>, Vec<MetricName>)> {
    let plots = plots
        .iter()
        .filter_map(|(plot, chosen)| match plot {
            PlotLines::Known(_) => None,
            PlotLines::Reported(asked, _) => Some((asked, chosen)),
        })
        .collect::<Vec<_>>();
    let held = share(budget.rows, plots.len());
    let mut reported = within(budget.names, &plots, |(asked, chosen), limit| {
        asked.reported(conn, chosen, (limit, held), names)
    })?
    .into_iter()
    .map(|part| part.read)
    .collect::<Vec<_>>();

    // The names are numbered as they were met, in any order.
    let in_order = names.in_order();
    let order = in_order
        .iter()
        .zip(0..)
        .map(|((_, met), position)| (*met, position))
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
    let in_order = in_order.into_iter().map(|(name, _)| name.clone());
    Ok((reported, in_order.collect()))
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
    fn ids(&self) -> (TestbedId, Option<SpecId>) {
        (self.testbed.0, self.spec_id)
    }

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

    /// What a line draws at each point.
    fn value(&self, line: &Line) -> Option<LineValue> {
        let Line { series, metric } = line;
        match &self.formulas.get(series.formula)?.draws {
            Draws::Stored { measure, .. } => Some(LineValue::Metric(measure.0, metric.clone()?)),
            Draws::Derived(derived) => {
                let (_, _, parameters) = self.variant(*series)?;
                derived
                    .calculation(parameters, metric.as_ref())
                    .map(LineValue::Calculated)
            },
        }
    }
}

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

/// The readings of each plot's lines, from the results chosen for it.
fn plot_readings(
    conn: &mut DbConnection,
    plots: &[ChosenLines],
    budget: Budget,
    names: &mut Names,
) -> diesel::QueryResult<Vec<Readings>> {
    let readings = within(budget.rows, plots, |plot, limit| {
        plot.readings(conn, limit, names)
    })?;
    let mut plots = plots
        .iter()
        .map(|plot| plot.lines.drawn.len())
        .zip(readings.into_iter().map(|part| part.read))
        .collect::<Vec<_>>();
    hold(&mut plots, budget.points);
    Ok(plots.into_iter().map(|(_, readings)| readings).collect())
}

/// The changepoint model that watches each line of each plot that no threshold checked, in one read
/// for all lines of a plot, and none when a threshold checked every line.
#[cfg(feature = "plus")]
fn plot_watchers(
    conn: &mut DbConnection,
    plots: &[ChosenLines],
    readings: &[Readings],
    budget: Budget,
) -> diesel::QueryResult<Vec<Vec<Option<ModelId>>>> {
    let unchecked = plots
        .iter()
        .zip(readings)
        .map(|(plot, readings)| plot.lines.unchecked(readings))
        .collect::<Vec<_>>();
    first_watchers(conn, &unchecked, budget)
}

impl ChosenLines {
    /// The readings of the lines whose rows fit in `limit`: every one, or the newest of each line.
    fn readings(
        &self,
        conn: &mut DbConnection,
        limit: usize,
        names: &mut Names,
    ) -> diesel::QueryResult<Part<Readings>> {
        let Self {
            lines,
            chosen,
            held,
        } = self;
        let values = lines.values();
        let reads = lines.reads(&values, chosen);
        let reads = LineReads::new(chosen, held.as_deref(), &reads, names);
        let Part { read, spent, cut } =
            reads.rows(conn, limit, names, checked_values, |rows, limit| {
                Some(rows.len()).filter(|rows| *rows <= limit)
            })?;

        let mut rows = Vec::with_capacity(read.len());
        // What each calculated line reads, by the place of each metric among those that it reads.
        let mut calculated = HashMap::<usize, Vec<(usize, Reading)>>::new();
        for LineRow {
            line,
            place,
            metric,
            row: (value, check),
        } in read
        {
            let Some((report, end_time)) = chosen.report_of(metric.result) else {
                continue;
            };
            let reading = Reading {
                report,
                end_time,
                iteration: metric.iteration,
                value,
                check,
            };
            match values.get(line) {
                Some(Some(LineValue::Metric(..))) => rows.push((line, reading)),
                Some(Some(LineValue::Calculated(_))) => {
                    calculated.entry(line).or_default().push((place, reading));
                },
                Some(None) | None => {},
            }
        }
        for (line, read) in calculated {
            if let Some(Some(LineValue::Calculated(calculation))) = values.get(line) {
                let calculated = calculation.readings(read).into_iter();
                rows.extend(calculated.map(|reading| (line, reading)));
            }
        }
        Ok(Part {
            read: Readings {
                rows,
                cut: cut || reads.is_cut(),
            },
            spent,
            cut,
        })
    }
}

/// The value of a metric with one of the thresholds that checked it, if any did.
type CheckedValue = (f64, Option<PointCheck>);

/// The value of some metrics, once for each threshold that checked it.
fn checked_values(
    conn: &mut DbConnection,
    metric_ids: &[MetricId],
    limit: usize,
) -> diesel::QueryResult<Vec<(MetricId, CheckedValue)>> {
    let rows = schema::metric::table
        // Flat, with explicit `ON` clauses, so SQLite seeks each outer join instead of scanning the
        // boundary table.
        .left_join(schema::boundary::table.on(schema::boundary::metric_id.eq(schema::metric::id)))
        .left_join(schema::alert::table.on(schema::alert::boundary_id.eq(schema::boundary::id)))
        .filter(schema::metric::id.eq_any(metric_ids))
        .limit(to_i64(limit))
        .select((
            schema::metric::id,
            schema::metric::value,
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
        .load::<(MetricId, f64, Option<BoundaryRow>, Option<AlertRow>)>(conn)?;
    Ok(rows
        .into_iter()
        .map(|(id, value, boundary, alert)| {
            let check = boundary.map(|boundary| point_check(boundary, alert));
            (id, (value, check))
        })
        .collect())
}

impl Lines {
    /// What each line draws at a point.
    fn values(&self) -> Vec<Option<LineValue>> {
        let Self { boxes, drawn, .. } = self;
        drawn.iter().map(|line| boxes.value(line)).collect()
    }

    /// What each line reads of the results chosen for them, by what it draws.
    fn reads(&self, values: &[Option<LineValue>], chosen: &Chosen) -> Vec<LineRead> {
        let Self { boxes, drawn, .. } = self;
        let of = |series: Series| {
            let ((benchmark_id, ..), _) = boxes.benchmarks.get(series.benchmark)?;
            let (variant_id, ..) = boxes.variant(series)?;
            let testbed = boxes.testbed(series)?.ids();
            let results = (*variant_id, *benchmark_id);
            let group = chosen.group(boxes.head_id(series)?, testbed, results)?;
            Some((group, *variant_id))
        };
        let lines = drawn.iter().zip(values);
        lines
            .map(|(line, value)| LineRead {
                of: of(line.series),
                metrics: value
                    .iter()
                    .flat_map(LineValue::metrics)
                    .map(|(measure_id, name)| (measure_id, Some(name.clone())))
                    .collect(),
            })
            .collect()
    }

    /// What the lines are read from.
    fn wanted(&self) -> Wanted {
        let Self {
            window,
            boxes,
            drawn,
            ..
        } = self;
        let series = || drawn.iter().map(|line| line.series);
        let testbeds = series().filter_map(|series| boxes.testbed(series));
        let testbeds = unique(testbeds.map(TestbedSpec::ids));
        let variants = series().filter_map(|series| boxes.variant(series));
        Wanted {
            window: window.on(unique(testbeds.iter().map(|(testbed_id, _)| *testbed_id))),
            head_ids: unique(series().filter_map(|series| boxes.head_id(series))),
            testbeds,
            sought: Sought::Variants(unique(variants.map(|(id, ..)| *id))),
        }
    }

    /// Each stored line, unless one of its readings was checked.
    #[cfg(feature = "plus")]
    fn unchecked(&self, readings: &Readings) -> Vec<Option<UncheckedLine<'_>>> {
        let Self { boxes, drawn, .. } = self;
        let checked = readings
            .rows
            .iter()
            .filter(|(_, reading)| reading.check.is_some())
            .map(|(position, _)| *position)
            .collect::<HashSet<_>>();
        drawn
            .iter()
            .enumerate()
            .map(|(position, Line { series, metric })| {
                if checked.contains(&position) {
                    return None;
                }
                let (_, _, variant) = boxes.variant(*series)?;
                let (measure_id, measure, ..) = boxes.measure(*series)?;
                Some(UncheckedLine {
                    head_id: boxes.head_id(*series)?,
                    testbed_id: boxes.testbed(*series)?.testbed.0,
                    measure: (*measure_id, *measure),
                    variant,
                    metric: metric.as_ref()?,
                })
            })
            .collect()
    }
}

/// The reports that the readings are from.
fn point_reports(
    conn: &mut DbConnection,
    readings: &[(usize, Reading)],
) -> diesel::QueryResult<HashMap<ReportId, PointReport>> {
    let ids = readings.iter().map(|(_, reading)| reading.report);
    read_by_id(ids.collect(), |ids| {
        let reports = schema::report::table
            .inner_join(
                schema::version::table.on(schema::version::id.eq(schema::report::version_id)),
            )
            .filter(schema::report::id.eq_any(ids))
            .select((
                schema::report::id,
                schema::report::uuid,
                schema::report::start_time,
                schema::report::end_time,
                schema::report::created,
                schema::version::number,
                schema::version::hash,
            ))
            .load::<(
                ReportId,
                ReportUuid,
                DateTime,
                DateTime,
                DateTime,
                VersionNumber,
                Option<GitHash>,
            )>(conn)?;
        Ok(reports
            .into_iter()
            .map(|(id, uuid, start_time, end_time, created, version, hash)| {
                let report = PointReport {
                    id,
                    uuid,
                    start_time,
                    end_time,
                    created,
                    version,
                    hash,
                    // Read once per response, after the points name their reports.
                    title: None,
                };
                (id, report)
            }))
    })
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

/// The checks of a line's latest checked point, with where that point falls.
type LatestChecks = Option<((ReportOrder, u32), Vec<PointCheck>)>;

/// A line follows the threshold that checked its latest checked point.
fn followed_checks(
    readings: &[(usize, Reading)],
    reports: &HashMap<ReportId, PointReport>,
    lines: usize,
) -> Vec<Option<PointCheck>> {
    let mut latest: Vec<LatestChecks> = vec![None; lines];
    for (position, reading) in readings {
        let (Some(check), Some(report), Some(slot)) = (
            reading.check,
            reports.get(&reading.report),
            latest.get_mut(*position),
        ) else {
            continue;
        };
        let order = (report.order(), reading.iteration.0);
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
    /// The changepoint model that watches each line no threshold checked.
    changepoint_models: Vec<Option<ModelId>>,
    /// Each line's changepoints, once read.
    #[cfg(feature = "plus")]
    changepoints: Vec<Vec<JsonConsoleLineChangepoint>>,
}

impl Plot {
    /// The drawn lines, each following the threshold of its check, with the limits of that
    /// threshold's counterparts where it has none of its own.
    fn new(
        lines: Vec<Line>,
        checks: Vec<Option<PointCheck>>,
        changepoint_models: Vec<Option<ModelId>>,
        readings: Vec<(usize, Reading)>,
        reports: &HashMap<ReportId, PointReport>,
        counterparts: &Counterparts,
    ) -> Self {
        let mut points = PointsBuilder::default();
        for (_, reading) in &readings {
            if let Some(report) = reports.get(&reading.report) {
                points.add(report, reading.iteration);
            }
        }
        let points = points.build();

        let mut series = lines
            .iter()
            .map(|_| SeriesBuilder::new(points.json.x.len()))
            .collect::<Vec<_>>();
        for (position, reading) in readings {
            let Reading {
                report,
                end_time: _,
                iteration,
                value,
                check,
            } = reading;
            let (Some(point), Some(builder)) = (
                points.index.get(&(report, iteration)).copied(),
                series.get_mut(position),
            ) else {
                continue;
            };
            builder.value(point, value);
            let followed = checks
                .get(position)
                .and_then(Option::as_ref)
                .map(|check| check.threshold_id);
            let (Some(check), Some(followed)) = (check, followed) else {
                continue;
            };
            if check.threshold_id == followed {
                builder.limits(point, check.limits, check.alert);
            } else if counterparts.of(followed, check.threshold_id) {
                builder.counterpart_limits(point, check.limits);
            }
        }

        Self {
            lines,
            checks,
            points,
            series,
            changepoint_models,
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
    use std::{collections::BTreeMap, ops::RangeInclusive};

    use bencher_json::{
        DateTime, JsonFormula, MetricName,
        project::console::{JsonConsolePerf, JsonConsolePerfQuery, JsonConsolePoints},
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
                    cut: false,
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

    // Kills: a row limit that ends with whichever rows SQLite reads first, and one that a busy
    // line spends whole, so a quiet line loses the points it had long ago.
    #[test]
    fn rows_over_the_budget_leave_each_line_its_newest() {
        let mut plotted = Plotted::new();
        plotted.report(1, &[(1, 1), (2, 1)]);
        plotted.report(2, &[(1, 1), (2, 1)]);
        for seconds in 3..=8 {
            plotted.report(seconds, &[(1, 1)]);
        }
        // Stored last, but not the newest.
        plotted.report(0, &[(1, 1)]);

        let budget = Budget {
            rows: 6,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(
            drawn(&perf),
            vec![line(1, &[4.0, 5.0, 6.0, 7.0, 8.0]), line(2, &[2.0])]
        );
        assert!(perf.window.cut);
        assert!(!perf.window.clamped, "the window is the one asked for");

        let whole = plot(&mut plotted, 10, Budget::REQUEST);
        assert_eq!(drawn(&whole)[0].1.len(), 9);
        assert!(!whole.window.cut);
    }

    // Kills: a report cut whole when only some of its iterations fit, and iterations kept from the
    // first instead of the last.
    #[test]
    fn rows_or_results_over_the_budget_leave_the_last_iterations() {
        let mut plotted = Plotted::new();
        plotted.report(1, &[(1, 2)]);
        plotted.report(2, &[(1, 5)]);

        let request = Budget::REQUEST;
        for budget in [
            Budget { rows: 3, ..request },
            Budget {
                results: 3,
                ..request
            },
        ] {
            let perf = plot(&mut plotted, 10, budget);
            assert_eq!(
                drawn(&perf),
                vec![line(1, &[2.002, 2.003, 2.004])],
                "{budget:?}"
            );
            assert!(perf.window.cut);
        }
    }

    // Kills: a point drawn with only some of the thresholds that checked it.
    #[test]
    fn a_point_whose_checks_do_not_all_fit_is_left_out() {
        let mut plotted = Plotted::new();
        plotted.threshold();
        plotted.threshold();
        for seconds in 1..=4 {
            plotted.report(seconds, &[(1, 1)]);
        }

        let budget = Budget {
            rows: 5,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(drawn(&perf), vec![line(1, &[3.0, 4.0])]);
        assert!(perf.window.cut);
    }

    // Kills: a window walked to its start however many reports it holds, and one cut without a
    // sign, or by the identifiers of its reports rather than by when they ended.
    #[test]
    fn a_window_of_more_reports_than_the_budget_keeps_the_newest() {
        let mut plotted = Plotted::new();
        for seconds in [5, 5, 5, 1, 2, 3] {
            plotted.report(seconds, &[(1, 1)]);
        }

        let budget = Budget {
            candidates: 4,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(drawn(&perf), vec![line(1, &[3.0, 5.0, 5.0, 5.0])]);
        assert!(perf.window.cut);

        let tied = Budget {
            candidates: 2,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, tied);
        assert_eq!(drawn(&perf), vec![line(1, &[5.0, 5.0])]);
        assert_eq!(perf.reports.len(), 2);
    }

    // Kills: plots that each look at as many thresholds, or hold as many changepoint models, as one
    // request may, a plot that loses its changepoint model although its part has room, and a
    // changepoint model that is the first of only some of a branch's thresholds.
    #[cfg(feature = "plus")]
    #[test]
    fn plots_look_at_a_limited_number_of_thresholds() {
        let mut plotted = Plotted::new();
        let busy = plotted.query.clone();
        let mut quiet = busy.clone();
        quiet.perf.branches = vec![plotted.branch()];
        for branch in [1, 2] {
            let on = On {
                branch,
                ..On::FIRST
            };
            plotted.report_on(on, 1, &[(1, 1)]);
        }
        for branch in [1, 1, 1, 2] {
            plotted.watch(branch);
        }

        let mut watched = |budget| {
            let queries = [busy.clone(), quiet.clone()];
            plots(&mut plotted, &queries, 10, budget)
                .iter()
                .map(|perf| {
                    let line = perf.lines.first().unwrap();
                    assert!(line.model.is_none());
                    line.changepoint_model.is_some()
                })
                .collect::<Vec<_>>()
        };
        let request = Budget::REQUEST;
        let thresholds = |thresholds| Budget {
            thresholds,
            ..request
        };
        assert_eq!(watched(thresholds(4)), [true, true]);
        assert_eq!(watched(thresholds(3)), [false, true]);
        // The filter of each of the 4 names 2 keys.
        let watchers = |watchers| Budget {
            watchers,
            ..request
        };
        assert_eq!(watched(watchers(12)), [true, true]);
        assert_eq!(watched(watchers(11)), [false, true]);
    }

    // Kills: points kept by the count of a line's values rather than by what the lines share, and
    // a line that draws nothing left out of what the columns hold.
    #[test]
    fn points_over_the_budget_leave_each_line_its_newest() {
        let mut plotted = Plotted::new();
        plotted.report(1, &[(2, 1)]);
        for seconds in 2..=20 {
            plotted.report(seconds, &[(1, 1)]);
        }

        // Two lines share eight points, and each keeps its newest whatever the other has.
        let budget = Budget {
            points: 16,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 30, budget);
        let newest = (14..=20).map(f64::from).collect::<Vec<_>>();
        assert_eq!(drawn(&perf), vec![line(2, &[1.0]), line(1, &newest)]);
        assert_eq!(perf.points.x.len(), 8);
        assert!(perf.window.cut);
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

    // Kills: plots of a page that each spend as much as one request may, one cut although they fit
    // in it together, and one cut to an equal part while the others leave room.
    #[test]
    fn the_plots_of_a_page_share_its_rows_points_and_reports() {
        let request = Budget::REQUEST;
        for (budget, first) in [
            (
                Budget {
                    rows: 10,
                    ..request
                },
                8,
            ),
            (Budget { rows: 9, ..request }, 7),
            (
                Budget {
                    points: 10,
                    ..request
                },
                8,
            ),
            (
                Budget {
                    points: 9,
                    ..request
                },
                7,
            ),
            (
                Budget {
                    candidates: 10,
                    ..request
                },
                8,
            ),
            // The newest 7 reports, of which 2 are the second benchmark's.
            (
                Budget {
                    candidates: 9,
                    ..request
                },
                5,
            ),
            // Each report has one result.
            (
                Budget {
                    work: 10 * 8,
                    ..request
                },
                8,
            ),
            (
                Budget {
                    work: 10 * 8 - 1,
                    ..request
                },
                7,
            ),
            (
                Budget {
                    results: 9,
                    ..request
                },
                7,
            ),
        ] {
            let (mut plotted, mut queries) = two_plots(false);
            let mut page = |queries: &[JsonConsolePerfQuery<JsonFormula>]| {
                plots(&mut plotted, queries, 10, budget)
                    .iter()
                    .map(|plot| (plot.points.x.len(), plot.window.cut))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                page(&queries),
                [(first, first < 8), (2, false)],
                "{budget:?}"
            );
            queries.reverse();
            assert_eq!(
                page(&queries),
                [(2, false), (first, first < 8)],
                "{budget:?}"
            );
        }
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
                    candidates: 10,
                    ..request
                },
                false,
                8,
            ),
            (
                Budget {
                    candidates: 9,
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

    // Kills: the thresholds that checked a line read in one statement, which SQLite refuses past its
    // 32,766 bound values, a counterpart told apart by fewer than all of its dimensions, and one
    // that is not found because it has neither parameters nor a metric.
    #[test]
    fn a_line_finds_its_counterpart_among_very_many_thresholds() {
        const THRESHOLDS: u32 = 33_000;
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.testbed();
        plotted.measure("throughput");
        plotted.report(1, &[(1, 1)]);
        plotted.report(2, &[(1, 1)]);
        // The line follows the first, which checked its latest point. The second is the same on
        // another branch, and each of the others differs from it in one dimension.
        plotted
            .conn
            .batch_execute(&format!(
                "WITH RECURSIVE ids(id) AS (
                    SELECT 1 UNION ALL SELECT id + 1 FROM ids WHERE id < {THRESHOLDS}
                )
                INSERT INTO threshold (id, uuid, project_id, branch_id, testbed_id, parameters,
                    measure_id, metric, created, modified)
                SELECT id, printf('%08x-0000-4000-8000-%012x', 0, id), {project_id},
                    iif(id = 1, 1, 2), iif(id = 3, 2, 1),
                    iif(id = 4, jsonb('[{{\"size\":1}}]'), NULL), iif(id = 5, 2, 1),
                    iif(id > 5, 'm' || id, NULL), 0, 0
                FROM ids;
                INSERT INTO model (id, uuid, threshold_id, test, upper_boundary, created)
                VALUES (1, '00000001-0000-4000-8000-000000000000', 1, 0, 0.99, 0);
                INSERT INTO boundary (uuid, metric_id, threshold_id, model_id, upper_limit)
                SELECT printf('%08x-0000-4000-8000-%012x', 0, id), iif(id = 1, 2, 1), id, 1, id
                FROM threshold;",
                project_id = plotted.project.id,
            ))
            .unwrap();

        let perf = plot(&mut plotted, 10, Budget::REQUEST);
        assert_eq!(perf.lines.len(), 1);
        assert_eq!(perf.lines[0].series.upper, Some(vec![Some(2.0), Some(1.0)]));
    }

    // Kills: lines whose checks are all compared with the threshold that the first one follows, so
    // that the others lose the limits of their own counterparts.
    #[test]
    fn each_line_finds_the_counterparts_of_its_own_threshold() {
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.report(1, &[(1, 1), (2, 1)]);
        plotted.report(2, &[(1, 1), (2, 1)]);
        // The first and the third threshold each check the latest point of one line. The second and
        // the fourth are their counterparts on another branch, and check the point before it.
        plotted
            .conn
            .batch_execute(&format!(
                "INSERT INTO threshold (id, uuid, project_id, branch_id, testbed_id, parameters,
                    measure_id, created, modified)
                SELECT id, printf('%08x-0000-4000-8000-%012x', 0, id), {project_id}, branch, 1,
                    jsonb_array(jsonb_object('size', size)), 1, 0, 0
                FROM (SELECT 1 AS id, 1 AS branch, 1 AS size
                    UNION ALL VALUES (2, 2, 1), (3, 1, 2), (4, 2, 2));
                INSERT INTO model (id, uuid, threshold_id, test, upper_boundary, created)
                SELECT id, uuid, id, 0, 0.99, 0 FROM threshold;
                INSERT INTO boundary (uuid, metric_id, threshold_id, model_id, upper_limit)
                SELECT threshold.uuid, metric.id, threshold.id, threshold.id, threshold.id
                FROM threshold
                JOIN variant ON jsonb_array(variant.parameters) = threshold.parameters
                JOIN report_benchmark ON report_benchmark.variant_id = variant.id
                    AND report_benchmark.report_id = 3 - threshold.branch_id
                JOIN metric ON metric.report_benchmark_id = report_benchmark.id;",
                project_id = plotted.project.id,
            ))
            .unwrap();

        let perf = plot(&mut plotted, 10, Budget::REQUEST);
        let upper = perf.lines.iter().map(|line| line.series.upper.clone());
        assert_eq!(
            upper.collect::<Vec<_>>(),
            [
                Some(vec![Some(2.0), Some(1.0)]),
                Some(vec![Some(4.0), Some(3.0)])
            ]
        );
    }

    // Kills: a line whose newest reports are all of other variants that loses the points it had
    // before them, and one read from its oldest when it has more than it may.
    #[test]
    fn a_quiet_line_over_the_budget_keeps_its_newest() {
        let mut plotted = Plotted::new();
        for seconds in 1..=4 {
            plotted.report(seconds, &[(1, 1)]);
        }
        for seconds in 5..=20 {
            plotted.report(seconds, &[(2, 1)]);
        }

        let budget = Budget {
            rows: 4,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 20, budget);
        assert_eq!(
            drawn(&perf),
            vec![line(1, &[4.0]), line(2, &[18.0, 19.0, 20.0])]
        );
    }

    // Kills: a branch with few reports that is cut, or that loses points without a sign, because its
    // testbed and its benchmark have more reports than a plot looks at or reads.
    #[test]
    fn a_quiet_branch_on_a_busy_testbed_is_whole() {
        let mut plotted = Plotted::new();
        plotted.branch();
        let busy = On {
            branch: 2,
            ..On::FIRST
        };
        for seconds in 1..=3 {
            plotted.report(seconds, &[(1, 1)]);
        }
        for seconds in 4..=20 {
            plotted.report_on(busy, seconds, &[(1, 1)]);
        }
        let budget = Budget {
            candidates: 4,
            work: 3 * 8,
            ..Budget::REQUEST
        };
        for metrics in [plotted.query.metrics.clone(), None] {
            plotted.query.metrics = metrics;
            let perf = plot(&mut plotted, 20, budget);
            assert_eq!(drawn(&perf), vec![line(1, &[1.0, 2.0, 3.0])]);
            assert!(!perf.window.cut);
            assert!(!perf.more);
        }
    }

    // Kills: a line that loses all of its points because its testbed moved to another spec, when the
    // reports of the newer one are more than a plot looks at or reads.
    #[cfg(feature = "plus")]
    #[test]
    fn a_line_of_an_older_spec_keeps_its_newest() {
        let mut plotted = Plotted::new();
        for seconds in 1..=20 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let specs = [plotted.spec(1, 1..=4), plotted.spec(2, 5..=20)];
        let testbed = plotted.query.perf.testbeds[0];
        plotted.query.perf.testbeds = vec![testbed; 2];
        plotted.query.perf.specs = specs.map(Some).to_vec();

        let request = Budget::REQUEST;
        // What 6 reports cost, one result each, and 6 reports to look at.
        for (budget, older, newer) in [
            (
                Budget {
                    work: 6 * 8,
                    ..request
                },
                4..=4,
                16..=20,
            ),
            (
                Budget {
                    candidates: 6,
                    ..request
                },
                2..=4,
                18..=20,
            ),
        ] {
            let perf = plot(&mut plotted, 20, budget);
            let of =
                |seconds: RangeInclusive<u32>| line(1, &seconds.map(f64::from).collect::<Vec<_>>());
            assert_eq!(drawn(&perf), vec![of(older), of(newer)], "{budget:?}");
            assert!(perf.window.cut);
        }

        // The older by itself is all that the plot looks at and reads.
        plotted.query.perf.testbeds.pop();
        plotted.query.perf.specs.pop();
        let budget = Budget {
            candidates: 5,
            work: 4 * 8,
            ..request
        };
        let perf = plot(&mut plotted, 20, budget);
        assert_eq!(drawn(&perf), vec![line(1, &[1.0, 2.0, 3.0, 4.0])]);
        assert!(!perf.window.cut);
    }

    // Kills: a line with a gap, since a result that is read for another branch is of both of them,
    // when a branch started from an old version of the other.
    #[test]
    fn branches_that_share_versions_have_no_gap() {
        let mut plotted = Plotted::new();
        let second = plotted.branch();
        for seconds in 1..=10 {
            plotted.report(seconds, &[(1, 1)]);
        }
        plotted
            .conn
            .batch_execute("INSERT INTO head_version (head_id, version_id) VALUES (2, 1);")
            .unwrap();
        plotted.query.perf.branches.push(second);
        plotted.query.perf.heads.push(None);

        let request = Budget::REQUEST;
        for budget in [
            // The first report has a row for each of the two lines.
            Budget { rows: 5, ..request },
            Budget {
                work: 4 * 8,
                ..request
            },
        ] {
            let perf = plot(&mut plotted, 10, budget);
            assert_eq!(
                drawn(&perf),
                vec![line(1, &[8.0, 9.0, 10.0]), line(1, &[1.0])],
                "{budget:?}"
            );
            assert!(perf.window.cut);
        }
    }

    // Kills: a line with a gap, since an old report that is read for another line has it too.
    #[test]
    fn a_line_has_no_point_past_the_first_that_is_left_out() {
        let mut plotted = Plotted::new();
        plotted.report(1, &[(1, 1), (2, 1)]);
        for seconds in 2..=10 {
            plotted.report(seconds, &[(1, 1)]);
        }
        // The first report costs 10 for its two results, and each of the others 8.
        let budget = Budget {
            work: 10 + 3 * 8,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(
            drawn(&perf),
            vec![line(1, &[8.0, 9.0, 10.0]), line(2, &[1.0])]
        );
        assert!(perf.window.cut);

        // The lines that the query does not name are those of the reports that are read.
        plotted.query.metrics = None;
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(drawn(&perf), vec![line(1, &[7.0, 8.0, 9.0, 10.0])]);
        assert!(perf.window.cut);
        assert!(perf.more);
    }

    // Kills: a plot that loses all of its points because those of another on the page are newer, and
    // one that keeps only some of them and does not say so.
    #[test]
    fn a_quiet_plot_keeps_its_newest_beside_a_busy_one() {
        let mut plotted = Plotted::new();
        let first = plotted.query.clone();
        let mut second = first.clone();
        second.perf.benchmarks = vec![plotted.benchmark()];
        for seconds in 1..=4 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let on = On {
            benchmark: 2,
            ..On::FIRST
        };
        for seconds in 5..=20 {
            plotted.report_on(on, seconds, &[(1, 1)]);
        }

        let budget = Budget {
            candidates: 12,
            rows: 6,
            ..Budget::REQUEST
        };
        let page = plots(&mut plotted, &[first, second], 20, budget);
        assert_eq!(
            page.iter()
                .map(|plot| (plot.points.x.len(), plot.window.cut))
                .collect::<Vec<_>>(),
            [(3, true), (3, true)]
        );
    }

    // Kills: a row counted once when it is a point of two lines, one not counted when it is of
    // none, which would end a read before its lines without a sign.
    #[cfg(feature = "plus")]
    #[test]
    fn a_row_is_counted_for_each_line_and_at_least_once() {
        use bencher_json::SpecUuid;

        let mut plotted = Plotted::new();
        for seconds in 1..=5 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let spec = SpecUuid::new();
        plotted
            .conn
            .batch_execute(&format!(
                "INSERT INTO spec (id, uuid, name, slug, os, architecture, cpu, memory, disk,
                    network, created, modified)
                VALUES (100, '{spec}', 'spec', 'spec', 'linux', 'x86_64', 1, 1, 1, 0, 0, 0);
                UPDATE report SET spec_id = 100 WHERE id > 3;"
            ))
            .unwrap();
        let mut points = |specs: &[Option<SpecUuid>], rows: usize| {
            let testbed = plotted.query.perf.testbeds[0];
            plotted.query.perf.testbeds = vec![testbed; specs.len()];
            plotted.query.perf.specs = specs.to_vec();
            let budget = Budget {
                rows,
                ..Budget::REQUEST
            };
            let perf = plot(&mut plotted, 10, budget);
            let lines = drawn(&perf).into_iter().map(|(_, values)| values.len());
            (lines.collect::<Vec<_>>(), perf.window.cut)
        };
        assert_eq!(points(&[None, Some(spec)], 7), (vec![5, 2], false));
        assert_eq!(points(&[None, Some(spec)], 6), (vec![4, 2], true));
        assert_eq!(points(&[Some(spec)], 2), (vec![2], false));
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

    /// A plot of how many bytes each report took for its latency, of which every report has the
    /// latency and only some of them the bytes, 10 for each.
    fn rate(reports: i64, bytes: RangeInclusive<i32>) -> Plotted {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].clone();
        let size = JsonFormula::of_measure(plotted.measure("bytes"), None);
        for seconds in 1..=reports {
            plotted.report(seconds, &[(1, 1)]);
        }
        plotted.also(bytes, 2, "value", 10.0);
        plotted.query.formulas = vec![formula(
            "b + t",
            &json!({ "b": every(&size), "t": every(&latency) }),
        )];
        plotted
    }

    // Kills: a formula that calculates from a metric that the budget left out, one that has a gap
    // since its metrics are cut at different points, and a cut of its metrics without a sign.
    #[test]
    fn a_formula_over_the_budget_keeps_its_newest_points_whole() {
        let budget = |rows: usize| Budget {
            rows,
            ..Budget::REQUEST
        };
        let every = |seconds: RangeInclusive<u32>| {
            let values = seconds.map(|seconds| f64::from(seconds) * 11.0);
            vec![line(1, &values.collect::<Vec<_>>())]
        };
        // Two rows for each point.
        let mut plotted = rate(8, 1..=8);
        for (rows, seconds, cut) in [(16, 1..=8, false), (15, 2..=8, true), (6, 6..=8, true)] {
            let perf = plot(&mut plotted, 10, budget(rows));
            assert_eq!(drawn(&perf), every(seconds), "{rows}");
            assert_eq!(perf.window.cut, cut, "{rows}");
        }

        // The last reports have no bytes, and their rows are read all the same.
        let mut plotted = rate(8, 1..=5);
        for (rows, seconds, cut) in [(13, 1..=5, false), (9, 3..=5, true)] {
            let perf = plot(&mut plotted, 10, budget(rows));
            assert_eq!(drawn(&perf), every(seconds), "{rows}");
            assert_eq!(perf.window.cut, cut, "{rows}");
        }
        let perf = plot(&mut plotted, 10, budget(3));
        assert_eq!(drawn(&perf), vec![line(1, &[])]);
        assert!(perf.window.cut, "its points are older than what it read");
    }

    // Kills: two metrics of one measure told apart by the measure alone, and a formula that spends
    // its part of the rows on metrics that it does not read.
    #[test]
    fn a_formula_of_two_metrics_of_one_measure_keeps_its_newest_points() {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].only_measure();
        plotted.measure("bytes");
        for seconds in 1..=8 {
            plotted.report(seconds, &[(1, 1)]);
        }
        plotted.also(1..=8, 1, "p99", 10.0);
        // Neither of these is a part of the formula.
        plotted.also(1..=8, 1, "max", 100.0);
        plotted.also(1..=8, 2, "value", 1000.0);
        plotted.query.formulas = vec![formula(
            "p + v",
            &json!({
                "p": { "measure": latency, "metric": "p99" },
                "v": { "measure": latency, "metric": "value" },
            }),
        )];

        let budget = Budget {
            rows: 6,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(drawn(&perf), vec![line(1, &[66.0, 77.0, 88.0])]);
        assert!(perf.window.cut);
    }

    // Kills: a point kept for a metric that a formula reads and draws no value of, which pushes out
    // the points that the line has.
    #[test]
    fn points_over_the_budget_are_those_that_a_formula_draws() {
        let mut plotted = rate(20, 1..=3);
        let budget = Budget {
            points: 3,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 30, budget);
        assert_eq!(drawn(&perf), vec![line(1, &[11.0, 22.0, 33.0])]);
        assert_eq!(perf.points.x.len(), 3);
        assert!(!perf.window.cut, "it has every point");
    }

    // Kills: a row that several formulas read counted once, so that what they hold and calculate
    // has no limit, a threshold that adds a value to a formula or checks it, and a metric that two
    // variables of one formula read counted twice.
    #[test]
    fn a_row_is_counted_for_each_formula_that_reads_it() {
        let mut plotted = Plotted::new();
        plotted.threshold();
        plotted.threshold();
        let latency = plotted.query.formulas[0].clone();
        for seconds in 1..=4 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let of_latency = json!({ "a": every(&latency), "b": every(&latency) });
        plotted.query.formulas = vec![
            formula("a + b", &of_latency),
            formula("a * b", &of_latency),
            latency,
        ];

        // Two thresholds checked each point, and three lines read it.
        let of = |seconds: RangeInclusive<u32>, calculate: fn(f64) -> f64| {
            let values = seconds.map(|seconds| calculate(f64::from(seconds)));
            line(1, &values.collect::<Vec<_>>())
        };
        for (rows, first, second) in [(24, 1..=4, 1..=4), (23, 2..=4, 2..=4), (6, 4..=4, 4..=4)] {
            let budget = Budget {
                rows,
                ..Budget::REQUEST
            };
            let perf = plot(&mut plotted, 10, budget);
            let calculated = [of(first, |t| t + t), of(second, |t| t * t)];
            assert_eq!(drawn(&perf)[..2], calculated, "{rows} rows");
            assert_eq!(perf.window.cut, rows < 24, "{rows} rows");
            let checked = perf.lines.iter().map(|line| line.model.is_some());
            assert_eq!(checked.collect::<Vec<_>>(), [false, false, true]);
        }
    }

    /// What each line draws, by its formula and variant, at each version and iteration.
    fn points(perf: &JsonConsolePerf) -> BTreeMap<(u32, String), BTreeMap<(u32, u32), f64>> {
        let JsonConsolePoints {
            report, iteration, ..
        } = &perf.points;
        let points = report.iter().enumerate().map(|(point, report)| {
            let iteration = iteration.as_ref().map_or(0, |iteration| iteration[point].0);
            (perf.reports[*report as usize].version.0, iteration)
        });
        let points = points.collect::<Vec<_>>();
        let lines = perf.lines.iter().map(|line| {
            let variant = &perf.variants[line.variant as usize];
            let values = points.iter().copied().zip(&line.series.y);
            (
                (line.formula, variant.parameters.to_string()),
                values
                    .filter_map(|(point, value)| Some((point, (*value)?)))
                    .collect(),
            )
        });
        lines.collect()
    }

    // Kills: a value that a limit changes, one that the whole plot does not have, a line that
    // keeps an older point and not a newer one, one that keeps none although its rows have room,
    // and a point left out without a sign, for stored lines and for formulas, whichever limit it is.
    #[test]
    fn a_plot_that_is_cut_draws_the_newest_of_the_whole_plot() {
        let mut plotted = Plotted::new();
        let latency = plotted.query.formulas[0].clone();
        let bytes = JsonFormula::of_measure(plotted.measure("bytes"), None);
        plotted.report(1, &[(1, 2), (2, 1)]);
        plotted.threshold();
        for (seconds, ran) in (2..).zip([
            &[(1, 1)][..],
            &[(1, 3), (2, 2)],
            &[(2, 1)],
            &[(1, 2)],
            &[(1, 1), (2, 3)],
            &[(1, 1)],
            &[(1, 2)],
        ]) {
            plotted.report(seconds, ran);
        }
        plotted.also(1..=6, 2, "value", 10.0);
        plotted.also(3..=7, 2, "peak", 100.0);
        // Read with the others, and a part of no formula.
        plotted.also(2..=6, 1, "peak", 1000.0);
        let peak = json!({ "measure": bytes.only_measure(), "metric": "peak" });
        plotted.query.formulas = vec![
            formula(
                "b / (t + n)",
                &json!({ "b": every(&bytes), "t": every(&latency), "n": { "parameter": "size" } }),
            ),
            latency.clone(),
            formula(
                "p - t - b",
                &json!({ "p": peak, "t": every(&latency), "b": every(&bytes) }),
            ),
        ];

        let whole = plot(&mut plotted, 10, Budget::REQUEST);
        assert!(!whole.window.cut);
        let whole = points(&whole);
        assert_eq!(
            whole.values().map(BTreeMap::len).collect::<Vec<_>>(),
            [9, 7, 12, 7, 6, 6]
        );
        let request = Budget::REQUEST;
        let budgets = (1..=120).flat_map(|limit| {
            [
                Budget {
                    rows: limit,
                    ..request
                },
                Budget {
                    points: limit,
                    ..request
                },
                Budget {
                    candidates: limit,
                    ..request
                },
                Budget {
                    results: limit,
                    ..request
                },
                Budget {
                    work: limit,
                    ..request
                },
                Budget {
                    names: limit,
                    ..request
                },
            ]
        });
        let mut cut_plots = 0;
        for budget in budgets {
            let perf = plot(&mut plotted, 10, budget);
            let cut = points(&perf);
            for (line, points) in &cut {
                let newest = whole[line].iter().rev().take(points.len());
                assert!(points.iter().rev().eq(newest), "{budget:?} {line:?}");
            }
            // Each of the 6 lines has its newest point in the first 8 rows that it reads.
            if (6 * 8..request.rows).contains(&budget.rows) {
                assert!(!cut.values().any(BTreeMap::is_empty), "{budget:?}");
            }
            let is_short = cut.iter().any(|(line, points)| *points != whole[line]);
            // What a limit leaves out may hold nothing that the plot draws, but for its points.
            assert!(perf.window.cut || !is_short, "{budget:?}");
            assert!(perf.window.cut == is_short || budget.points == request.points);
            assert!(perf.more || cut.len() == whole.len(), "{budget:?}");
            cut_plots += usize::from(perf.window.cut);
        }
        assert!((3..720).contains(&cut_plots));
    }

    // Kills: a plot that is said to be cut because of a line that it does not draw.
    #[test]
    fn a_plot_is_cut_only_for_a_line_that_it_draws() {
        let mut plotted = Plotted::new();
        let second = plotted.benchmark();
        plotted.query.perf.benchmarks.push(second);
        plotted.query.metrics = None;
        plotted.query.formulas = vec![JsonFormula::of_measure(plotted.measure("bytes"), None)];
        for seconds in 1..=5 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let on_second = On {
            benchmark: 2,
            ..On::FIRST
        };
        plotted.report_on(on_second, 6, &[(2, 1)]);
        // Of the first benchmark only the oldest report has bytes, and there is no room for that.
        plotted.also(1..=1, 2, "value", 10.0);
        plotted.also(6..=6, 2, "value", 10.0);

        let budget = Budget {
            work: 3 * 8,
            ..Budget::REQUEST
        };
        let perf = plot(&mut plotted, 10, budget);
        assert_eq!(drawn(&perf), vec![line(2, &[60.0])]);
        assert!(!perf.window.cut);
        assert!(perf.more);

        let whole = plot(&mut plotted, 10, Budget::REQUEST);
        assert_eq!(drawn(&whole), vec![line(1, &[10.0]), line(2, &[60.0])]);
        assert!(!whole.window.cut);
        assert!(!whole.more);
    }
}
