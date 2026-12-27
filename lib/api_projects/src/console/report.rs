use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet, hash_map::Entry},
    hash::Hash,
    rc::Rc,
    time::Duration,
};

use bencher_endpoint::{CorsResponse, Endpoint, Get, ResponseOk};
use bencher_json::{
    AlertUuid, BranchName, BranchSlug, BranchUuid, CommitTitle, DateTime, DateTimeMillis, GitHash,
    HeadUuid, MeasureUuid, MetricName, ParameterSet, ParameterSetInput, ProjectResourceId,
    ReportBenchmarkUuid, ReportUuid, ResourceName, TestbedSlug, TestbedUuid, ThresholdUuid,
    VersionUuid,
    project::{
        alert::AlertStatus,
        console::{
            ConsoleLineGroup, ConsoleLineSort, DEFAULT_CONSOLE_HISTORY_POINTS,
            DEFAULT_CONSOLE_LINES_PER_PAGE, JsonConsoleLineGroup, JsonConsoleModel,
            JsonConsolePointReport, JsonConsolePoints, JsonConsoleReport, JsonConsoleReportBranch,
            JsonConsoleReportCounts, JsonConsoleReportLine, JsonConsoleReportQueryParams,
            JsonConsoleReportRun, JsonConsoleRunReportLink, JsonConsoleSeries, JsonConsoleTestbed,
            JsonConsoleWindow, MAX_CONSOLE_HISTORY_POINTS, MAX_CONSOLE_HISTORY_REPORTS,
            MAX_CONSOLE_WINDOW_DAYS,
        },
        head::{JsonVersion, VersionNumber},
        report::{Iteration, JsonReportAlertsCounts, JsonReportWarning},
    },
};
#[cfg(feature = "plus")]
use bencher_json::{
    Architecture, ChangepointUuid, Cpu, Disk, JsonArtifact, Memory, OperatingSystem, SpecSlug,
    project::{
        console::{JsonConsoleJob, JsonConsoleLineChangepoint, JsonConsoleSpec},
        profile::JsonReportProfile,
    },
};
use bencher_rbac::project::Permission;
#[cfg(feature = "plus")]
use bencher_schema::model::project::{
    profile::ProfiledReport,
    testbed::TestbedId,
    threshold::{changepoint::ChangepointState, changepoint_watcher::UncheckedLine},
};
use bencher_schema::{
    actor_conn,
    context::{ApiContext, DbConnection},
    error::{ErrorCode, api_error, resource_not_found_err, with_auth_hint},
    model::{
        project::{
            QueryProject,
            benchmark::BenchmarkId,
            branch::{BranchId, head::HeadId},
            commit,
            measure::MeasureId,
            metric::MetricId,
            report::{QueryReport, ReportId, warning::get_reports_warnings},
            threshold::ThresholdId,
            variant::VariantId,
        },
        user::actor::{ApiActor, PubProjectBearerToken},
    },
    schema,
};
#[cfg(feature = "plus")]
use diesel::OptionalExtension as _;
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, JoinOnDsl as _,
    NullableExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
    connection::DefaultLoadingMode, query_dsl::LoadQuery,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{
    AlertRow, BenchmarkRow, Check, Counterparts, Limits, MEASURE_COLUMNS, MeasureRow, ModelRow,
    PointReport, Points, PointsBuilder, SeriesBuilder, Tables, Thinned, VariantRow, alert_json,
    before,
    formula::LineValue,
    readings::{
        BoundaryRow, LineRead, Reading, Readings, followed_and_checked, hold, newest_of_each,
        point_check,
    },
    runs::report_rows,
    start_points, thin, unique,
};
#[cfg(feature = "plus")]
use super::{
    LineSteps,
    perf::plot_models,
    runs::{JobRow, console_job},
    watchers::first_watchers,
};
use crate::{
    budget::Budget,
    perf::DEFAULT_REPORT_HISTORY,
    search::{ReportWindow, Way, metrics_of_result, to_i64},
};

#[derive(Deserialize, JsonSchema)]
pub struct ProjConsoleReportParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for a report.
    pub report: ReportUuid,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/console/projects/{project}/reports/{report}",
    unpublished = true,
}]
pub async fn proj_console_report_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjConsoleReportParams>,
    _query_params: Query<JsonConsoleReportQueryParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// View a report's lines for the console
///
/// One page of a report's lines in drawing order, each with its history over a
/// window that ends at the report, and the report's identity and run.
/// The user must be authenticated, with `view` permissions for a private project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/console/projects/{project}/reports/{report}",
    unpublished = true,
}]
pub async fn proj_console_report_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjConsoleReportParams>,
    query_params: Query<JsonConsoleReportQueryParams>,
) -> Result<ResponseOk<JsonConsoleReport>, HttpError> {
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = get_inner(
        rqctx.context(),
        path_params.into_inner(),
        query_params.into_inner(),
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::response_ok(json, api_actor.is_auth()))
}

async fn get_inner(
    context: &ApiContext,
    path_params: ProjConsoleReportParams,
    query_params: JsonConsoleReportQueryParams,
    api_actor: &ApiActor,
) -> Result<JsonConsoleReport, HttpError> {
    let project = console_project(context, &path_params.project, api_actor).await?;
    let conn = actor_conn!(context, api_actor);

    let Identity {
        report,
        version_uuid,
        version,
        title,
        branch,
        testbed,
    } = identity(conn, &project, path_params.report)?;
    #[cfg(feature = "plus")]
    let (job, spec) = report_job(conn, report.id)
        .map_err(resource_not_found_err!(Job, (&project, report.uuid)))?;
    #[cfg(not(feature = "plus"))]
    let job = None;

    let requested = requested_start(&report, query_params.start_time, query_params.window)?;
    let points = history_points(query_params.points)?;
    let filters = Filters::new(&query_params)?;
    let budget = Budget::REQUEST;
    let (history_window, mut window) = history_window(conn, &report, requested, budget)
        .map_err(resource_not_found_err!(Report, (&project, report.uuid)))?;
    let (run, warnings) = first_batch(conn, &report, version_uuid, &query_params)
        .map_err(resource_not_found_err!(Report, (&project, report.uuid)))?;
    #[cfg(feature = "plus")]
    let (artifacts, profile) = first_batch_artifacts(conn, &project, &report, &query_params)?;

    let ReportLines { lines, alerts, cut } = ReportLines::read(conn, report.id, budget.rows)
        .map_err(resource_not_found_err!(Metric, (&project, report.uuid)))?;
    let counts = report_counts(&lines, alerts);
    let lines = search(lines, query_params.search.as_deref())
        .into_iter()
        .filter(|line| filters.matches(line))
        .collect::<Vec<_>>();
    let total = to_u32(lines.len());

    let group = query_params.group.unwrap_or_default();
    let ordered = order(lines, group, query_params.sort.unwrap_or_default());

    let mut tables = Tables::default();
    let groups = groups_json(
        &mut tables,
        group,
        &ordered,
        query_params.page,
        query_params.per_page,
    );

    let page_lines = page(ordered, query_params.page, query_params.per_page);
    #[cfg(feature = "plus")]
    let page_lines = with_changepoint_models(conn, &report, page_lines, budget)
        .map_err(resource_not_found_err!(Threshold, (&project, report.uuid)))?;
    let (history, history_cut) =
        page_history(conn, &history_window, &page_lines, &report, points, budget)
            .map_err(resource_not_found_err!(Metric, (&project, report.uuid)))?;
    window.cut |= history_cut;
    let (lines, history_points, history_reports) =
        page_lines_json(&mut tables, page_lines, history);

    let Tables {
        benchmarks,
        variants,
        measures,
        models,
        ..
    } = tables;
    Ok(JsonConsoleReport {
        uuid: report.uuid,
        branch,
        testbed,
        version,
        title,
        start_time: report.start_time.into(),
        end_time: report.end_time.into(),
        bmf_version: report.bmf_version,
        adapter: report.adapter.normalize(),
        resolved_adapter: report.resolved_adapter,
        parse_outcome: report.parse_outcome,
        counts,
        cut,
        job,
        #[cfg(feature = "plus")]
        spec,
        run,
        warnings,
        #[cfg(feature = "plus")]
        artifacts,
        #[cfg(feature = "plus")]
        profile,
        #[cfg(feature = "plus")]
        changepoint_models: true,
        window,
        total,
        groups,
        lines,
        points: history_points,
        reports: history_reports,
        benchmarks,
        variants,
        measures,
        models,
    })
}

