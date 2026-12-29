use std::{
    cmp::{Ordering, Reverse},
    collections::{HashMap, HashSet},
    hash::Hash,
    ops::Range,
    rc::Rc,
    str::FromStr,
    time::Duration,
};

use bencher_endpoint::{CorsResponse, Endpoint, Get, Patch, ResponseOk, TypedBody};
use bencher_json::{
    AlertUuid, BenchmarkName, Boundary, BranchName, BranchSlug, BranchUuid, CommitTitle, DateTime,
    DateTimeMillis, GitHash, HeadUuid, MeasureUuid, MetricName, ParameterSet, ProjectResourceId,
    ReportUuid, ResourceName, TestbedSlug, TestbedUuid, ThresholdUuid,
    project::{
        alert::{
            AlertStatus, JsonAlertsFilter, JsonUpdateAlerts, JsonUpdatedAlerts, MAX_UPDATE_ALERTS,
        },
        boundary::BoundaryLimit,
        console::{
            ConsoleAlertStatus, DEFAULT_CONSOLE_ALERTS_PER_PAGE, DEFAULT_CONSOLE_HISTORY_POINTS,
            JsonConsoleAlert, JsonConsoleAlertDetail, JsonConsoleAlertGroup, JsonConsoleAlertLine,
            JsonConsoleAlerts, JsonConsoleAlertsCounts, JsonConsoleAlertsQueryParams,
            JsonConsoleBranch, JsonConsoleReportLink, JsonConsoleTestbed, JsonConsoleWindow,
            MAX_CONSOLE_ALERTS_PER_PAGE, MAX_CONSOLE_HISTORY_REPORTS,
        },
        head::{JsonVersion, VersionNumber},
        report::Iteration,
    },
    urlencoded::from_urlencoded_list,
};
use bencher_rbac::project::Permission;
use bencher_schema::{
    actor_conn, auth_conn,
    context::{ApiContext, DbConnection},
    error::{ErrorCode, api_error, resource_conflict_err, resource_not_found_err, with_auth_hint},
    model::{
        project::{
            ProjectId, QueryProject,
            benchmark::BenchmarkId,
            branch::{BranchId, head::HeadId, version::VersionId},
            commit,
            measure::MeasureId,
            metric::MetricId,
            report::{QueryReport, ReportId},
            testbed::TestbedId,
            threshold::{
                ThresholdId,
                alert::{AlertId, UpdateAlert, archived_filter},
                model::ModelId,
            },
            variant::VariantId,
        },
        user::actor::{ApiActor, PubProjectBearerToken},
    },
    schema, write_conn,
};
use diesel::{
    BoolExpressionMethods as _, BoxableExpression, ExpressionMethods as _, JoinOnDsl as _,
    NullableExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableExpression,
    SelectableHelper as _,
    dsl::count_star,
    sql_types::{Bool, Integer},
    sqlite::Sqlite,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[cfg(feature = "plus")]
use super::report::history_changepoint_rows;
use super::{
    AlertRow, BenchmarkRow, Check, Counterparts, Limits, MEASURE_COLUMNS, MeasureRow, ModelRow,
    PointReport, Tables, VariantRow, alert_json, before, last_whole_second,
    perf::{BranchRow, LineDimensions, PointCheck, TestbedRow, Window, draw_line},
    readings::Readings,
    report::{
        CheckRow, History, HistoryWindow, Line, WindowTitleSource, history_checks, history_points,
        history_readings, line_json, report_window, window_length,
    },
    thresholds::readable_project,
};
use crate::{
    budget::{Budget, within},
    perf::DEFAULT_REPORT_HISTORY,
    search::{ReportWindow, Way, read_by_id, to_i64},
};

#[derive(Deserialize, JsonSchema)]
pub struct ProjConsoleAlertsParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/console/projects/{project}/alerts",
    unpublished = true,
}]
pub async fn proj_console_alerts_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjConsoleAlertsParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Patch.into()]))
}

/// List alerts for the console
///
/// A page of the alerts of a project, grouped by the report that raised them, newest report
/// first, each as the report draws the line it raised on, with its history over a window that
/// ends at the report.
/// The user must be signed in and allowed to view the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/console/projects/{project}/alerts",
    unpublished = true,
}]
pub async fn proj_console_alerts_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjConsoleAlertsParams>,
    query_params: Query<JsonConsoleAlertsQueryParams>,
) -> Result<ResponseOk<JsonConsoleAlerts>, HttpError> {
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
        &api_actor,
        path_params.into_inner(),
        query_params.into_inner(),
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::auth_response_ok(json))
}

async fn get_inner(
    context: &ApiContext,
    api_actor: &ApiActor,
    path_params: ProjConsoleAlertsParams,
    query_params: JsonConsoleAlertsQueryParams,
) -> Result<JsonConsoleAlerts, HttpError> {
    let query = AlertsQuery::new(query_params)?;
    let project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;
    // Only the public plot is served without a login, even for a public project.
    if !api_actor.is_auth() {
        return Err(project
            .auth_state(api_actor)
            .auth_error(&path_params.project, Permission::View));
    }
    let conn = actor_conn!(context, api_actor);

    // Before the counts, so an alert raised as they are read falls after it, never uncounted.
    let read_time = context.clock.now().into();
    list_alerts(conn, project.id, &query, read_time, Budget::REQUEST)
}

/// The page of the project's alerts that the request asks for.
fn list_alerts(
    conn: &mut DbConnection,
    project_id: ProjectId,
    query: &AlertsQuery,
    read_time: DateTimeMillis,
    budget: Budget,
) -> Result<JsonConsoleAlerts, HttpError> {
    let counts = counts(conn, project_id, query)?;
    let total = status_total(query.status, counts);
    if query.per_page == 0 || total == 0 {
        return Ok(alerts_json(
            total,
            counts,
            read_time,
            Page::default(),
            Vec::new(),
        ));
    }
    let keys = page_keys(conn, project_id, query)?;
    let Some(&first_alert) = keys.first() else {
        return Ok(alerts_json(
            total,
            counts,
            read_time,
            Page::default(),
            Vec::new(),
        ));
    };
    let report_ids = unique_ids(keys.iter().map(|(report_id, _)| *report_id));
    let totals = listed_totals(conn, project_id, query, &report_ids)?;
    let skipped = alerts_before(conn, project_id, query, first_alert)?;
    let shown = Shown::page(&report_ids, &totals, skipped, usize::from(query.per_page));
    let page = Page::read(conn, project_id, Raised::Listed(query), shown, budget)?;
    let histories = page
        .histories(conn, query.window, query.points, budget)
        .map_err(resource_not_found_err!(Metric, project_id))?;
    Ok(alerts_json(total, counts, read_time, page, histories))
}

/// A request read and checked before anything is read for it.
struct AlertsQuery {
    status: ConsoleAlertStatus,
    /// What the alerts were raised on and when, which Dismiss all selects by too.
    filter: JsonAlertsFilter,
    window: Duration,
    points: usize,
    /// The alerts before the page.
    offset: i64,
    per_page: u8,
}

impl AlertsQuery {
    fn new(query_params: JsonConsoleAlertsQueryParams) -> Result<Self, HttpError> {
        let JsonConsoleAlertsQueryParams {
            status,
            branches,
            testbeds,
            measures,
            thresholds,
            reports,
            start_time,
            end_time,
            window,
            points,
            page,
            offset,
            per_page,
        } = query_params;
        if let (Some(start_time), Some(end_time)) = (start_time, end_time)
            && i64::from(start_time) > i64::from(end_time)
        {
            return Err(api_error(
                ErrorCode::InvalidQuery,
                format!("The window starts ({start_time}) after it ends ({end_time})"),
            ));
        }
        let per_page = per_page.unwrap_or(DEFAULT_CONSOLE_ALERTS_PER_PAGE);
        if per_page > MAX_CONSOLE_ALERTS_PER_PAGE {
            return Err(api_error(
                ErrorCode::InvalidQuery,
                format!("A page is at most {MAX_CONSOLE_ALERTS_PER_PAGE} alerts, not {per_page}"),
            ));
        }
        let offset = match (page, offset) {
            (Some(page), Some(offset)) => {
                return Err(api_error(
                    ErrorCode::InvalidQuery,
                    format!("Ask for a page ({page}) or an offset ({offset}), not both"),
                ));
            },
            (None, Some(offset)) => i64::from(offset),
            (page, None) => {
                i64::from(page.unwrap_or(1).max(1) - 1).saturating_mul(i64::from(per_page))
            },
        };
        Ok(Self {
            status: status.unwrap_or_default(),
            filter: JsonAlertsFilter {
                status: None,
                branches: list("branches", branches.as_deref())?,
                testbeds: list("testbeds", testbeds.as_deref())?,
                measures: list("measures", measures.as_deref())?,
                thresholds: list("thresholds", thresholds.as_deref())?,
                reports: list("reports", reports.as_deref())?,
                start_time,
                end_time,
            },
            window: window_length(window)?.unwrap_or(DEFAULT_REPORT_HISTORY),
            points: history_points(points)?,
            offset,
            per_page,
        })
    }
}