/// The report's project, which only a caller with a login reads here, even when it is public.
async fn console_project(
    context: &ApiContext,
    project: &ProjectResourceId,
    api_actor: &ApiActor,
) -> Result<QueryProject, HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        project,
        api_actor,
    )?;
    // Only the public plot is served without a login, even for a public project.
    if !api_actor.is_auth() {
        return Err(query_project
            .auth_state(api_actor)
            .auth_error(project, Permission::View));
    }
    Ok(query_project)
}

/// The lines, each that no threshold checked with the changepoint model that watches it now.
#[cfg(feature = "plus")]
fn with_changepoint_models(
    conn: &mut DbConnection,
    report: &QueryReport,
    mut lines: Vec<Line>,
    budget: Budget,
) -> diesel::QueryResult<Vec<Line>> {
    let unchecked = lines
        .iter()
        .map(|line| {
            line.check.is_none().then(|| {
                let (_, _, variant) = &*line.variant;
                let (measure_id, measure, ..) = *line.measure;
                UncheckedLine {
                    head_id: report.head_id,
                    testbed_id: report.testbed_id,
                    measure: (measure_id, measure),
                    variant,
                    metric: &line.metric,
                }
            })
        })
        .collect::<Vec<_>>();
    let model_ids = first_watchers(conn, &[unchecked], budget)?.concat();
    let models = plot_models(conn, &unique(model_ids.iter().flatten().copied()))?;
    for (line, model_id) in lines.iter_mut().zip(model_ids) {
        line.changepoint_model =
            model_id.and_then(|model_id| models.get(&model_id).copied().map(Box::new));
    }
    Ok(lines)
}

/// The page's lines as their rows draw them, each with its history, and the points and reports
/// that the histories share.
fn page_lines_json(
    tables: &mut Tables,
    lines: Vec<Line>,
    history: Thinned,
) -> (
    Vec<JsonConsoleReportLine>,
    JsonConsolePoints,
    Vec<JsonConsolePointReport>,
) {
    let Thinned {
        points,
        reports,
        series,
        #[cfg(feature = "plus")]
        changepoints,
    } = history;
    #[cfg(feature = "plus")]
    let mut changepoints = changepoints.into_iter();
    let lines = lines
        .into_iter()
        .zip(series)
        .map(|(line, history)| {
            line_json(
                tables,
                line,
                history,
                #[cfg(feature = "plus")]
                changepoints.next().unwrap_or_default(),
            )
        })
        .collect();
    (lines, points, reports)
}

/// The start a request asks for: a start time, or a window of whole days before
/// the report's start, never both.
fn requested_start(
    report: &QueryReport,
    start_time: Option<DateTimeMillis>,
    window: Option<u16>,
) -> Result<Option<DateTime>, HttpError> {
    match (start_time, window) {
        (Some(_), Some(_)) => Err(api_error(
            ErrorCode::InvalidQuery,
            "Ask for either a start time or a window, not both",
        )),
        (Some(start_time), None) => Ok(Some(start_time.into())),
        (None, window) => {
            Ok(window_length(window)?.and_then(|length| before(report.start_time, length)))
        },
    }
}

/// The length of a window of whole days.
pub(super) fn window_length(window: Option<u16>) -> Result<Option<Duration>, HttpError> {
    match window {
        Some(days) if (1..=MAX_CONSOLE_WINDOW_DAYS).contains(&days) => {
            Ok(Some(Duration::from_hours(24 * u64::from(days))))
        },
        Some(days) => Err(api_error(
            ErrorCode::InvalidQuery,
            format!("A window is from 1 to {MAX_CONSOLE_WINDOW_DAYS} days, not {days}"),
        )),
        None => Ok(None),
    }
}

/// The size a request asks each line's history to be thinned to.
pub(super) fn history_points(points: Option<u16>) -> Result<usize, HttpError> {
    match points {
        None => Ok(usize::from(DEFAULT_CONSOLE_HISTORY_POINTS)),
        Some(points) if (2..=MAX_CONSOLE_HISTORY_POINTS).contains(&points) => {
            Ok(usize::from(points))
        },
        Some(points) => Err(api_error(
            ErrorCode::InvalidQuery,
            format!("A history is from 2 to {MAX_CONSOLE_HISTORY_POINTS} points, not {points}"),
        )),
    }
}

/// The window starts four weeks before the report unless the request says
/// otherwise, never after it, and ends with it.
fn history_window(
    conn: &mut DbConnection,
    report: &QueryReport,
    start_time: Option<DateTime>,
    budget: Budget,
) -> diesel::QueryResult<(HistoryWindow, JsonConsoleWindow)> {
    let requested = start_time
        .or_else(|| before(report.start_time, DEFAULT_REPORT_HISTORY))
        .unwrap_or(report.start_time);
    let start_time = if requested.timestamp() > report.start_time.timestamp() {
        report.start_time
    } else {
        requested
    };
    let reports = report_window(report, start_time)
        .walked(conn, budget.reports)?
        .read;
    let newest = window_reports(conn, report.head_id, &reports)?;
    Ok(HistoryWindow::new(report, start_time, reports, newest))
}

/// The reports on a report's testbed that its window may hold: those that started in it and ended
/// by the report.
pub(super) fn report_window(report: &QueryReport, start_time: DateTime) -> ReportWindow {
    let QueryReport {
        id,
        testbed_id,
        end_time,
        ..
    } = *report;
    ReportWindow::new(vec![testbed_id], start_time, Some(end_time), Some(id))
}

/// The window of a report's histories.
pub(super) struct HistoryWindow {
    pub head_id: HeadId,
    /// The window cut to the reports that the histories hold.
    pub reports: ReportWindow,
    /// Those reports, newest first and at most [`MAX_CONSOLE_HISTORY_REPORTS`] of them.
    pub held: Vec<PointReport>,
}

impl HistoryWindow {
    /// The window of a report that starts at `start_time`, from its `newest` reports: every one
    /// that `reports` holds, or one more than the histories do.
    pub fn new(
        report: &QueryReport,
        start_time: DateTime,
        reports: ReportWindow,
        newest: Vec<PointReport>,
    ) -> (Self, JsonConsoleWindow) {
        let mut held = newest;
        let left_out = held.get(MAX_CONSOLE_HISTORY_REPORTS).cloned();
        held.truncate(MAX_CONSOLE_HISTORY_REPORTS);
        let clamped = left_out.is_some();
        let start_time = held
            .iter()
            .map(|report| report.start_time)
            .min_by_key(DateTime::timestamp)
            .filter(|_| clamped)
            .unwrap_or(start_time);
        let json = JsonConsoleWindow {
            start_time: start_time.into(),
            end_time: report.end_time.into(),
            clamped,
            cut: !clamped && reports.is_cut(),
        };
        let reports = match left_out {
            Some(report) => reports.newer_than(report.end_time, report.id),
            None => reports,
        };
        let window = Self {
            head_id: report.head_id,
            reports,
            held,
        };
        (window, json)
    }
}

/// The lines whose benchmark, variant parameters, measure, or metric hold the
/// search, ignoring case, read the way a row reads: `benchmark key=value measure metric`.
fn search(lines: Vec<Line>, search: Option<&str>) -> Vec<Line> {
    let Some(search) = search.map(str::to_lowercase) else {
        return lines;
    };
    lines
        .into_iter()
        .filter(|line| {
            let (_, _, benchmark, _) = &*line.benchmark;
            let (_, _, parameters) = &*line.variant;
            let (_, _, measure, _, _, _, _) = &*line.measure;
            let mut row = AsRef::<str>::as_ref(benchmark).to_owned();
            for tag in parameters.tags() {
                row.push(' ');
                row.push_str(&tag);
            }
            row.push(' ');
            row.push_str(measure.as_ref());
            row.push(' ');
            row.push_str(line.metric.as_ref());
            row.to_lowercase().contains(&search)
        })
        .collect()
}

/// The lines a request narrows to by measure, metric name, and parameters.
struct Filters {
    measure: Option<MeasureUuid>,
    metric: Option<MetricName>,
    parameters: Option<ParameterSet>,
}

impl Filters {
    fn new(query_params: &JsonConsoleReportQueryParams) -> Result<Self, HttpError> {
        Ok(Self {
            measure: query_params.measure,
            metric: query_params.metric.clone(),
            parameters: query_params
                .parameters
                .as_deref()
                .map(str::parse::<ParameterSetInput>)
                .transpose()
                .map_err(|e| api_error(ErrorCode::InvalidQuery, e))?
                .map(Into::into),
        })
    }

    fn matches(&self, line: &Line) -> bool {
        self.measure.is_none_or(|measure| line.measure.1 == measure)
            && self
                .metric
                .as_ref()
                .is_none_or(|metric| line.metric == *metric)
            && self
                .parameters
                .as_ref()
                .is_none_or(|parameters| parameters.is_subset_of(&line.variant.2))
    }
}

fn page(groups: Vec<Vec<Line>>, page: Option<u32>, per_page: Option<u8>) -> Vec<Line> {
    let per_page = usize::from(per_page.unwrap_or(DEFAULT_CONSOLE_LINES_PER_PAGE));
    let page = usize::try_from(page.unwrap_or(1)).unwrap_or(usize::MAX);
    groups
        .into_iter()
        .flatten()
        .skip(page.saturating_sub(1).saturating_mul(per_page))
        .take(per_page)
        .collect()
}

struct Identity {
    report: QueryReport,
    version_uuid: VersionUuid,
    version: JsonVersion,
    title: Option<CommitTitle>,
    branch: JsonConsoleReportBranch,
    testbed: JsonConsoleTestbed,
}

type IdentityRow = (
    QueryReport,
    (
        VersionUuid,
        VersionNumber,
        Option<GitHash>,
        Option<CommitTitle>,
    ),
    (BranchId, BranchUuid, BranchName, BranchSlug, HeadUuid),
    (TestbedUuid, ResourceName, TestbedSlug),
);

fn identity(
    conn: &mut DbConnection,
    project: &QueryProject,
    report_uuid: ReportUuid,
) -> Result<Identity, HttpError> {
    let (
        report,
        (version_uuid, number, hash, title),
        (branch_id, branch_uuid, branch_name, branch_slug, head_uuid),
        testbed,
    ) = schema::report::table
        .inner_join(schema::version::table.on(schema::version::id.eq(schema::report::version_id)))
        .left_join(schema::commit::table.on(commit::of_version()))
        .inner_join(schema::head::table.on(schema::head::id.eq(schema::report::head_id)))
        .inner_join(schema::branch::table.on(schema::branch::id.eq(schema::head::branch_id)))
        .inner_join(schema::testbed::table.on(schema::testbed::id.eq(schema::report::testbed_id)))
        .filter(schema::report::project_id.eq(project.id))
        .filter(schema::report::uuid.eq(report_uuid))
        .select((
            QueryReport::as_select(),
            (
                schema::version::uuid,
                schema::version::number,
                schema::version::hash,
                schema::commit::title.nullable(),
            ),
            (
                schema::branch::id,
                schema::branch::uuid,
                schema::branch::name,
                schema::branch::slug,
                schema::head::uuid,
            ),
            (
                schema::testbed::uuid,
                schema::testbed::name,
                schema::testbed::slug,
            ),
        ))
        .first::<IdentityRow>(conn)
        .map_err(resource_not_found_err!(Report, (project, report_uuid)))?;
    let start_point = start_points(conn, &[branch_id])?.remove(&branch_id);
    let (testbed_uuid, testbed_name, testbed_slug) = testbed;
    Ok(Identity {
        report,
        version_uuid,
        version: JsonVersion { number, hash },
        title,
        branch: JsonConsoleReportBranch {
            uuid: branch_uuid,
            name: branch_name,
            slug: branch_slug,
            head: head_uuid,
            start_point,
        },
        testbed: JsonConsoleTestbed {
            uuid: testbed_uuid,
            name: testbed_name,
            slug: testbed_slug,
            #[cfg(feature = "plus")]
            spec: None,
        },
    })
}

#[cfg(feature = "plus")]
type SpecRow = (
    ResourceName,
    SpecSlug,
    OperatingSystem,
    Architecture,
    Cpu,
    Memory,
    Disk,
);

/// The report's runner job, while its results are not in, and the spec it ran on.
#[cfg(feature = "plus")]
fn report_job(
    conn: &mut DbConnection,
    report_id: ReportId,
) -> diesel::QueryResult<(Option<JsonConsoleJob>, Option<JsonConsoleSpec>)> {
    let Some(((_, status, created, started, completed), spec)) = schema::job::table
        .inner_join(schema::spec::table)
        .filter(schema::job::report_id.eq(report_id))
        .select((
            (
                schema::job::report_id,
                schema::job::status,
                schema::job::created,
                schema::job::started,
                schema::job::completed,
            ),
            (
                schema::spec::name,
                schema::spec::slug,
                schema::spec::os,
                schema::spec::architecture,
                schema::spec::cpu,
                schema::spec::memory,
                schema::spec::disk,
            ),
        ))
        .first::<(JobRow, SpecRow)>(conn)
        .optional()?
    else {
        return Ok((None, None));
    };
    let (name, slug, os, architecture, cpu, memory, disk) = spec;
    Ok((
        console_job(status, created, started, completed),
        Some(JsonConsoleSpec {
            name,
            slug,
            os,
            architecture,
            cpu,
            memory,
            disk,
        }),
    ))
}

/// The report's artifacts and its profile, which the page reads from its first batch alone.
#[cfg(feature = "plus")]
fn first_batch_artifacts(
    conn: &mut DbConnection,
    project: &QueryProject,
    report: &QueryReport,
    query_params: &JsonConsoleReportQueryParams,
) -> Result<(Option<Vec<JsonArtifact>>, Option<JsonReportProfile>), HttpError> {
    if query_params.page.unwrap_or(1) > 1 || query_params.per_page == Some(0) {
        return Ok((None, None));
    }
    let (artifacts, profile) = ProfiledReport::from(report).artifacts(conn, project)?;
    Ok(((!artifacts.is_empty()).then_some(artifacts), profile))
}

/// The report's run and its warnings, which the page reads from its first batch alone.
fn first_batch(
    conn: &mut DbConnection,
    report: &QueryReport,
    version: VersionUuid,
    query_params: &JsonConsoleReportQueryParams,
) -> diesel::QueryResult<(Option<JsonConsoleReportRun>, Option<Vec<JsonReportWarning>>)> {
    if query_params.page.unwrap_or(1) > 1 || query_params.per_page == Some(0) {
        return Ok((None, None));
    }
    let run = report_run(conn, report, version)?;
    let warnings = get_reports_warnings(conn, &[report.id])?.remove(&report.id);
    Ok((run, warnings))
}

/// The report's run as the run page lists it, or none when that page lists none of its
/// reports. A report the run leaves out still steps to the reports on either side of its start.
fn report_run(
    conn: &mut DbConnection,
    report: &QueryReport,
    version: VersionUuid,
) -> diesel::QueryResult<Option<JsonConsoleReportRun>> {
    let rows = report_rows(conn, &[report.version_id])?;
    if rows.is_empty() {
        return Ok(None);
    }
    // The run page's order, which its rows come in.
    let key = |start: DateTime, end: DateTime, created: DateTime, id: ReportId| {
        (start.timestamp(), end.timestamp(), created.timestamp(), id)
    };
    let own = key(
        report.start_time,
        report.end_time,
        report.created,
        report.id,
    );
    let before =
        rows.partition_point(|row| key(row.start_time, row.end_time, row.created, row.id) < own);
    let order = rows
        .get(before)
        .filter(|row| row.id == report.id)
        .map(|_| to_u32(before + 1));
    let after = before + usize::from(order.is_some());
    let link = |index: usize| {
        rows.get(index).map(|row| JsonConsoleRunReportLink {
            uuid: row.uuid,
            order: to_u32(index + 1),
            testbed: row.testbed.name.clone(),
            start_time: row.start_time.into(),
        })
    };
    Ok(Some(JsonConsoleReportRun {
        uuid: version,
        order,
        total: to_u32(rows.len()),
        previous: before.checked_sub(1).and_then(link),
        next: link(after),
    }))
}