/// An empty list filters nothing, as an empty list does in a Dismiss all filter.
fn list<T: FromStr>(field: &str, list: Option<&str>) -> Result<Vec<T>, HttpError> {
    match list {
        None | Some("") => Ok(Vec::new()),
        Some(list) => from_urlencoded_list(list)
            .map_err(|error| api_error(ErrorCode::InvalidQuery, format!("`{field}`: {error}"))),
    }
}

fn status_total(status: ConsoleAlertStatus, counts: JsonConsoleAlertsCounts) -> u32 {
    let JsonConsoleAlertsCounts {
        active,
        dismissed,
        silenced,
    } = counts;
    match status {
        ConsoleAlertStatus::Active => active,
        ConsoleAlertStatus::Dismissed => dismissed.saturating_add(silenced),
        ConsoleAlertStatus::All => active.saturating_add(dismissed).saturating_add(silenced),
    }
}

/// The alerts that match the filters, by status, read the way Dismiss all selects them.
fn counts(
    conn: &mut DbConnection,
    project_id: ProjectId,
    query: &AlertsQuery,
) -> Result<JsonConsoleAlertsCounts, HttpError> {
    let counts = schema::alert::table
        .filter(schema::alert::project_id.eq(project_id))
        .filter(matching(project_id, query.filter.clone())?)
        .group_by(schema::alert::status)
        .select((schema::alert::status, count_star()))
        .load::<(AlertStatus, i64)>(conn)
        .map_err(resource_not_found_err!(Alert, project_id))?;
    let mut json = JsonConsoleAlertsCounts {
        active: 0,
        dismissed: 0,
        silenced: 0,
    };
    for (status, count) in counts {
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        match status {
            AlertStatus::Active => json.active = count,
            AlertStatus::Dismissed => json.dismissed = count,
            AlertStatus::Silenced => json.silenced = count,
        }
    }
    Ok(json)
}

/// The report and alert at each position of the page, in list order.
fn page_keys(
    conn: &mut DbConnection,
    project_id: ProjectId,
    query: &AlertsQuery,
) -> Result<Vec<(ReportId, AlertId)>, HttpError> {
    schema::alert::table
        .filter(selected(project_id, query)?)
        // The alert identifier only places a page's edges inside a report; the report's own
        // order is drawn after.
        .order((
            schema::alert::created.desc(),
            schema::alert::report_id.desc(),
            schema::alert::id.asc(),
        ))
        .offset(query.offset)
        .limit(i64::from(query.per_page))
        .select((schema::alert::report_id, schema::alert::id))
        .load::<(ReportId, AlertId)>(conn)
        .map_err(resource_not_found_err!(Alert, project_id))
}

/// One alert that matches, with the report that raised it and the line it raised on.
type GroupRow = (
    (AlertId, DateTime),
    QueryReport,
    (VersionNumber, Option<GitHash>),
    (BranchId, BranchUuid, BranchName, BranchSlug, HeadUuid),
    (TestbedUuid, ResourceName, TestbedSlug),
    Iteration,
    BenchmarkRow,
    VariantRow,
    MeasureRow,
    (MetricId, MetricName, f64),
    (CheckRow, ThresholdUuid, ModelRow, AlertRow),
);

/// The alerts a page groups by report.
#[derive(Clone, Copy)]
enum Raised<'a> {
    /// Those that match the request.
    Listed(&'a AlertsQuery),
    /// Every one of a run's reports.
    Run,
}

/// How many of each report's alerts match the request, on every page.
fn listed_totals(
    conn: &mut DbConnection,
    project_id: ProjectId,
    query: &AlertsQuery,
    report_ids: &[ReportId],
) -> Result<HashMap<ReportId, usize>, HttpError> {
    let totals = schema::alert::table
        .filter(schema::alert::report_id.eq_any(report_ids))
        .filter(raised_alerts_with(project_id, query, ThresholdIndex::Skip)?)
        .group_by(schema::alert::report_id)
        .select((schema::alert::report_id, count_star()))
        .load::<(ReportId, i64)>(conn)
        .map_err(resource_not_found_err!(Alert, project_id))?;
    Ok(totals
        .into_iter()
        .map(|(report_id, count)| (report_id, usize::try_from(count).unwrap_or_default()))
        .collect())
}

/// How many of an alert's report's alerts match the request and were raised before it.
fn alerts_before(
    conn: &mut DbConnection,
    project_id: ProjectId,
    query: &AlertsQuery,
    (report_id, alert_id): (ReportId, AlertId),
) -> Result<usize, HttpError> {
    schema::alert::table
        .filter(schema::alert::report_id.eq(report_id))
        .filter(schema::alert::id.lt(alert_id))
        .filter(raised_alerts_with(project_id, query, ThresholdIndex::Skip)?)
        .count()
        .get_result::<i64>(conn)
        .map(|count| usize::try_from(count).unwrap_or_default())
        .map_err(resource_not_found_err!(Alert, project_id))
}

/// The alerts of one report that a page shows, by their places in the order the report draws them.
struct Shown {
    report_id: ReportId,
    /// The report's alerts that match, on every page.
    total: usize,
    places: Range<usize>,
}

impl Shown {
    /// A page of `per_page` alerts over the reports in order, from `skipped` alerts into the first.
    fn page(
        report_ids: &[ReportId],
        totals: &HashMap<ReportId, usize>,
        skipped: usize,
        per_page: usize,
    ) -> Vec<Self> {
        let mut start = skipped;
        let mut remaining = per_page;
        let mut page = Vec::new();
        for report_id in report_ids {
            if remaining == 0 {
                break;
            }
            let total = totals.get(report_id).copied().unwrap_or_default();
            let places = start.min(total)..start.saturating_add(remaining).min(total);
            start = 0;
            remaining -= places.len();
            if !places.is_empty() {
                page.push(Self {
                    report_id: *report_id,
                    total,
                    places,
                });
            }
        }
        page
    }

    fn whole(&self) -> bool {
        self.places.len() == self.total
    }
}

/// The alerts that a page shows. A report shown whole needs no order until its alerts are read,
/// and one shown in part is ordered by the names of its lines alone, or, when it has more than
/// `ordered` alerts, in the order it raised them.
fn shown_alerts(
    conn: &mut DbConnection,
    project_id: ProjectId,
    raised: Raised<'_>,
    page: &[Shown],
    ordered: usize,
) -> Result<Vec<AlertId>, HttpError> {
    let whole = page
        .iter()
        .filter(|shown| shown.whole())
        .map(|shown| shown.report_id)
        .collect::<Vec<_>>();
    let mut alert_ids = schema::alert::table
        .filter(schema::alert::report_id.eq_any(whole))
        .filter(raised.of(project_id)?)
        .select(schema::alert::id)
        .load::<AlertId>(conn)
        .map_err(resource_not_found_err!(Alert, project_id))?;
    for shown in page.iter().filter(|shown| !shown.whole()) {
        alert_ids.extend(if shown.total > ordered {
            alerts_as_raised(conn, project_id, raised, shown)?
        } else {
            alerts_by_name(conn, project_id, raised, shown)?
        });
    }
    Ok(alert_ids)
}

fn alerts_as_raised(
    conn: &mut DbConnection,
    project_id: ProjectId,
    raised: Raised<'_>,
    Shown {
        report_id, places, ..
    }: &Shown,
) -> Result<Vec<AlertId>, HttpError> {
    schema::alert::table
        .filter(schema::alert::report_id.eq(report_id))
        .filter(raised.of(project_id)?)
        .order(schema::alert::id)
        .offset(to_i64(places.start))
        .limit(to_i64(places.len()))
        .select(schema::alert::id)
        .load::<AlertId>(conn)
        .map_err(resource_not_found_err!(Alert, project_id))
}