/// The window's reports on the report's own head, up to and including the report
/// itself, newest first and at most one more than [`MAX_CONSOLE_HISTORY_REPORTS`].
///
/// A report comes before another when it ended first, which is the order the
/// `(testbed_id, end_time)` index can walk.
fn window_reports(
    conn: &mut DbConnection,
    head_id: HeadId,
    reports: &ReportWindow,
) -> diesel::QueryResult<Vec<PointReport>> {
    Ok(schema::report::table
        .inner_join(
            schema::head_version::table
                .on(schema::head_version::version_id.eq(schema::report::version_id)),
        )
        .inner_join(schema::version::table.on(schema::version::id.eq(schema::report::version_id)))
        .left_join(schema::commit::table.on(commit::of_version()))
        .filter(schema::head_version::head_id.eq(head_id))
        .filter(reports.holds(Way::Newest))
        .order((schema::report::end_time.desc(), schema::report::id.desc()))
        .limit(to_i64(MAX_CONSOLE_HISTORY_REPORTS + 1))
        .select((
            schema::report::id,
            schema::report::uuid,
            schema::report::start_time,
            schema::report::end_time,
            schema::report::created,
            schema::version::number,
            schema::version::hash,
            schema::commit::title.nullable(),
        ))
        .load::<(
            ReportId,
            ReportUuid,
            DateTime,
            DateTime,
            DateTime,
            VersionNumber,
            Option<GitHash>,
            Option<CommitTitle>,
        )>(conn)?
        .into_iter()
        .map(
            |(id, uuid, start_time, end_time, created, version, hash, title)| PointReport {
                id,
                uuid,
                start_time,
                end_time,
                created,
                version,
                hash,
                title,
            },
        )
        .collect())
}

/// A report joined to the heads that hold its version, and to its version.
pub(super) type WindowSource = diesel::dsl::InnerJoinQuerySource<
    diesel::dsl::InnerJoinQuerySource<
        schema::report::table,
        schema::head_version::table,
        diesel::dsl::Eq<schema::head_version::version_id, schema::report::version_id>,
    >,
    schema::version::table,
    diesel::dsl::Eq<schema::version::id, schema::report::version_id>,
>;

/// A report joined as in [`WindowSource`], and to its version's commit, if it has a row.
pub(super) type WindowTitleSource =
    diesel::dsl::LeftJoinQuerySource<WindowSource, schema::commit::table, commit::of_version>;

/// One metric of the report, once per threshold that checked it.
type LineRow = (
    Iteration,
    BenchmarkRow,
    VariantRow,
    MeasureRow,
    (MetricId, MetricName, f64),
    Option<(CheckRow, ThresholdUuid, ModelRow, Option<AlertRow>)>,
);

pub(super) type CheckRow = (ThresholdId, Option<f64>, Option<f64>, Option<f64>);

/// The report's metrics, or, when it has more than are read, those of its last iterations first.
fn line_rows(
    report_id: ReportId,
    limit: usize,
    newest: bool,
) -> impl LoadQuery<'static, DbConnection, LineRow> {
    let query = schema::report_benchmark::table
        .inner_join(
            schema::benchmark::table
                .on(schema::benchmark::id.eq(schema::report_benchmark::benchmark_id)),
        )
        .inner_join(
            schema::variant::table.on(schema::variant::id.eq(schema::report_benchmark::variant_id)),
        )
        .inner_join(
            schema::metric::table
                .on(schema::metric::report_benchmark_id.eq(schema::report_benchmark::id)),
        )
        .inner_join(schema::measure::table.on(schema::measure::id.eq(schema::metric::measure_id)))
        // Flat, with explicit `ON` clauses, so SQLite seeks each outer join
        // instead of scanning the boundary table.
        .left_join(schema::boundary::table.on(schema::boundary::metric_id.eq(schema::metric::id)))
        .left_join(
            schema::threshold::table.on(schema::threshold::id.eq(schema::boundary::threshold_id)),
        )
        .left_join(schema::model::table.on(schema::model::id.eq(schema::boundary::model_id)))
        .left_join(schema::alert::table.on(schema::alert::boundary_id.eq(schema::boundary::id)))
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .select((
            schema::report_benchmark::iteration,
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
            MEASURE_COLUMNS,
            (
                schema::metric::id,
                schema::metric::name,
                schema::metric::value,
            ),
            (
                (
                    schema::boundary::threshold_id,
                    schema::boundary::baseline,
                    schema::boundary::lower_limit,
                    schema::boundary::upper_limit,
                ),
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
                (
                    schema::alert::uuid,
                    schema::alert::boundary_limit,
                    schema::alert::status,
                )
                    .nullable(),
            )
                .nullable(),
        ))
        .limit(to_i64(limit))
        .into_boxed();
    if newest {
        // Every column is one an index already walks, so the limit ends the read.
        query.order((
            schema::report_benchmark::iteration.desc(),
            schema::report_benchmark::benchmark_id.desc(),
            schema::report_benchmark::variant_id.desc(),
            schema::metric::measure_id.desc(),
            schema::metric::name.desc(),
            schema::boundary::threshold_id.desc(),
        ))
    } else {
        query
    }
}

/// A line: one metric name of one measure of one variant.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct LineKey {
    variant: VariantId,
    measure: MeasureId,
    metric: MetricName,
}

/// A line as its row shows it in this report.
pub(super) struct Line {
    // Shared by the lines of a report, which can have very many.
    benchmark: Rc<BenchmarkRow>,
    variant: Rc<VariantRow>,
    measure: Rc<MeasureRow>,
    metric: MetricName,
    iteration: Iteration,
    /// How many iterations of the report ran the line: one past the highest.
    iterations: u32,
    value: f64,
    check: Option<Check>,
    /// The changepoint model that watches a line no threshold checked, once read, which few of
    /// them are.
    changepoint_model: Option<Box<JsonConsoleModel>>,
}

impl Line {
    pub(super) fn new(
        benchmark: Rc<BenchmarkRow>,
        variant: Rc<VariantRow>,
        measure: Rc<MeasureRow>,
        metric: MetricName,
        iteration: Iteration,
        value: f64,
        check: Option<Check>,
    ) -> Self {
        Self {
            benchmark,
            variant,
            measure,
            metric,
            iteration,
            iterations: 1,
            value,
            check,
            changepoint_model: None,
        }
    }

    pub(super) fn key(&self) -> LineKey {
        LineKey {
            variant: self.variant.0,
            measure: self.measure.0,
            metric: self.metric.clone(),
        }
    }

    fn alerting(&self) -> bool {
        self.check
            .as_ref()
            .is_some_and(|check| check.alert.is_some())
    }

    fn score(&self) -> Option<f64> {
        self.check
            .as_ref()
            .and_then(|check| check.score(self.value))
    }

    fn group_key(&self, group: ConsoleLineGroup) -> GroupKey {
        match group {
            ConsoleLineGroup::Benchmark => GroupKey::Benchmark(self.benchmark.0),
            ConsoleLineGroup::Measure => GroupKey::Measure(self.measure.0),
        }
    }

    /// Benchmark, variant parameters, measure, and metric name, with the row
    /// identifiers last so the order is total.
    pub(super) fn cmp_name(&self, other: &Self) -> Ordering {
        let (benchmark_id, _, benchmark_name, _) = &*self.benchmark;
        let (variant_id, _, parameters) = &*self.variant;
        let (measure_id, _, measure_name, _, _, _, _) = &*self.measure;
        let (other_benchmark_id, _, other_benchmark_name, _) = &*other.benchmark;
        let (other_variant_id, _, other_parameters) = &*other.variant;
        let (other_measure_id, _, other_measure_name, _, _, _, _) = &*other.measure;
        AsRef::<str>::as_ref(benchmark_name)
            .cmp(AsRef::<str>::as_ref(other_benchmark_name))
            .then_with(|| parameters.cmp(other_parameters))
            .then_with(|| {
                AsRef::<str>::as_ref(measure_name).cmp(AsRef::<str>::as_ref(other_measure_name))
            })
            .then_with(|| {
                AsRef::<str>::as_ref(&self.metric).cmp(AsRef::<str>::as_ref(&other.metric))
            })
            .then_with(|| benchmark_id.cmp(other_benchmark_id))
            .then_with(|| variant_id.cmp(other_variant_id))
            .then_with(|| measure_id.cmp(other_measure_id))
    }