fn alerts_by_name(
    conn: &mut DbConnection,
    project_id: ProjectId,
    raised: Raised<'_>,
    Shown {
        report_id, places, ..
    }: &Shown,
) -> Result<Vec<AlertId>, HttpError> {
    let lines = schema::alert::table
        .inner_join(schema::boundary::table.on(schema::boundary::id.eq(schema::alert::boundary_id)))
        .inner_join(schema::metric::table.on(schema::metric::id.eq(schema::boundary::metric_id)))
        .inner_join(
            schema::report_benchmark::table
                .on(schema::report_benchmark::id.eq(schema::metric::report_benchmark_id)),
        )
        .filter(schema::alert::report_id.eq(report_id))
        .filter(raised.of(project_id)?)
        .select((
            schema::alert::id,
            schema::report_benchmark::benchmark_id,
            schema::report_benchmark::variant_id,
            schema::metric::measure_id,
            schema::metric::name,
        ))
        .load::<AlertLine>(conn)
        .map_err(resource_not_found_err!(Alert, project_id))?;
    let places = places.clone();
    LineNames::read(conn, &lines)
        .map(|names| names.sorted(lines))
        .map(|alert_ids| alert_ids.get(places).unwrap_or_default().to_vec())
        .map_err(resource_not_found_err!(Benchmark, project_id))
}

/// An alert and the line it raised on.
type AlertLine = (AlertId, BenchmarkId, VariantId, MeasureId, MetricName);

/// The place of each dimension of some lines in the order of [`Line::cmp_name`].
struct LineNames {
    benchmarks: HashMap<BenchmarkId, usize>,
    variants: HashMap<VariantId, usize>,
    measures: HashMap<MeasureId, usize>,
}

impl LineNames {
    fn read(conn: &mut DbConnection, lines: &[AlertLine]) -> diesel::QueryResult<Self> {
        let ids = lines.iter().map(|(_, id, ..)| *id).collect();
        let benchmarks: Vec<_> = read_by_id(ids, |ids| {
            schema::benchmark::table
                .filter(schema::benchmark::id.eq_any(ids))
                .select((schema::benchmark::name, schema::benchmark::id))
                .load::<(BenchmarkName, BenchmarkId)>(conn)
        })?;
        let ids = lines.iter().map(|(_, _, id, ..)| *id).collect();
        let variants: Vec<_> = read_by_id(ids, |ids| {
            schema::variant::table
                .filter(schema::variant::id.eq_any(ids))
                .select((schema::variant::parameters, schema::variant::id))
                .load::<(ParameterSet, VariantId)>(conn)
        })?;
        let ids = lines.iter().map(|(_, _, _, id, _)| *id).collect();
        let measures: Vec<_> = read_by_id(ids, |ids| {
            schema::measure::table
                .filter(schema::measure::id.eq_any(ids))
                .select((schema::measure::name, schema::measure::id))
                .load::<(ResourceName, MeasureId)>(conn)
        })?;
        Ok(Self {
            benchmarks: places(benchmarks, |a, b| a.as_ref().cmp(b.as_ref())),
            variants: places(variants, Ord::cmp),
            measures: places(measures, |a, b| a.as_ref().cmp(b.as_ref())),
        })
    }

    /// The alerts by their lines' names, and those of one line in the order they were raised.
    fn sorted(&self, mut lines: Vec<AlertLine>) -> Vec<AlertId> {
        lines.sort_by_cached_key(|(alert, benchmark, variant, measure, metric)| {
            (
                self.benchmarks.get(benchmark).copied(),
                self.variants.get(variant).copied(),
                self.measures.get(measure).copied(),
                AsRef::<str>::as_ref(metric).to_owned(),
                *alert,
            )
        });
        lines.into_iter().map(|(alert, ..)| alert).collect()
    }
}

/// Each row identifier's place in the order of what it names, ties broken by the identifier.
fn places<T, I, F>(mut named: Vec<(T, I)>, compare: F) -> HashMap<I, usize>
where
    I: Copy + Ord + Hash,
    F: Fn(&T, &T) -> Ordering,
{
    named.sort_by(|(a, a_id), (b, b_id)| compare(a, b).then_with(|| a_id.cmp(b_id)));
    named
        .into_iter()
        .enumerate()
        .map(|(place, (_, id))| (id, place))
        .collect()
}

impl Raised<'_> {
    /// Those of the alerts of the page's reports, which are the project's.
    fn of<QS: 'static>(self, project_id: ProjectId) -> Result<Selected<QS>, HttpError>
    where
        schema::alert::project_id: SelectableExpression<QS>,
        schema::alert::report_id: SelectableExpression<QS>,
        schema::alert::threshold_id: SelectableExpression<QS>,
        schema::alert::status: SelectableExpression<QS>,
        schema::alert::created: SelectableExpression<QS>,
    {
        match self {
            // Reading from the reports spares a walk over the project's alerts by status.
            Self::Listed(query) => raised_alerts_with(project_id, query, ThresholdIndex::Skip),
            Self::Run => Ok(Box::new((schema::alert::project_id + 0).eq(project_id))),
        }
    }
}

/// The alerts with these identifiers, each with its report and line.
fn group_rows(
    conn: &mut DbConnection,
    project_id: ProjectId,
    alert_ids: &[AlertId],
) -> Result<Vec<GroupRow>, HttpError> {
    schema::alert::table
        .inner_join(schema::boundary::table.on(schema::boundary::id.eq(schema::alert::boundary_id)))
        .inner_join(schema::metric::table.on(schema::metric::id.eq(schema::boundary::metric_id)))
        .inner_join(
            schema::report_benchmark::table
                .on(schema::report_benchmark::id.eq(schema::metric::report_benchmark_id)),
        )
        .inner_join(
            schema::report::table.on(schema::report::id.eq(schema::report_benchmark::report_id)),
        )
        .inner_join(schema::version::table.on(schema::version::id.eq(schema::report::version_id)))
        .inner_join(schema::head::table.on(schema::head::id.eq(schema::report::head_id)))
        .inner_join(schema::branch::table.on(schema::branch::id.eq(schema::head::branch_id)))
        .inner_join(schema::testbed::table.on(schema::testbed::id.eq(schema::report::testbed_id)))
        .inner_join(
            schema::benchmark::table
                .on(schema::benchmark::id.eq(schema::report_benchmark::benchmark_id)),
        )
        .inner_join(
            schema::variant::table.on(schema::variant::id.eq(schema::report_benchmark::variant_id)),
        )
        .inner_join(schema::measure::table.on(schema::measure::id.eq(schema::metric::measure_id)))
        .inner_join(
            schema::threshold::table.on(schema::threshold::id.eq(schema::boundary::threshold_id)),
        )
        .inner_join(schema::model::table.on(schema::model::id.eq(schema::boundary::model_id)))
        .select((
            (schema::alert::id, schema::alert::modified),
            QueryReport::as_select(),
            (schema::version::number, schema::version::hash),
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
                ),
            ),
        ))
        .filter(schema::alert::id.eq_any(alert_ids))
        .load::<GroupRow>(conn)
        .map_err(resource_not_found_err!(Alert, project_id))
}

/// How many alerts of each status each of the run's reports raised, those the runs list shows.
fn run_totals(
    conn: &mut DbConnection,
    version_id: VersionId,
) -> diesel::QueryResult<Vec<(ReportId, AlertStatus, i64)>> {
    schema::alert::table
        .inner_join(schema::report::table.on(schema::report::id.eq(schema::alert::report_id)))
        .inner_join(schema::head::table.on(schema::head::id.eq(schema::report::head_id)))
        .inner_join(schema::branch::table.on(schema::branch::id.eq(schema::head::branch_id)))
        .inner_join(schema::testbed::table.on(schema::testbed::id.eq(schema::report::testbed_id)))
        .filter(schema::report::version_id.eq(version_id))
        .filter(schema::branch::archived.is_null())
        .filter(schema::testbed::archived.is_null())
        .group_by((schema::alert::report_id, schema::alert::status))
        .select((
            schema::alert::report_id,
            schema::alert::status,
            count_star(),
        ))
        .load(conn)
}

type Selected<QS> = Box<dyn BoxableExpression<QS, Sqlite, SqlType = Bool>>;

/// The alerts the request lists, by the rules of [`matching`].
fn selected<QS: 'static>(
    project_id: ProjectId,
    query: &AlertsQuery,
) -> Result<Selected<QS>, HttpError>
where
    schema::alert::project_id: SelectableExpression<QS>,
    schema::alert::report_id: SelectableExpression<QS>,
    schema::alert::threshold_id: SelectableExpression<QS>,
    schema::alert::status: SelectableExpression<QS>,
    schema::alert::created: SelectableExpression<QS>,
{
    Ok(Box::new(
        schema::alert::project_id
            .eq(project_id)
            .and(raised_alerts::<QS>(project_id, query)?),
    ))
}

/// The alerts the request lists among alerts already known to be the project's.
fn raised_alerts<QS: 'static>(
    project_id: ProjectId,
    query: &AlertsQuery,
) -> Result<Selected<QS>, HttpError>
where
    schema::alert::report_id: SelectableExpression<QS>,
    schema::alert::threshold_id: SelectableExpression<QS>,
    schema::alert::status: SelectableExpression<QS>,
    schema::alert::created: SelectableExpression<QS>,
{
    raised_alerts_with(project_id, query, ThresholdIndex::Use)
}

fn raised_alerts_with<QS: 'static>(
    project_id: ProjectId,
    query: &AlertsQuery,
    index: ThresholdIndex,
) -> Result<Selected<QS>, HttpError>
where
    schema::alert::report_id: SelectableExpression<QS>,
    schema::alert::threshold_id: SelectableExpression<QS>,
    schema::alert::status: SelectableExpression<QS>,
    schema::alert::created: SelectableExpression<QS>,
{
    let JsonAlertsFilter {
        status: _,
        branches,
        testbeds,
        measures,
        thresholds,
        reports,
        start_time,
        end_time,
    } = query.filter.clone();
    let mut selected =
        raised_on_with::<QS>(project_id, branches, testbeds, measures, thresholds, index)?;
    match query.status {
        ConsoleAlertStatus::Active => {
            selected = Box::new(selected.and(schema::alert::status.eq(AlertStatus::Active)));
        },
        ConsoleAlertStatus::Dismissed => {
            selected = Box::new(selected.and(schema::alert::status.ne(AlertStatus::Active)));
        },
        ConsoleAlertStatus::All => {},
    }
    if !reports.is_empty() {
        selected = Box::new(selected.and(schema::alert::report_id.eq_any(listed_reports(reports))));
    }
    if let Some(start_time) = start_time {
        selected = Box::new(selected.and(schema::alert::created.ge(DateTime::from(start_time))));
    }
    if let Some(end_time) = end_time {
        selected = Box::new(selected.and(schema::alert::created.le(last_whole_second(end_time))));
    }
    Ok(selected)
}

/// Whether SQLite may reach alerts through their threshold, which a page of reports skips: at
/// 64 reports it would otherwise read every alert of the project.
#[derive(Clone, Copy)]
enum ThresholdIndex {
    Use,
    Skip,
}

/// The alerts on a page, grouped by report in list order, and the lines they raised on.
#[derive(Default)]
struct Page {
    groups: Vec<PageGroup>,
    /// Every alert's line, a group's alerts together in its `alerts` range.
    lines: Vec<Line>,
}

struct PageGroup {
    report: QueryReport,
    version: JsonVersion,
    branch: (BranchId, BranchUuid, BranchName, BranchSlug, HeadUuid),
    testbed: (TestbedUuid, ResourceName, TestbedSlug),
    /// The report's alerts that match, on every page.
    total: usize,
    alerts: Range<usize>,
    modified: Vec<DateTime>,
}

/// A group's history window and its alerts' histories in it.
struct GroupHistory {
    window: JsonConsoleWindow,
    thinned: super::Thinned,
}

struct GroupAlert {
    id: AlertId,
    modified: DateTime,
    line: Line,
}

impl Page {
    /// The alerts shown, grouped by report in the page's order, each report's in the order it draws
    /// them.
    fn read(
        conn: &mut DbConnection,
        project_id: ProjectId,
        raised: Raised<'_>,
        page: Vec<Shown>,
        budget: Budget,
    ) -> Result<Self, HttpError> {
        let alert_ids = shown_alerts(conn, project_id, raised, &page, budget.alerts)?;
        let rows = group_rows(conn, project_id, &alert_ids)?;
        Ok(Self::new(rows, page))
    }

    fn new(rows: Vec<GroupRow>, page: Vec<Shown>) -> Self {
        let mut by_report: HashMap<ReportId, (PageGroup, Vec<GroupAlert>)> = HashMap::new();
        for (
            (id, modified),
            report,
            (number, hash),
            branch,
            testbed,
            iteration,
            benchmark,
            variant,
            measure,
            (_, metric, value),
            (boundary, threshold_uuid, model, alert),
        ) in rows
        {
            let (threshold_id, baseline, lower_limit, upper_limit) = boundary;
            let check = Check {
                threshold_id,
                threshold_uuid,
                model,
                limits: Limits {
                    baseline,
                    lower_limit,
                    upper_limit,
                },
                alert: alert_json(Some(alert)),
            };
            let line = Line::new(
                Rc::new(benchmark),
                Rc::new(variant),
                Rc::new(measure),
                metric,
                iteration,
                value,
                Some(check),
            );
            by_report
                .entry(report.id)
                .or_insert_with(|| {
                    (
                        PageGroup {
                            report,
                            version: JsonVersion { number, hash },
                            branch,
                            testbed,
                            total: 0,
                            alerts: 0..0,
                            modified: Vec::new(),
                        },
                        Vec::new(),
                    )
                })
                .1
                .push(GroupAlert { id, modified, line });
        }

        let mut read = Self::default();
        for Shown {
            report_id, total, ..
        } in page
        {
            let Some((mut group, mut alerts)) = by_report.remove(&report_id) else {
                continue;
            };
            alerts.sort_by(|a, b| a.line.cmp_name(&b.line).then_with(|| a.id.cmp(&b.id)));
            let start = read.lines.len();
            for alert in alerts {
                group.modified.push(alert.modified);
                read.lines.push(alert.line);
            }
            group.total = total;
            group.alerts = start..read.lines.len();
            read.groups.push(group);
        }
        read
    }