    /// The group's title, with its row identifier so the order is total.
    fn cmp_group(&self, other: &Self, group: ConsoleLineGroup) -> Ordering {
        match group {
            ConsoleLineGroup::Benchmark => {
                let (id, _, name, _) = &*self.benchmark;
                let (other_id, _, other_name, _) = &*other.benchmark;
                AsRef::<str>::as_ref(name)
                    .cmp(AsRef::<str>::as_ref(other_name))
                    .then_with(|| id.cmp(other_id))
            },
            ConsoleLineGroup::Measure => {
                let (id, _, name, _, _, _, _) = &*self.measure;
                let (other_id, _, other_name, _, _, _, _) = &*other.measure;
                AsRef::<str>::as_ref(name)
                    .cmp(AsRef::<str>::as_ref(other_name))
                    .then_with(|| id.cmp(other_id))
            },
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
enum GroupKey {
    Benchmark(BenchmarkId),
    Measure(MeasureId),
}

struct ReportLines {
    lines: Vec<Line>,
    alerts: JsonReportAlertsCounts,
    /// Whether the report has more metrics than were read.
    cut: bool,
}

impl ReportLines {
    /// The lines of the report, from at most `limit` of its rows. A report with more has the lines
    /// of its last iterations.
    fn read(
        conn: &mut DbConnection,
        report_id: ReportId,
        limit: usize,
    ) -> diesel::QueryResult<Self> {
        if let Some(metrics) = ReportMetrics::every(conn, report_id, limit)? {
            return Ok(Self::new(metrics, false));
        }
        ReportMetrics::newest(conn, report_id, limit).map(|metrics| Self::new(metrics, true))
    }

    fn new(metrics: ReportMetrics, cut: bool) -> Self {
        let ReportMetrics {
            metrics,
            alert_statuses,
            ..
        } = metrics;
        // A line's row is the iteration that alerted, and otherwise its last.
        let mut lines: HashMap<LineKey, Line> = HashMap::new();
        for (mut line, checks) in metrics {
            line.check = Check::choose(checks);
            match lines.entry(line.key()) {
                Entry::Vacant(entry) => {
                    entry.insert(line);
                },
                Entry::Occupied(mut entry) => {
                    let kept = entry.get_mut();
                    let iterations = kept.iterations.max(line.iterations);
                    if (line.alerting(), line.iteration.0) > (kept.alerting(), kept.iteration.0) {
                        *kept = line;
                    }
                    kept.iterations = iterations;
                },
            }
        }

        let active = alert_statuses
            .values()
            .filter(|status| matches!(status, AlertStatus::Active))
            .count();
        Self {
            lines: lines.into_values().collect(),
            alerts: JsonReportAlertsCounts {
                total: to_u32(alert_statuses.len()),
                active: to_u32(active),
            },
            cut,
        }
    }
}

/// A report's metrics, each with the checks of the thresholds that checked it.
#[derive(Default)]
struct ReportMetrics {
    metrics: Vec<(Line, Vec<Check>)>,
    index: HashMap<MetricId, usize>,
    benchmarks: HashMap<BenchmarkId, Rc<BenchmarkRow>>,
    variants: HashMap<VariantId, Rc<VariantRow>>,
    measures: HashMap<MeasureId, Rc<MeasureRow>>,
    alert_statuses: HashMap<AlertUuid, AlertStatus>,
}

impl ReportMetrics {
    /// Every metric of the report, or `None` when it has more than `limit` rows.
    fn every(
        conn: &mut DbConnection,
        report_id: ReportId,
        limit: usize,
    ) -> diesel::QueryResult<Option<Self>> {
        let mut metrics = Self::default();
        let rows = line_rows(report_id, limit.saturating_add(1), false)
            .load_iter::<LineRow, DefaultLoadingMode>(conn)?;
        for (read, row) in rows.enumerate() {
            if read == limit {
                return Ok(None);
            }
            metrics.push(row?);
        }
        Ok(Some(metrics))
    }

    /// The metrics of the report's last iterations whose rows fit in `limit`, each with every
    /// check.
    fn newest(
        conn: &mut DbConnection,
        report_id: ReportId,
        limit: usize,
    ) -> diesel::QueryResult<Self> {
        let mut metrics = Self::default();
        let rows = line_rows(report_id, limit.saturating_add(1), true)
            .load_iter::<LineRow, DefaultLoadingMode>(conn)?;
        for (read, row) in rows.enumerate() {
            let row = row?;
            if read == limit {
                let (.., (metric_id, ..), _) = row;
                metrics.leave_out(metric_id);
                break;
            }
            metrics.push(row);
        }
        Ok(metrics)
    }

    fn push(
        &mut self,
        (iteration, benchmark, variant, measure, (metric_id, metric, value), check): LineRow,
    ) {
        let Self {
            metrics,
            index,
            benchmarks,
            variants,
            measures,
            alert_statuses,
        } = self;
        let position = *index.entry(metric_id).or_insert_with(|| {
            metrics.push((
                Line {
                    benchmark: shared(benchmarks, benchmark.0, benchmark),
                    variant: shared(variants, variant.0, variant),
                    measure: shared(measures, measure.0, measure),
                    metric,
                    iteration,
                    iterations: iteration.0.saturating_add(1),
                    value,
                    check: None,
                    changepoint_model: None,
                },
                Vec::new(),
            ));
            metrics.len() - 1
        });
        let Some((boundary, threshold_uuid, model, alert)) = check else {
            return;
        };
        if let Some((uuid, _, status)) = alert {
            alert_statuses.insert(uuid, status);
        }
        let (threshold_id, baseline, lower_limit, upper_limit) = boundary;
        if let Some((_, checks)) = metrics.get_mut(position) {
            checks.push(Check {
                threshold_id,
                threshold_uuid,
                model,
                limits: Limits {
                    baseline,
                    lower_limit,
                    upper_limit,
                },
                alert: alert_json(alert),
            });
        }
    }

    /// Leave out the last metric if it is this one, which has more checks than were read.
    fn leave_out(&mut self, metric_id: MetricId) {
        if self.index.contains_key(&metric_id)
            && let Some((_, checks)) = self.metrics.pop()
        {
            for alert in checks.into_iter().filter_map(|check| check.alert) {
                self.alert_statuses.remove(&alert.uuid);
            }
        }
    }
}

fn shared<K: Eq + Hash, V>(rows: &mut HashMap<K, Rc<V>>, id: K, row: V) -> Rc<V> {
    Rc::clone(rows.entry(id).or_insert_with(|| Rc::new(row)))
}

/// The lines in drawing order, cut into their groups.
///
/// By name, groups with an alert come first and alerting lines lead their group,
/// then the rest by name. By delta, lines go worst first inside their group and
/// groups by their worst line, with lines no threshold scored last.
fn order(lines: Vec<Line>, group: ConsoleLineGroup, sort: ConsoleLineSort) -> Vec<Vec<Line>> {
    let mut by_key: HashMap<GroupKey, Vec<Line>> = HashMap::new();
    for line in lines {
        by_key.entry(line.group_key(group)).or_default().push(line);
    }
    let mut groups = by_key.into_values().collect::<Vec<_>>();
    for lines in &mut groups {
        match sort {
            ConsoleLineSort::Name => {
                lines.sort_by(|a, b| b.alerting().cmp(&a.alerting()).then_with(|| a.cmp_name(b)));
            },
            ConsoleLineSort::Delta => {
                lines.sort_by(|a, b| worst_first(a.score(), b.score()).then_with(|| a.cmp_name(b)));
            },
        }
    }
    groups.sort_by(|a, b| {
        let (Some(first_a), Some(first_b)) = (a.first(), b.first()) else {
            return Ordering::Equal;
        };
        // Each group is sorted already, so its first line says whether it
        // alerted, and is its worst.
        let lead = match sort {
            ConsoleLineSort::Name => first_b.alerting().cmp(&first_a.alerting()),
            ConsoleLineSort::Delta => worst_first(first_a.score(), first_b.score()),
        };
        lead.then_with(|| first_a.cmp_group(first_b, group))
    });
    groups
}

fn worst_first(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => b.total_cmp(&a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// The client holds the first page, so later pages leave the groups out.
fn groups_json(
    tables: &mut Tables,
    group: ConsoleLineGroup,
    ordered: &[Vec<Line>],
    page: Option<u32>,
    per_page: Option<u8>,
) -> Vec<JsonConsoleLineGroup> {
    // A page of no lines only counts them.
    if page.unwrap_or(1) > 1 || per_page == Some(0) {
        return Vec::new();
    }
    ordered
        .iter()
        .map(|lines| group_json(tables, group, lines))
        .collect()
}

fn group_json(
    tables: &mut Tables,
    group: ConsoleLineGroup,
    lines: &[Line],
) -> JsonConsoleLineGroup {
    let (key, measures) = match (group, lines.first()) {
        (ConsoleLineGroup::Benchmark, Some(line)) => (
            tables.benchmark(&line.benchmark),
            Some(group_measures(tables, lines)),
        ),
        (ConsoleLineGroup::Measure, Some(line)) => (tables.measure(&line.measure), None),
        (ConsoleLineGroup::Benchmark | ConsoleLineGroup::Measure, None) => {
            debug_assert!(false, "a group has a line");
            (0, None)
        },
    };
    JsonConsoleLineGroup {
        key,
        lines: to_u32(lines.len()),
        variants: count(lines.iter().map(|line| line.variant.0)),
        alerts: to_u32(lines.iter().filter(|line| line.alerting()).count()),
        measures,
    }
}

/// The measures of a group's lines, in name order.
fn group_measures(tables: &mut Tables, lines: &[Line]) -> Vec<u32> {
    let mut seen = HashSet::new();
    let mut measures = lines
        .iter()
        .map(|line| &*line.measure)
        .filter(|(id, ..)| seen.insert(*id))
        .collect::<Vec<_>>();
    measures.sort_by(|(_, _, a, ..), (_, _, b, ..)| a.as_ref().cmp(b.as_ref()));
    measures
        .into_iter()
        .map(|measure| tables.measure(measure))
        .collect()
}

pub(super) fn line_json(
    tables: &mut Tables,
    line: Line,
    history: JsonConsoleSeries,
    #[cfg(feature = "plus")] changepoints: Vec<JsonConsoleLineChangepoint>,
) -> JsonConsoleReportLine {
    let Line {
        benchmark,
        variant,
        measure,
        metric,
        iteration,
        iterations,
        value,
        check,
        changepoint_model,
    } = line;
    let benchmark = tables.benchmark(&benchmark);
    let variant = tables.variant(&variant, benchmark);
    let measure = tables.measure(&measure);
    let model = check.as_ref().map(|check| tables.model(check));
    let changepoint_model = changepoint_model.map(|model| tables.model_json(*model));
    let (limits, alert) = check.map_or(
        (
            Limits {
                baseline: None,
                lower_limit: None,
                upper_limit: None,
            },
            None,
        ),
        |check| (check.limits, check.alert),
    );
    let Limits {
        baseline,
        lower_limit,
        upper_limit,
    } = limits;
    JsonConsoleReportLine {
        benchmark,
        variant,
        measure,
        metric,
        value,
        iteration: (iteration.0 != 0).then_some(iteration),
        iterations: (iterations > 1).then_some(iterations),
        model,
        changepoint_model,
        baseline,
        lower_limit,
        upper_limit,
        alert,
        history,
        #[cfg(feature = "plus")]
        changepoints,
    }
}

/// Each metric of the lines in the windows' reports, once per threshold
/// that checked it, with that threshold's boundary and alert.
type HistoryRow = (
    (ReportId, Iteration, VariantId, ReportBenchmarkUuid),
    MeasureId,
    MetricName,
    f64,
    Option<BoundaryRow>,
    Option<AlertRow>,
);

/// The readings of each window's lines, by the line's position in its window, with every window's
/// lines sharing one budget.
pub(super) fn history_readings(
    conn: &mut DbConnection,
    windows: &[(&HistoryWindow, &[Line])],
    budget: Budget,
) -> diesel::QueryResult<Vec<Readings>> {
    let readings = if let Some(crossed) = crossed_readings(conn, windows, budget.rows)? {
        crossed
    } else {
        let lines = windows
            .iter()
            .enumerate()
            .flat_map(|(window, (history, lines))| {
                let lines = lines.iter().enumerate();
                lines.map(move |(position, line)| {
                    let read = LineRead {
                        window: history.reports.clone(),
                        head_id: history.head_id,
                        spec_id: None,
                        variant_id: line.variant.0,
                        value: LineValue::Metric(line.measure.0, line.metric.clone()),
                    };
                    ((window, position), read)
                })
            })
            .collect();
        newest_of_each(conn, windows.len(), lines, budget)?
    };
    let mut windows = windows
        .iter()
        .map(|(_, lines)| lines.len())
        .zip(readings)
        .collect::<Vec<_>>();
    hold(&mut windows, budget.points);
    Ok(windows.into_iter().map(|(_, readings)| readings).collect())
}

/// The readings from one statement for every line: each window's reports crossed with the variants
/// of its own lines, each pair an index seek. `None` once these, or the rows behind them, are more
/// than `limit`.
fn crossed_readings(
    conn: &mut DbConnection,
    windows: &[(&HistoryWindow, &[Line])],
    limit: usize,
) -> diesel::QueryResult<Option<Vec<Readings>>> {
    // The windows of nearby reports overlap, and two alerts can raise on one line, so one row can
    // be a reading of many lines.
    let mut line_index: HashMap<LineKey, Vec<(usize, usize)>> = HashMap::new();
    for (window, (_, lines)) in windows.iter().enumerate() {
        for (position, line) in lines.iter().enumerate() {
            line_index
                .entry(line.key())
                .or_default()
                .push((window, position));
        }
    }
    let ended = windows
        .iter()
        .map(|(window, _)| {
            window
                .held
                .iter()
                .map(|report| (report.id, report.end_time))
                .collect::<HashMap<_, _>>()
        })
        .collect::<Vec<_>>();
    let mut readings = windows
        .iter()
        .map(|_| Readings::default())
        .collect::<Vec<_>>();
    let mut spent = 0;
    let rows = history_rows(windows, limit.saturating_add(1))
        .load_iter::<HistoryRow, DefaultLoadingMode>(conn)?;
    for row in rows {
        let ((report, iteration, variant, _), measure, metric, value, boundary, alert) = row?;
        let check = boundary.map(|boundary| point_check(boundary, alert));
        // The variants and measures cross, so keep only the rows of a line.
        let key = LineKey {
            variant,
            measure,
            metric,
        };
        let mut points = 0;
        for (window, position) in line_index.get(&key).into_iter().flatten() {
            if let Some((end_time, readings)) = ended
                .get(*window)
                .and_then(|ended| ended.get(&report))
                .zip(readings.get_mut(*window))
            {
                points += 1;
                readings.rows.push((
                    *position,
                    Reading {
                        report,
                        end_time: *end_time,
                        iteration,
                        value,
                        check,
                    },
                ));
            }
        }
        spent += points.max(1);
        if spent > limit {
            return Ok(None);
        }
    }
    Ok(Some(readings))
}

fn history_rows<'q>(
    windows: &[(&HistoryWindow, &[Line])],
    limit: usize,
) -> impl LoadQuery<'q, DbConnection, HistoryRow> + use<'q> {
    let measure_ids = unique(
        windows
            .iter()
            .flat_map(|(_, lines)| lines.iter())
            .map(|line| line.measure.0),
    );
    let mut query = schema::metric::table
        .inner_join(schema::report_benchmark::table.on(metrics_of_result()))
        // Every threshold's boundary of a metric, since a line also draws the limits of
        // its threshold's counterparts. Flat, with explicit `ON` clauses, so SQLite
        // seeks each metric's few boundaries instead of scanning the boundary table.
        .left_join(schema::boundary::table.on(schema::boundary::metric_id.eq(schema::metric::id)))
        .left_join(schema::alert::table.on(schema::alert::boundary_id.eq(schema::boundary::id)))
        .select((
            (
                schema::report_benchmark::report_id,
                schema::report_benchmark::iteration,
                schema::report_benchmark::variant_id,
                // Outside the covering report index, so SQLite seeks each variant of a report
                // rather than scanning all of the report's rows.
                schema::report_benchmark::uuid,
            ),
            schema::metric::measure_id,
            schema::metric::name,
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
        .into_boxed();
    for (window, lines) in windows {
        let report_ids = window
            .held
            .iter()
            .map(|report| report.id)
            .collect::<Vec<_>>();
        let variant_ids = unique(lines.iter().map(|line| line.variant.0));
        query = query.or_filter(
            schema::report_benchmark::report_id
                .eq_any(report_ids)
                .and(schema::report_benchmark::variant_id.eq_any(variant_ids)),
        );
    }
    query
        // SQLite would otherwise read every metric the measure ever had for each result.
        .filter((schema::metric::measure_id + 0).eq_any(measure_ids))
        .limit(to_i64(limit))
}

/// The page's lines over the window that ends at the report, each thinned to `points`, and whether
/// the budget left out any of their points.
fn page_history(
    conn: &mut DbConnection,
    window: &HistoryWindow,
    lines: &[Line],
    report: &QueryReport,
    points: usize,
    budget: Budget,
) -> diesel::QueryResult<(Thinned, bool)> {
    if lines.is_empty() {
        return Ok((History::default().thin(report.id, points), false));
    }
    let Readings {
        rows: readings,
        cut,
    } = history_readings(conn, &[(window, lines)], budget)?
        .pop()
        .unwrap_or_default();
    let counterparts = Counterparts::read(conn, history_checks(lines, &readings))?;
    let history = History::new(&window.held, lines, readings, &counterparts);
    #[cfg(feature = "plus")]
    let history = {
        let line = (report.head_id, report.testbed_id);
        let rows = history_changepoint_rows(conn, &[(line, &window.held)], lines)?;
        history.with_changepoints(lines, line, &rows)
    };
    Ok((history.thin(report.id, points), cut))
}

/// The checks of the lines' readings, each under the threshold that its line follows.
pub(super) fn history_checks(
    lines: &[Line],
    readings: &[(usize, Reading)],
) -> impl Iterator<Item = (ThresholdId, ThresholdId)> {
    followed_and_checked(readings, |line| {
        Some(lines.get(line)?.check.as_ref()?.threshold_id)
    })
}

#[derive(Default)]
pub(super) struct History {
    points: Points,
    series: Vec<JsonConsoleSeries>,
    /// Each line's changepoints and the points their glyphs sit on, once read.
    #[cfg(feature = "plus")]
    steps: Vec<LineSteps>,
}

impl History {
    /// Each line follows its row's threshold, with the limits of that threshold's
    /// counterparts where it has none of its own.
    pub(super) fn new(
        window_reports: &[PointReport],
        lines: &[Line],
        readings: Vec<(usize, Reading)>,
        counterparts: &Counterparts,
    ) -> Self {
        let reports = window_reports
            .iter()
            .map(|report| (report.id, report))
            .collect::<HashMap<_, _>>();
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
            let (Some(point), Some(builder), Some(line)) = (
                points.index.get(&(report, iteration)).copied(),
                series.get_mut(position),
                lines.get(position),
            ) else {
                continue;
            };
            builder.value(point, value);
            let (Some(followed), Some(check)) = (&line.check, check) else {
                continue;
            };
            if check.threshold_id == followed.threshold_id {
                builder.limits(point, check.limits, check.alert);
            } else if counterparts.of(followed.threshold_id, check.threshold_id) {
                builder.counterpart_limits(point, check.limits);
            }
        }

        Self {
            points,
            series: series.into_iter().map(SeriesBuilder::build).collect(),
            #[cfg(feature = "plus")]
            steps: Vec::new(),
        }
    }

    /// The history with each line's active and dismissed changepoints, on the window's head and
    /// testbed under any spec, on a version the line has a point at, in version order.
    #[cfg(feature = "plus")]
    pub(super) fn with_changepoints(
        self,
        lines: &[Line],
        (head_id, testbed_id): (HeadId, TestbedId),
        rows: &[HistoryChangepointRow],
    ) -> Self {
        let versions = self.points.versions();
        let steps = lines
            .iter()
            .zip(&self.series)
            .map(|(line, series)| {
                let read = rows
                    .iter()
                    .filter(
                        |((row_head, row_testbed, row_variant, row_measure, row_metric), _)| {
                            *row_head == head_id
                                && *row_testbed == testbed_id
                                && *row_variant == line.variant.0
                                && *row_measure == line.measure.0
                                && *row_metric == line.metric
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
                LineSteps::new(&series.y, &versions, read)
            })
            .collect();
        Self { steps, ..self }
    }

    pub(super) fn thin(self, report_id: ReportId, points: usize) -> Thinned {
        thin(
            self.points,
            self.series,
            #[cfg(feature = "plus")]
            self.steps,
            report_id,
            points,
        )
    }
}

/// A changepoint's line, then what a history marks of it.
#[cfg(feature = "plus")]
pub(super) type HistoryChangepointRow = (
    (HeadId, TestbedId, VariantId, MeasureId, MetricName),
    (ChangepointUuid, VersionNumber, f64, f64, ChangepointState),
);

/// The active and dismissed changepoints on each window's head and testbed under any spec, on
/// the lines' variants and measures, on a version from the windows' first to their last, in
/// version order.
#[cfg(feature = "plus")]
pub(super) fn history_changepoint_rows(
    conn: &mut DbConnection,
    windows: &[((HeadId, TestbedId), &[PointReport])],
    lines: &[Line],
) -> diesel::QueryResult<Vec<HistoryChangepointRow>> {
    let numbers = windows
        .iter()
        .flat_map(|(_, reports)| reports.iter().map(|report| report.version.0));
    let (Some(first), Some(last)) = (numbers.clone().min(), numbers.max()) else {
        return Ok(Vec::new());
    };
    schema::changepoint::table
        .inner_join(
            schema::version::table.on(schema::version::id.eq(schema::changepoint::version_id)),
        )
        .filter(
            schema::changepoint::head_id
                .eq_any(unique(windows.iter().map(|((head_id, _), _)| *head_id))),
        )
        .filter(schema::changepoint::testbed_id.eq_any(unique(
            windows.iter().map(|((_, testbed_id), _)| *testbed_id),
        )))
        .filter(
            schema::changepoint::variant_id.eq_any(unique(lines.iter().map(|line| line.variant.0))),
        )
        .filter(
            schema::changepoint::measure_id.eq_any(unique(lines.iter().map(|line| line.measure.0))),
        )
        .filter(
            schema::changepoint::status
                .eq_any([ChangepointState::Active, ChangepointState::Dismissed]),
        )
        .filter(schema::version::number.between(VersionNumber(first), VersionNumber(last)))
        .order((schema::version::number, schema::changepoint::id))
        .select((
            (
                schema::changepoint::head_id,
                schema::changepoint::testbed_id,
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
        .load::<HistoryChangepointRow>(conn)
}

fn report_counts(lines: &[Line], alerts: JsonReportAlertsCounts) -> JsonConsoleReportCounts {
    JsonConsoleReportCounts {
        benchmarks: count(lines.iter().map(|line| line.benchmark.0)),
        variants: count(lines.iter().map(|line| line.variant.0)),
        measures: count(lines.iter().map(|line| line.measure.0)),
        metrics: count(lines.iter().map(|line| line.metric.clone())),
        iterations: lines
            .iter()
            .map(|line| line.iterations)
            .max()
            .unwrap_or_default(),
        alerts,
    }
}

fn count<T: Eq + Hash, I: Iterator<Item = T>>(items: I) -> u32 {
    to_u32(items.collect::<HashSet<_>>().len())
}

fn to_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use bencher_json::{ReportUuid, project::console::JsonConsoleWindow};
    use bencher_schema::{model::project::report::QueryReport, schema};
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
        connection::SimpleConnection as _,
    };

    #[cfg(feature = "plus")]
    use super::with_changepoint_models;
    use super::{
        Budget, Line, MAX_CONSOLE_HISTORY_REPORTS, ReportLines, Thinned, history_window,
        page_history,
    };
    use crate::test_db::Plotted;

    fn query_report(plotted: &mut Plotted, report: ReportUuid) -> QueryReport {
        schema::report::table
            .filter(schema::report::uuid.eq(report))
            .select(QueryReport::as_select())
            .first(&mut plotted.conn)
            .unwrap()
    }

    fn by_name(mut lines: Vec<Line>) -> Vec<Line> {
        lines.sort_by(Line::cmp_name);
        lines
    }

    /// The histories of the report's lines, in name order, and their window.
    fn histories(
        plotted: &mut Plotted,
        report: ReportUuid,
        budget: Budget,
    ) -> (Thinned, bool, JsonConsoleWindow) {
        let report = query_report(plotted, report);
        let conn = &mut plotted.conn;
        let lines = ReportLines::read(conn, report.id, Budget::REQUEST.rows).unwrap();
        let (window, json) = history_window(conn, &report, None, budget).unwrap();
        let (history, cut) =
            page_history(conn, &window, &by_name(lines.lines), &report, 256, budget).unwrap();
        (history, cut, json)
    }

    fn values(history: &Thinned) -> Vec<Vec<f64>> {
        history
            .series
            .iter()
            .map(|series| series.y.iter().copied().flatten().collect())
            .collect()
    }

    // Kills: a row limit that ends with whichever rows SQLite reads first, one that a busy line
    // spends whole, and one that leaves out the report's own points.
    #[test]
    fn histories_over_the_budget_leave_each_line_its_newest() {
        let mut plotted = Plotted::new();
        for seconds in 1..=8 {
            plotted.report(seconds, &[(1, 2)]);
        }
        let report = plotted.report(9, &[(1, 2), (2, 1)]);

        let budget = Budget {
            rows: 8,
            ..Budget::REQUEST
        };
        let (history, cut, json) = histories(&mut plotted, report, budget);
        assert_eq!(
            values(&history),
            vec![vec![6.001, 7.0, 7.001, 8.0, 8.001, 9.0, 9.001], vec![9.0]]
        );
        assert!(cut);
        assert!(!json.clamped);

        let (history, cut, _) = histories(&mut plotted, report, Budget::REQUEST);
        assert_eq!(values(&history)[0].len(), 18);
        assert!(!cut);
    }

    // Kills: rows that are of no line on the page left uncounted, which would end the read before
    // its lines without a sign.
    #[test]
    fn a_history_counts_the_rows_that_no_line_of_the_page_has() {
        let mut plotted = Plotted::new();
        let report = plotted.report(1, &[(1, 1)]);
        plotted
            .conn
            .batch_execute(
                "INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
                VALUES ('00000000-0000-4000-8000-000000000001', 1, 1, 'p50', 0.5),
                    ('00000000-0000-4000-8000-000000000002', 1, 1, 'p99', 0.99);",
            )
            .unwrap();
        let report = query_report(&mut plotted, report);
        let conn = &mut plotted.conn;
        let lines = ReportLines::read(conn, report.id, 3).unwrap().lines;
        let value = &by_name(lines)[2..];

        for rows in 1..=3 {
            let budget = Budget {
                rows,
                ..Budget::REQUEST
            };
            let (window, _) = history_window(conn, &report, None, budget).unwrap();
            let (history, cut) = page_history(conn, &window, value, &report, 256, budget).unwrap();
            assert_eq!((values(&history), cut), (vec![vec![1.0]], false), "{rows}");
        }
    }

    // Kills: a window walked to its start however many reports its testbed has, and one cut
    // without a sign.
    #[test]
    fn a_history_of_more_reports_than_the_budget_keeps_the_newest() {
        let mut plotted = Plotted::new();
        for seconds in 1..=5 {
            plotted.report(seconds, &[(1, 1)]);
        }
        let report = plotted.report(6, &[(1, 1)]);

        let budget = Budget {
            reports: 3,
            ..Budget::REQUEST
        };
        let (history, _, json) = histories(&mut plotted, report, budget);
        assert_eq!(values(&history), vec![vec![4.0, 5.0, 6.0]]);
        assert!(json.cut);
        assert!(!json.clamped, "the window holds fewer reports than its cap");
    }

    // Kills: a window that says its budget cut it when it already starts at the first of the reports
    // that a history holds, and one whose lines are read past these once they are over the budget,
    // which takes from the other lines.
    #[test]
    fn a_history_over_its_cap_reads_no_report_past_it() {
        const REPORTS: usize = MAX_CONSOLE_HISTORY_REPORTS + 44;
        let mut plotted = Plotted::new();
        for seconds in 1..REPORTS {
            plotted.report(i64::try_from(seconds).unwrap(), &[(1, 1)]);
        }
        let report = plotted.report(REPORTS.try_into().unwrap(), &[(1, 1), (2, 300)]);
        let report = query_report(&mut plotted, report);
        let conn = &mut plotted.conn;
        let lines = ReportLines::read(conn, report.id, Budget::REQUEST.rows).unwrap();

        let budget = Budget {
            reports: REPORTS - 1,
            ..Budget::REQUEST
        };
        let (_, json) = history_window(conn, &report, None, budget).unwrap();
        assert!(json.clamped);
        assert!(!json.cut);

        let budget = Budget {
            rows: 2 * (MAX_CONSOLE_HISTORY_REPORTS + 4),
            ..Budget::REQUEST
        };
        let (window, _) = history_window(conn, &report, None, budget).unwrap();
        let lines = by_name(lines.lines);
        let (history, cut) = page_history(conn, &window, &lines, &report, 1_000, budget).unwrap();
        assert_eq!(
            values(&history).iter().map(Vec::len).collect::<Vec<_>>(),
            [MAX_CONSOLE_HISTORY_REPORTS, MAX_CONSOLE_HISTORY_REPORTS + 8],
            "the second has what the first leaves of its half"
        );
        assert!(cut);
    }

    // Kills: a report read whole however many metrics it has, one cut to the first iterations or
    // without a sign, and a metric or its alerts counted with only some of its checks.
    #[test]
    fn a_report_over_the_budget_has_the_lines_of_its_last_iterations() {
        let mut plotted = Plotted::new();
        plotted.threshold();
        plotted.threshold();
        let report = plotted.report(1, &[(1, 3), (2, 2), (3, 1)]);
        plotted.alert();
        let id = query_report(&mut plotted, report).id;
        let conn = &mut plotted.conn;

        let ReportLines { lines, alerts, cut } = ReportLines::read(conn, id, 7).unwrap();
        assert_eq!(
            (alerts.total, alerts.active),
            (6, 6),
            "two on each of three"
        );
        let read = by_name(lines)
            .iter()
            .map(|line| (line.variant.2.to_string(), line.iteration.0))
            .collect::<Vec<_>>();
        assert_eq!(
            read,
            vec![
                (r#"{"size":1}"#.to_owned(), 2),
                (r#"{"size":2}"#.to_owned(), 1)
            ]
        );
        assert!(cut);

        let whole = ReportLines::read(conn, id, 12).unwrap();
        assert_eq!((whole.lines.len(), whole.alerts.total), (3, 12));
        assert!(!whole.cut);
    }

    // Kills: a report that looks at every threshold on its branch and testbed, or holds every
    // changepoint model, however many they are, to learn which watch its lines, and one that names
    // none within its budget.
    #[cfg(feature = "plus")]
    #[test]
    fn a_report_looks_at_a_limited_number_of_thresholds() {
        let mut plotted = Plotted::new();
        let report = plotted.report(1, &[(1, 1)]);
        for _ in 0..4 {
            plotted.watch(1);
        }
        let report = query_report(&mut plotted, report);
        let conn = &mut plotted.conn;

        let mut watched = |budget: Budget| {
            let lines = ReportLines::read(conn, report.id, budget.rows).unwrap();
            with_changepoint_models(conn, &report, lines.lines, budget)
                .unwrap()
                .iter()
                .map(|line| line.changepoint_model.is_some())
                .collect::<Vec<_>>()
        };
        let request = Budget::REQUEST;
        let thresholds = |thresholds| Budget {
            thresholds,
            ..request
        };
        assert_eq!(watched(thresholds(4)), [true]);
        assert_eq!(watched(thresholds(3)), [false]);
        // The filter of each of the 4 names 2 keys.
        let watchers = |watchers| Budget {
            watchers,
            ..request
        };
        assert_eq!(watched(watchers(12)), [true]);
        assert_eq!(watched(watchers(11)), [false]);
    }
}