    /// Each group's history over the window that ends at its report, read for every group at
    /// once and thinned as a report's rows are.
    fn histories(
        &self,
        conn: &mut DbConnection,
        window: Duration,
        points: usize,
        budget: Budget,
    ) -> diesel::QueryResult<Vec<GroupHistory>> {
        let windows = group_windows(conn, &self.groups, window, budget)?;
        let reads = self
            .groups
            .iter()
            .zip(&windows)
            .map(|(group, (window, _))| {
                (
                    window,
                    self.lines.get(group.alerts.clone()).unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>();
        let readings = history_readings(conn, &reads, budget)?;
        let counterparts = Counterparts::read(
            conn,
            reads
                .iter()
                .zip(&readings)
                .flat_map(|((_, lines), readings)| history_checks(lines, &readings.rows)),
        )?;
        #[cfg(feature = "plus")]
        let changepoint_rows = history_changepoint_rows(
            conn,
            &self
                .groups
                .iter()
                .zip(&windows)
                .map(|(group, (window, _))| {
                    (
                        (group.report.head_id, group.report.testbed_id),
                        window.held.as_slice(),
                    )
                })
                .collect::<Vec<_>>(),
            &self.lines,
        )?;

        Ok(self
            .groups
            .iter()
            .zip(&windows)
            .zip(readings)
            .map(|((group, (window, json)), readings)| {
                let lines = self.lines.get(group.alerts.clone()).unwrap_or_default();
                let Readings { rows, cut } = readings;
                let history = History::new(&window.held, lines, rows, &counterparts);
                #[cfg(feature = "plus")]
                let history = history.with_changepoints(
                    lines,
                    (group.report.head_id, group.report.testbed_id),
                    &changepoint_rows,
                );
                GroupHistory {
                    window: JsonConsoleWindow {
                        cut: json.cut || cut,
                        ..*json
                    },
                    thinned: history.thin(group.report.id, points),
                }
            })
            .collect())
    }
}

/// When a report's history starts: its window before the report's start.
fn window_start(report: &QueryReport, window: Duration) -> DateTime {
    before(report.start_time, window).unwrap_or(report.start_time)
}

/// A report that a window reaches, under the head it was read for.
struct WindowReport {
    head_id: HeadId,
    testbed_id: TestbedId,
    report: PointReport,
}

/// Every group's window as its report page reads it.
fn group_windows(
    conn: &mut DbConnection,
    groups: &[PageGroup],
    window: Duration,
    budget: Budget,
) -> diesel::QueryResult<Vec<(HistoryWindow, JsonConsoleWindow)>> {
    let reports = within(budget.reports, groups, |group, reports| {
        report_window(&group.report, window_start(&group.report, window)).walked(conn, reports)
    })?;
    let reports = reports
        .into_iter()
        .map(|part| part.read)
        .collect::<Vec<_>>();
    let mut held = window_reports(conn, groups, &reports)?;
    // Newest first, as a report page reads them.
    held.sort_unstable_by_key(|WindowReport { report, .. }| {
        Reverse((report.end_time.timestamp(), report.id))
    });
    Ok(groups
        .iter()
        .zip(reports)
        .map(|(group, reports)| {
            let newest = held
                .iter()
                .filter(|held| {
                    let PointReport {
                        id,
                        start_time,
                        end_time,
                        ..
                    } = held.report;
                    held.head_id == group.report.head_id
                        && reports.takes(held.testbed_id, id, (start_time, end_time))
                })
                .map(|held| held.report.clone())
                .take(MAX_CONSOLE_HISTORY_REPORTS + 1)
                .collect();
            let start_time = window_start(&group.report, window);
            HistoryWindow::new(&group.report, start_time, reports, newest)
        })
        .collect())
}

/// The reports of every group's window, in one read: each group's as its report page reads
/// them, which stops one report past what a history holds.
fn window_reports(
    conn: &mut DbConnection,
    groups: &[PageGroup],
    windows: &[ReportWindow],
) -> diesel::QueryResult<Vec<WindowReport>> {
    let mut reaches: Option<Selected<WindowTitleSource>> = None;
    for (group, reports) in groups.iter().zip(windows) {
        let window = schema::report::table
            .inner_join(
                schema::head_version::table
                    .on(schema::head_version::version_id.eq(schema::report::version_id)),
            )
            .inner_join(
                schema::version::table.on(schema::version::id.eq(schema::report::version_id)),
            )
            .filter(schema::head_version::head_id.eq(group.report.head_id))
            .filter(reports.holds(Way::Newest))
            .order((schema::report::end_time.desc(), schema::report::id.desc()))
            .limit(to_i64(MAX_CONSOLE_HISTORY_REPORTS + 1))
            .select(schema::report::id)
            .into_boxed();
        // The window's report ids, not the head, are what SQLite should read the reports by.
        let reach: Selected<WindowTitleSource> = Box::new(
            (schema::head_version::head_id + 0)
                .eq(group.report.head_id)
                .and(schema::report::id.eq_any(window)),
        );
        reaches = Some(match reaches {
            Some(reaches) => Box::new(reaches.or(reach)),
            None => reach,
        });
    }
    let Some(reaches) = reaches else {
        return Ok(Vec::new());
    };
    Ok(schema::report::table
        .inner_join(
            schema::head_version::table
                .on(schema::head_version::version_id.eq(schema::report::version_id)),
        )
        .inner_join(schema::version::table.on(schema::version::id.eq(schema::report::version_id)))
        .left_join(schema::commit::table.on(commit::of_version()))
        .filter(reaches)
        .select((
            schema::head_version::head_id,
            schema::report::testbed_id,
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
            HeadId,
            TestbedId,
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
            |(
                head_id,
                testbed_id,
                id,
                uuid,
                start_time,
                end_time,
                created,
                version,
                hash,
                title,
            )| {
                WindowReport {
                    head_id,
                    testbed_id,
                    report: PointReport {
                        id,
                        uuid,
                        start_time,
                        end_time,
                        created,
                        version,
                        hash,
                        title,
                    },
                }
            },
        )
        .collect())
}

fn alerts_json(
    total: u32,
    counts: JsonConsoleAlertsCounts,
    read_time: DateTimeMillis,
    page: Page,
    histories: Vec<GroupHistory>,
) -> JsonConsoleAlerts {
    let Page { groups, lines } = page;
    let mut lines = lines.into_iter();
    let mut tables = Tables::default();
    let mut dimensions = Dimensions::default();
    let mut reports = Vec::new();
    let mut report_index: HashMap<ReportUuid, u32> = HashMap::new();
    let groups = groups
        .into_iter()
        .zip(histories)
        .map(|(group, history)| {
            let PageGroup {
                report,
                version,
                branch,
                testbed,
                total,
                alerts: _,
                modified,
            } = group;
            let GroupHistory {
                window,
                mut thinned,
            } = history;
            // The groups share one table of reports, since nearby reports' windows overlap.
            let shared = thinned
                .reports
                .iter()
                .map(|point_report| {
                    *report_index.entry(point_report.uuid).or_insert_with(|| {
                        reports.push(point_report.clone());
                        to_u32(reports.len() - 1)
                    })
                })
                .collect::<Vec<_>>();
            for report in &mut thinned.points.report {
                *report = shared.get(*report as usize).copied().unwrap_or(*report);
            }
            let mut series = thinned.series.into_iter();
            #[cfg(feature = "plus")]
            let mut changepoints = thinned.changepoints.into_iter();
            let alerts = modified
                .into_iter()
                .filter_map(|modified| {
                    let line = lines.next()?;
                    let history = series.next().unwrap_or_default();
                    Some(JsonConsoleAlertLine {
                        line: line_json(
                            &mut tables,
                            line,
                            history,
                            #[cfg(feature = "plus")]
                            changepoints.next().unwrap_or_default(),
                        ),
                        modified: modified.into(),
                    })
                })
                .collect();
            JsonConsoleAlertGroup {
                uuid: report.uuid,
                order: None,
                branch: dimensions.branch(branch, report.head_id),
                testbed: dimensions.testbed(testbed, report.testbed_id),
                version,
                start_time: report.start_time.into(),
                end_time: report.end_time.into(),
                created: report.created.into(),
                adapter: report.adapter.normalize(),
                total: to_u32(total),
                window,
                points: thinned.points,
                alerts,
            }
        })
        .collect();
    let Tables {
        benchmarks,
        variants,
        measures,
        models,
        ..
    } = tables;
    JsonConsoleAlerts {
        total,
        counts,
        read_time,
        groups,
        reports,
        branches: dimensions.branches,
        testbeds: dimensions.testbeds,
        benchmarks,
        variants,
        measures,
        models,
    }
}

/// A run's alerts as the list draws them: grouped by report in the run's order, a page of them
/// at most, and every one counted. `reports` are the run's reports in start order.
pub(super) fn run_alerts(
    conn: &mut DbConnection,
    project_id: ProjectId,
    read_time: DateTimeMillis,
    version_id: VersionId,
    reports: &[(ReportId, ReportUuid)],
) -> Result<JsonConsoleAlerts, HttpError> {
    let raised =
        run_totals(conn, version_id).map_err(resource_not_found_err!(Alert, project_id))?;
    let mut counts = JsonConsoleAlertsCounts {
        active: 0,
        dismissed: 0,
        silenced: 0,
    };
    let mut totals: HashMap<ReportId, usize> = HashMap::new();
    for (report_id, status, count) in raised {
        let count = usize::try_from(count).unwrap_or_default();
        *totals.entry(report_id).or_default() += count;
        let counted = match status {
            AlertStatus::Active => &mut counts.active,
            AlertStatus::Dismissed => &mut counts.dismissed,
            AlertStatus::Silenced => &mut counts.silenced,
        };
        *counted = counted.saturating_add(to_u32(count));
    }
    let total = to_u32(totals.values().sum());
    let report_ids = reports.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let shown = Shown::page(
        &report_ids,
        &totals,
        0,
        usize::from(MAX_CONSOLE_ALERTS_PER_PAGE),
    );
    let budget = Budget::REQUEST;
    let page = Page::read(conn, project_id, Raised::Run, shown, budget)?;
    let histories = page
        .histories(
            conn,
            DEFAULT_REPORT_HISTORY,
            usize::from(DEFAULT_CONSOLE_HISTORY_POINTS),
            budget,
        )
        .map_err(resource_not_found_err!(Metric, project_id))?;
    let mut json = alerts_json(total, counts, read_time, page, histories);
    let orders = reports
        .iter()
        .enumerate()
        .map(|(index, (_, uuid))| (*uuid, to_u32(index + 1)))
        .collect::<HashMap<_, _>>();
    for group in &mut json.groups {
        group.order = orders.get(&group.uuid).copied();
    }
    Ok(json)
}

/// The branches, each under the head its reports ran on, and testbeds of a page, each once.
#[derive(Default)]
struct Dimensions {
    branches: Vec<JsonConsoleBranch>,
    branch_index: HashMap<(BranchId, HeadId), u32>,
    testbeds: Vec<JsonConsoleTestbed>,
    testbed_index: HashMap<TestbedId, u32>,
}

impl Dimensions {
    fn branch(
        &mut self,
        (id, uuid, name, slug, head): (BranchId, BranchUuid, BranchName, BranchSlug, HeadUuid),
        head_id: HeadId,
    ) -> u32 {
        *self.branch_index.entry((id, head_id)).or_insert_with(|| {
            self.branches.push(JsonConsoleBranch {
                uuid,
                name,
                slug,
                head,
            });
            to_u32(self.branches.len() - 1)
        })
    }

    fn testbed(
        &mut self,
        (uuid, name, slug): (TestbedUuid, ResourceName, TestbedSlug),
        id: TestbedId,
    ) -> u32 {
        *self.testbed_index.entry(id).or_insert_with(|| {
            self.testbeds.push(JsonConsoleTestbed {
                uuid,
                name,
                slug,
                #[cfg(feature = "plus")]
                spec: None,
            });
            to_u32(self.testbeds.len() - 1)
        })
    }
}

fn unique_ids<I: Iterator<Item = ReportId>>(ids: I) -> Vec<ReportId> {
    let mut seen = HashSet::new();
    ids.filter(|id| seen.insert(*id)).collect()
}

fn to_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjConsoleAlertParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for an alert.
    pub alert: AlertUuid,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/console/projects/{project}/alerts/{alert}",
    unpublished = true,
}]
pub async fn proj_console_alert_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjConsoleAlertParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// View an alert for the console
///
/// An alert of a project with the report that raised it and the line it raised on, drawn over
/// the four weeks that end at the report with the limits of the threshold that raised it, and
/// of its counterparts where it has none.
/// The user must be signed in and allowed to view the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/console/projects/{project}/alerts/{alert}",
    unpublished = true,
}]
pub async fn proj_console_alert_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjConsoleAlertParams>,
) -> Result<ResponseOk<JsonConsoleAlertDetail>, HttpError> {
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = get_one_inner(rqctx.context(), &api_actor, path_params.into_inner())
        .await
        .map_err(with_auth_hint)?;
    Ok(Get::auth_response_ok(json))
}

async fn get_one_inner(
    context: &ApiContext,
    api_actor: &ApiActor,
    path_params: ProjConsoleAlertParams,
) -> Result<JsonConsoleAlertDetail, HttpError> {
    actor_conn!(context, api_actor, |conn| {
        let project = readable_project(conn, context, &path_params.project, api_actor)?;
        let (
            (uuid, limit, status, created, modified),
            report,
            hash,
            (branch, head),
            testbed,
            benchmark,
            variant,
            measure,
            (metric, value),
            (threshold_id, model_id, baseline, lower_limit, lower_level, upper_limit, upper_level),
        ) = detail_row(conn, &project, path_params.alert)?;

        let limits = Limits {
            baseline,
            lower_limit,
            upper_limit,
        };
        let followed = PointCheck {
            threshold_id,
            model_id,
            limits,
            alert: Some(JsonConsoleAlert {
                uuid,
                limit,
                status,
            }),
        };
        let start_time = window_start(&report, DEFAULT_REPORT_HISTORY);
        let window = JsonConsoleWindow {
            start_time: start_time.into(),
            end_time: report.end_time.into(),
            clamped: false,
            cut: false,
        };
        let line = LineDimensions {
            branch,
            head_id: report.head_id,
            head,
            testbed,
            benchmark,
            variant,
            measure,
            metric,
        };
        let perf = draw_line(
            conn,
            &project,
            line,
            followed,
            Window::new(start_time, report.end_time),
            report.id,
            window,
        )?;

        let QueryReport {
            uuid: report_uuid,
            adapter,
            start_time: report_start,
            ..
        } = report;
        Ok(JsonConsoleAlertDetail {
            uuid,
            limit,
            status,
            created: created.into(),
            modified: modified.into(),
            report: JsonConsoleReportLink {
                uuid: report_uuid,
                start_time: report_start.into(),
                hash,
                adapter: adapter.normalize(),
            },
            value,
            baseline,
            lower_limit,
            lower_level,
            upper_limit,
            upper_level,
            perf,
        })
    })
}

/// An alert with the report that raised it, the line it raised on, and the boundary it
/// crossed.
type DetailRow = (
    (AlertUuid, BoundaryLimit, AlertStatus, DateTime, DateTime),
    QueryReport,
    Option<GitHash>,
    (BranchRow, HeadUuid),
    TestbedRow,
    BenchmarkRow,
    VariantRow,
    MeasureRow,
    (MetricName, f64),
    (
        ThresholdId,
        ModelId,
        Option<f64>,
        Option<f64>,
        Option<Boundary>,
        Option<f64>,
        Option<Boundary>,
    ),
);

fn detail_row(
    conn: &mut DbConnection,
    project: &QueryProject,
    alert: AlertUuid,
) -> Result<DetailRow, HttpError> {
    schema::alert::table
        .inner_join(schema::boundary::table.on(schema::boundary::id.eq(schema::alert::boundary_id)))
        .inner_join(schema::metric::table.on(schema::metric::id.eq(schema::boundary::metric_id)))
        .inner_join(
            schema::report_benchmark::table
                .on(schema::report_benchmark::id.eq(schema::metric::report_benchmark_id)),
        )
        .inner_join(
            schema::report::table.on(schema::report::id.eq(schema::report_benchmark::report_id)),
        )
        .inner_join(schema::version::table.on(schema::version::id.eq(schema::report::version_id)))
        .inner_join(schema::head::table.on(schema::head::id.eq(schema::report::head_id)))
        .inner_join(schema::branch::table.on(schema::branch::id.eq(schema::head::branch_id)))
        .inner_join(schema::testbed::table.on(schema::testbed::id.eq(schema::report::testbed_id)))
        .inner_join(
            schema::benchmark::table
                .on(schema::benchmark::id.eq(schema::report_benchmark::benchmark_id)),
        )
        .inner_join(
            schema::variant::table.on(schema::variant::id.eq(schema::report_benchmark::variant_id)),
        )
        .inner_join(schema::measure::table.on(schema::measure::id.eq(schema::metric::measure_id)))
        .filter(schema::alert::project_id.eq(project.id))
        .filter(schema::alert::uuid.eq(alert))
        .select((
            (
                schema::alert::uuid,
                schema::alert::boundary_limit,
                schema::alert::status,
                schema::alert::created,
                schema::alert::modified,
            ),
            QueryReport::as_select(),
            schema::version::hash,
            (
                (
                    schema::branch::id,
                    schema::branch::uuid,
                    schema::branch::name,
                    schema::branch::slug,
                ),
                schema::head::uuid,
            ),
            (
                schema::testbed::id,
                schema::testbed::uuid,
                schema::testbed::name,
                schema::testbed::slug,
            ),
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
            (schema::metric::name, schema::metric::value),
            (
                schema::boundary::threshold_id,
                schema::boundary::model_id,
                schema::boundary::baseline,
                schema::boundary::lower_limit,
                schema::boundary::lower_level,
                schema::boundary::upper_limit,
                schema::boundary::upper_level,
            ),
        ))
        .first::<DetailRow>(conn)
        .map_err(resource_not_found_err!(Alert, (project, alert)))
}

/// Update many alerts
///
/// Dismiss or reactivate the alerts of a project, selected by a list of alerts or by a filter.
/// The user must have `edit` permissions for the project,
/// or provide a valid project key for the project.
/// Silenced alerts never change.
#[endpoint {
    method = PATCH,
    path =  "/v0/console/projects/{project}/alerts",
    unpublished = true,
}]
pub async fn proj_console_alerts_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjConsoleAlertsParams>,
    body: TypedBody<JsonUpdateAlerts>,
) -> Result<ResponseOk<JsonUpdatedAlerts>, HttpError> {
    let body = body.read(&rqctx).await?;
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = patch_inner(
        rqctx.context(),
        &api_actor,
        path_params.into_inner(),
        body.into_inner(),
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Patch::auth_response_ok(json))
}

async fn patch_inner(
    context: &ApiContext,
    api_actor: &ApiActor,
    path_params: ProjConsoleAlertsParams,
    json_alerts: JsonUpdateAlerts,
) -> Result<JsonUpdatedAlerts, HttpError> {
    let query_project = QueryProject::is_allowed_actor_auth(
        auth_conn!(context),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
        Permission::Edit,
    )?;

    let JsonUpdateAlerts {
        status,
        alerts,
        filter,
    } = json_alerts;
    let selection: Selection = match (alerts, filter) {
        (Some(alerts), None) => {
            check_len("alerts", alerts.len())?;
            Box::new(schema::alert::uuid.eq_any(alerts))
        },
        (None, Some(filter)) => matching(query_project.id, filter)?,
        (Some(_), Some(_)) | (None, None) => {
            return Err(api_error(
                ErrorCode::InvalidQuery,
                "Select the alerts by either `alerts` or `filter`",
            ));
        },
    };

    let update_alert = UpdateAlert::status_change(Some(status), context.clock.now());
    let changed = diesel::update(
        schema::alert::table
            .filter(schema::alert::project_id.eq(query_project.id))
            .filter(schema::alert::status.ne(AlertStatus::Silenced))
            .filter(schema::alert::status.ne(AlertStatus::from(status)))
            .filter(selection),
    )
    .set(&update_alert)
    .execute(write_conn!(context))
    .map_err(resource_conflict_err!(Alert, (&query_project, status)))?;

    Ok(JsonUpdatedAlerts {
        changed: u32::try_from(changed).unwrap_or(u32::MAX),
    })
}

type Selection = Selected<schema::alert::table>;

/// The alerts of the project that the filter matches, leaving out those on an archived
/// branch, testbed, or measure as the alert list does.
///
/// Dismiss all holds the write lock, so the reports and the window are read from the alert rows'
/// own columns.
fn matching(project_id: ProjectId, filter: JsonAlertsFilter) -> Result<Selection, HttpError> {
    let JsonAlertsFilter {
        status,
        branches,
        testbeds,
        measures,
        thresholds,
        reports,
        start_time,
        end_time,
    } = filter;
    check_len("reports", reports.len())?;
    let mut selection = raised_on(project_id, branches, testbeds, measures, thresholds)?;

    if let Some(status) = status {
        selection = Box::new(selection.and(schema::alert::status.eq(status)));
    }
    if !reports.is_empty() {
        selection =
            Box::new(selection.and(schema::alert::report_id.eq_any(listed_reports(reports))));
    }
    if let Some(start_time) = start_time {
        selection = Box::new(selection.and(schema::alert::created.ge(DateTime::from(start_time))));
    }
    if let Some(end_time) = end_time {
        selection = Box::new(selection.and(schema::alert::created.le(last_whole_second(end_time))));
    }

    Ok(selection)
}

fn listed_reports(
    reports: Vec<ReportUuid>,
) -> schema::report::BoxedQuery<'static, Sqlite, Integer> {
    schema::report::table
        .filter(schema::report::uuid.eq_any(reports))
        .select(schema::report::id)
        .into_boxed()
}

/// The alerts whose threshold is on the listed branches, testbeds, and measures and is one of
/// the listed thresholds, leaving out those on an archived branch, testbed, or measure.
fn raised_on<QS: 'static>(
    project_id: ProjectId,
    branches: Vec<BranchUuid>,
    testbeds: Vec<TestbedUuid>,
    measures: Vec<MeasureUuid>,
    thresholds: Vec<ThresholdUuid>,
) -> Result<Selected<QS>, HttpError>
where
    schema::alert::threshold_id: SelectableExpression<QS>,
{
    raised_on_with(
        project_id,
        branches,
        testbeds,
        measures,
        thresholds,
        ThresholdIndex::Use,
    )
}

fn raised_on_with<QS: 'static>(
    project_id: ProjectId,
    branches: Vec<BranchUuid>,
    testbeds: Vec<TestbedUuid>,
    measures: Vec<MeasureUuid>,
    thresholds: Vec<ThresholdUuid>,
    index: ThresholdIndex,
) -> Result<Selected<QS>, HttpError>
where
    schema::alert::threshold_id: SelectableExpression<QS>,
{
    check_len("branches", branches.len())?;
    check_len("testbeds", testbeds.len())?;
    check_len("measures", measures.len())?;
    check_len("thresholds", thresholds.len())?;

    let mut threshold_ids = schema::threshold::table
        .inner_join(schema::branch::table.on(schema::branch::id.eq(schema::threshold::branch_id)))
        .inner_join(
            schema::testbed::table.on(schema::testbed::id.eq(schema::threshold::testbed_id)),
        )
        .inner_join(
            schema::measure::table.on(schema::measure::id.eq(schema::threshold::measure_id)),
        )
        .filter(schema::threshold::project_id.eq(project_id))
        .filter(archived_filter(None))
        .select(schema::threshold::id)
        .into_boxed();
    if !branches.is_empty() {
        threshold_ids = threshold_ids.filter(schema::branch::uuid.eq_any(branches));
    }
    if !testbeds.is_empty() {
        threshold_ids = threshold_ids.filter(schema::testbed::uuid.eq_any(testbeds));
    }
    if !measures.is_empty() {
        threshold_ids = threshold_ids.filter(schema::measure::uuid.eq_any(measures));
    }
    if !thresholds.is_empty() {
        threshold_ids = threshold_ids.filter(schema::threshold::uuid.eq_any(thresholds));
    }
    Ok(match index {
        ThresholdIndex::Use => Box::new(schema::alert::threshold_id.eq_any(threshold_ids)),
        ThresholdIndex::Skip => Box::new((schema::alert::threshold_id + 0).eq_any(threshold_ids)),
    })
}

fn check_len(field: &str, len: usize) -> Result<(), HttpError> {
    if len > MAX_UPDATE_ALERTS {
        Err(api_error(
            ErrorCode::InvalidQuery,
            format!("`{field}` lists {len} entries, more than the {MAX_UPDATE_ALERTS} allowed"),
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bencher_json::project::console::{
        JsonConsoleAlertLine, JsonConsoleAlerts, JsonConsoleAlertsCounts,
    };
    use bencher_schema::model::project::{branch::version::VersionId, report::ReportId};
    use diesel::connection::SimpleConnection as _;

    use super::{
        AlertsQuery, Budget, DateTime, Page, Raised, Shown, alerts_json, list_alerts, run_alerts,
    };
    use crate::test_db::{On, Plotted};

    fn page(plotted: &mut Plotted, shown: Vec<Shown>, budget: Budget) -> JsonConsoleAlerts {
        let Plotted { conn, project, .. } = plotted;
        let page = Page::read(conn, project.id, Raised::Run, shown, budget).unwrap();
        let histories = page
            .histories(conn, Duration::from_secs(10), 256, budget)
            .unwrap();
        let counts = JsonConsoleAlertsCounts {
            active: 0,
            dismissed: 0,
            silenced: 0,
        };
        alerts_json(0, counts, DateTime::TEST.into(), page, histories)
    }

    fn report(id: i32) -> ReportId {
        ReportId::try_from_raw(id).unwrap()
    }

    /// The alerts that a request lists, `per_page` of them after the first `offset`.
    fn listed(
        plotted: &mut Plotted,
        status: &str,
        (offset, per_page): (usize, usize),
        budget: Budget,
    ) -> JsonConsoleAlerts {
        let params = serde_json::json!({
            "status": status,
            "offset": offset,
            "per_page": per_page,
        });
        let query = AlertsQuery::new(serde_json::from_value(params).unwrap()).unwrap();
        let Plotted { conn, project, .. } = plotted;
        list_alerts(conn, project.id, &query, DateTime::TEST.into(), budget).unwrap()
    }

    /// The line of each alert, as `benchmark parameters measure metric`.
    fn lines(page: &JsonConsoleAlerts) -> Vec<String> {
        let alerts = page.groups.iter().flat_map(|group| &group.alerts);
        alerts
            .map(|JsonConsoleAlertLine { line, .. }| {
                format!(
                    "{} {} {} {}",
                    page.benchmarks[line.benchmark as usize].name,
                    page.variants[line.variant as usize].parameters,
                    page.measures[line.measure as usize].name,
                    line.metric
                )
            })
            .collect()
    }

    /// The line of an alert on a size of the first benchmark.
    fn size(size: u32) -> String {
        format!(r#"benchmark-1 {{"size":{size}}} latency value"#)
    }

    // Kills: the alerts of a report ordered by the names of their lines however many it has, a
    // report with fewer that is not, and an alert that the request's filter leaves out counted,
    // skipped, or shown, whether its report is shown whole, in part by name, or in part as raised.
    #[test]
    fn a_report_is_paged_by_the_alerts_that_the_filter_matches() {
        let mut plotted = Plotted::new();
        plotted.threshold();
        let sizes = (1..=5).map(|size| (size, 1)).collect::<Vec<_>>();
        plotted.report(1, &sizes);
        // Raised from the last size to the first.
        plotted.alert();
        plotted
            .conn
            .batch_execute("UPDATE alert SET status = 1 WHERE id IN (2, 4);")
            .unwrap();

        for (status, matched) in [
            ("all", &[1, 2, 3, 4, 5][..]),
            ("active", &[1, 3, 5]),
            ("dismissed", &[2, 4]),
        ] {
            for by_name in [true, false] {
                let budget = Budget {
                    alerts: if by_name {
                        matched.len()
                    } else {
                        matched.len() - 1
                    },
                    ..Budget::REQUEST
                };
                let mut page = |per_page: usize, offset: usize| {
                    let page = listed(&mut plotted, status, (offset, per_page), budget);
                    assert_eq!(page.groups.len(), 1);
                    assert_eq!(page.groups[0].total as usize, matched.len());
                    lines(&page)
                };
                let whole = matched.iter().copied().map(size).collect::<Vec<_>>();
                assert_eq!(page(64, 0), whole, "{status}");
                let paged = (0..whole.len())
                    .flat_map(|offset| page(1, offset))
                    .collect::<Vec<_>>();
                let raised = whole.iter().rev().cloned().collect::<Vec<_>>();
                assert_eq!(paged, if by_name { whole } else { raised }, "{status}");
            }
        }
    }

    // Kills: a report shown in part whose lines are in another order than when it is shown whole,
    // such as the order in which their benchmarks, variants, measures, or metrics were made.
    #[test]
    fn a_report_shown_in_part_is_in_the_order_of_the_whole() {
        let mut plotted = Plotted::new();
        plotted.benchmark();
        plotted.measure("allocations");
        plotted.report(1, &[(2, 1), (1, 1)]);
        plotted.threshold();
        plotted
            .conn
            .batch_execute(
                "UPDATE benchmark SET name = 'the last benchmark' WHERE id = 1;
                INSERT INTO variant (uuid, benchmark_id, parameters, created, modified)
                SELECT printf('%08x-0000-4000-8000-%012x', 0, id), 2, parameters, 0, 0
                FROM variant ORDER BY id;
                INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
                SELECT uuid, 1, 0, 2, id FROM variant WHERE benchmark_id = 2;
                DELETE FROM metric;
                INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
                SELECT printf('%08x-0000-4000-8000-%012x', measure.id, report_benchmark.id * 2 + last),
                    report_benchmark.id, measure.id, iif(last, 'z99', 'p50'), 1.0
                FROM report_benchmark, measure, (SELECT 0 AS last UNION ALL SELECT 1)
                ORDER BY report_benchmark.id, measure.id, last;
                INSERT INTO boundary (uuid, metric_id, threshold_id, model_id, baseline)
                SELECT uuid, id, 1, 1, 1.0 FROM metric ORDER BY id;",
            )
            .unwrap();
        plotted.alert();

        let mut page = |offset, per_page| {
            lines(&listed(
                &mut plotted,
                "active",
                (offset, per_page),
                Budget::REQUEST,
            ))
        };
        let whole = page(0, 64);
        assert_eq!(whole.len(), 16);
        assert_eq!(whole[0], r#"benchmark-2 {"size":1} allocations p50"#);
        assert_eq!(whole[15], r#"the last benchmark {"size":2} latency z99"#);
        let paged = (0..whole.len())
            .flat_map(|offset| page(offset, 1))
            .collect::<Vec<_>>();
        assert_eq!(paged, whole);
    }

    // Kills: a history that takes the reports of another branch on its testbed, which the page read
    // for the alerts of that branch.
    #[test]
    fn a_history_has_the_reports_of_its_own_branch() {
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.threshold();
        for (seconds, branch) in [(1, 1), (2, 2), (3, 1), (4, 2)] {
            plotted.report_on(
                On {
                    branch,
                    ..On::FIRST
                },
                seconds,
                &[(1, 1)],
            );
            if seconds > 2 {
                plotted.alert();
            }
        }
        let page = listed(&mut plotted, "active", (0, 64), Budget::REQUEST);
        let histories = page.groups.iter().map(|group| {
            let [alert] = &group.alerts[..] else {
                panic!("each report raised one alert");
            };
            alert.line.history.y.iter().copied().flatten().collect()
        });
        assert_eq!(
            histories.collect::<Vec<Vec<f64>>>(),
            [vec![2.0, 4.0], vec![1.0, 3.0]]
        );
    }

    // Kills: an alert of a report that the runs list leaves out counted among those of the run.
    #[test]
    fn a_run_counts_no_alert_of_an_archived_branch_or_testbed() {
        for archived in ["branch", "testbed"] {
            let mut plotted = Plotted::new();
            plotted.threshold();
            let uuid = plotted.report(1, &[(1, 1)]);
            plotted.alert();
            let total = |plotted: &mut Plotted| {
                let Plotted { conn, project, .. } = plotted;
                let version = VersionId::try_from_raw(1).unwrap();
                let reports = [(report(1), uuid)];
                let read_time = DateTime::TEST.into();
                let alerts = run_alerts(conn, project.id, read_time, version, &reports).unwrap();
                (alerts.total, alerts.counts.active)
            };
            assert_eq!(total(&mut plotted), (1, 1));
            plotted
                .conn
                .batch_execute(&format!("UPDATE {archived} SET archived = 1;"))
                .unwrap();
            assert_eq!(total(&mut plotted), (0, 0), "{archived}");
        }
    }

    // Kills: histories of a page that each spend as much as one request may, a row counted once
    // that is a point in the histories of two alerts, one history cut although they fit together,
    // and one cut without a sign.
    #[test]
    fn the_histories_of_a_page_share_its_budget() {
        let mut plotted = Plotted::new();
        plotted.threshold();
        for seconds in 1..=10 {
            plotted.report(seconds, &[(1, 1)]);
            if [5, 10].contains(&seconds) {
                plotted.alert();
            }
        }

        let request = Budget::REQUEST;
        for (budget, newest) in [
            (
                Budget {
                    rows: 15,
                    ..request
                },
                10,
            ),
            (
                Budget {
                    rows: 14,
                    ..request
                },
                9,
            ),
            (
                Budget {
                    points: 15,
                    ..request
                },
                10,
            ),
            (
                Budget {
                    points: 14,
                    ..request
                },
                9,
            ),
            (
                Budget {
                    reports: 15,
                    ..request
                },
                10,
            ),
            (
                Budget {
                    reports: 14,
                    ..request
                },
                9,
            ),
        ] {
            let shown = [10, 5].map(|id| Shown {
                report_id: report(id),
                total: 1,
                places: 0..1,
            });
            assert_eq!(
                page(&mut plotted, shown.into(), budget)
                    .groups
                    .iter()
                    .map(|group| (group.points.x.len(), group.window.cut))
                    .collect::<Vec<_>>(),
                [(newest, newest < 10), (5, false)],
                "{budget:?}"
            );
        }
    }
}
