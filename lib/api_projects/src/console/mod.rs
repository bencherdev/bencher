//! Endpoints shaped for the console, which change with it and so stay out of the published API.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    hash::Hash,
    time::Duration,
};

#[cfg(feature = "plus")]
use bencher_json::project::console::JsonConsoleLineChangepoint;
use bencher_json::{
    AlertUuid, BenchmarkName, BenchmarkSlug, Boundary, BranchName, MeasureBetter, MeasureSlug,
    MeasureUuid, ParameterSet, ResourceName, SampleSize, Scale, VariantUuid, Window,
};
use bencher_json::{
    BenchmarkUuid, CommitTitle, DateTime, DateTimeMillis, GitHash, ModelTest, ModelUuid,
    ReportUuid, ThresholdUuid,
    project::{
        alert::AlertStatus,
        boundary::BoundaryLimit,
        console::{
            JsonConsoleAlert, JsonConsoleAlertPoint, JsonConsoleBenchmark, JsonConsoleMeasure,
            JsonConsoleModel, JsonConsolePointReport, JsonConsolePoints, JsonConsoleSeries,
            JsonConsoleVariant,
        },
        head::VersionNumber,
        report::Iteration,
    },
};
use bencher_schema::{
    context::DbConnection,
    error::resource_not_found_err,
    model::{
        project::{
            ProjectId, benchmark::BenchmarkId, branch::BranchId, commit, measure::MeasureId,
            report::ReportId, threshold::ThresholdId, variant::VariantId,
        },
        user::actor::ApiActor,
    },
    schema,
};
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, JoinOnDsl as _,
    NullableExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SqliteExpressionMethods as _,
    query_dsl::LoadQuery,
};
use dropshot::HttpError;

use crate::search::read_by_id;

pub mod alerts;
pub mod changepoints;
pub mod dimensions;
mod formula;
pub mod perf;
pub mod plots;
mod readings;
pub mod report;
pub mod runs;
pub mod thresholds;
#[cfg(feature = "plus")]
mod watchers;

diesel::alias!(
    schema::head as start_head: StartHead,
    schema::branch as start_branch: StartBranch,
);

/// The name of the branch that each branch's current head started from, for those that have one.
fn start_points(
    conn: &mut DbConnection,
    branch_ids: &[BranchId],
) -> Result<HashMap<BranchId, BranchName>, HttpError> {
    if branch_ids.is_empty() {
        return Ok(HashMap::new());
    }
    schema::branch::table
        .inner_join(schema::head::table.on(schema::branch::head_id.eq(schema::head::id.nullable())))
        .inner_join(
            schema::head_version::table
                .on(schema::head::start_point_id.eq(schema::head_version::id.nullable())),
        )
        .inner_join(
            start_head.on(start_head
                .field(schema::head::id)
                .eq(schema::head_version::head_id)),
        )
        .inner_join(
            start_branch.on(start_branch
                .field(schema::branch::id)
                .eq(start_head.field(schema::head::branch_id))),
        )
        .filter(schema::branch::id.eq_any(branch_ids))
        .select((schema::branch::id, start_branch.field(schema::branch::name)))
        .load::<(BranchId, BranchName)>(conn)
        .map(|start_points| start_points.into_iter().collect())
        .map_err(resource_not_found_err!(Branch, branch_ids))
}

/// The longest that three calendar months run, and so the longest window an
/// unauthenticated plot reads.
const PUBLIC_WINDOW: Duration = Duration::from_hours(92 * 24);

/// Cut an unauthenticated window longer than the limit to the limit ending at its
/// end, and say whether it was cut.
fn clamp_start(api_actor: &ApiActor, start_time: DateTime, end_time: DateTime) -> (DateTime, bool) {
    if api_actor.is_auth() {
        return (start_time, false);
    }
    match before(end_time, PUBLIC_WINDOW) {
        Some(floor) if start_time.timestamp() < floor.timestamp() => (floor, true),
        Some(_) | None => (start_time, false),
    }
}

fn before(time: DateTime, duration: Duration) -> Option<DateTime> {
    let seconds = i64::try_from(duration.as_secs()).ok()?;
    DateTime::try_from(time.timestamp().checked_sub(seconds)?).ok()
}

/// The last second that lies wholly at or before the time, for an end bound on a stored time.
///
/// The database keeps whole seconds, so a row stored in the time's own second may have been
/// written after the time, unless the time is that second's last millisecond.
fn last_whole_second(time: DateTimeMillis) -> DateTime {
    i64::from(time)
        .checked_add(1)
        .map(|next| next.div_euclid(1_000))
        .and_then(|seconds| seconds.checked_sub(1))
        .and_then(|seconds| DateTime::try_from(seconds).ok())
        .unwrap_or_else(|| DateTime::from(time))
}

#[derive(Clone)]
struct PointReport {
    id: ReportId,
    uuid: ReportUuid,
    start_time: DateTime,
    end_time: DateTime,
    created: DateTime,
    version: VersionNumber,
    hash: Option<GitHash>,
    title: Option<CommitTitle>,
}

/// Points run along x by report start time; the rest only breaks ties.
type ReportOrder = (i64, i64, i64, ReportId);

impl PointReport {
    fn order(&self) -> ReportOrder {
        (
            self.start_time.timestamp(),
            self.end_time.timestamp(),
            self.created.timestamp(),
            self.id,
        )
    }
}

/// The shared x of a response: one point per report and iteration that any line
/// has a value at.
#[derive(Default)]
struct PointsBuilder {
    reports: HashMap<ReportId, PointReport>,
    points: BTreeSet<(ReportOrder, u32)>,
}

/// The finished x, and where each report and iteration landed on it.
#[derive(Default)]
struct Points {
    json: JsonConsolePoints,
    reports: Vec<JsonConsolePointReport>,
    index: HashMap<(ReportId, Iteration), usize>,
}

impl PointsBuilder {
    fn add(&mut self, report: &PointReport, iteration: Iteration) {
        self.points.insert((report.order(), iteration.0));
        self.reports
            .entry(report.id)
            .or_insert_with(|| report.clone());
    }

    fn build(self) -> Points {
        let Self { reports, points } = self;
        let mut json = JsonConsolePoints::default();
        let mut iterations = Vec::with_capacity(points.len());
        let mut table = Vec::new();
        let mut table_index = HashMap::new();
        let mut index = HashMap::with_capacity(points.len());
        for (position, ((start_time, _, _, report_id), iteration)) in points.into_iter().enumerate()
        {
            let iteration = Iteration(iteration);
            let Some(report) = reports.get(&report_id) else {
                debug_assert!(false, "every point's report was added with it");
                continue;
            };
            let report_index = *table_index.entry(report_id).or_insert_with(|| {
                table.push(JsonConsolePointReport {
                    uuid: report.uuid,
                    version: report.version,
                    hash: report.hash.clone(),
                    title: report.title.clone(),
                });
                to_index(table.len() - 1)
            });
            json.x.push(millis(start_time));
            json.report.push(report_index);
            iterations.push(iteration);
            index.insert((report_id, iteration), position);
        }
        if iterations.iter().any(|iteration| iteration.0 != 0) {
            json.iteration = Some(iterations);
        }
        Points {
            json,
            reports: table,
            index,
        }
    }
}

#[cfg(feature = "plus")]
impl Points {
    /// Each point's version, read once for every line that marks its changepoints.
    fn versions(&self) -> Vec<Option<VersionNumber>> {
        self.json
            .report
            .iter()
            .map(|report| {
                self.reports
                    .get(*report as usize)
                    .map(|report| report.version)
            })
            .collect()
    }
}

/// A line's changepoints on a version it has a value at, in version order, and the points it has
/// a value at on their versions, which hold their glyphs.
#[cfg(feature = "plus")]
#[derive(Default)]
struct LineSteps {
    changepoints: Vec<JsonConsoleLineChangepoint>,
    points: BTreeSet<usize>,
}

#[cfg(feature = "plus")]
impl LineSteps {
    /// The steps of a line with the values `y` at points on `versions`, among the `changepoints`
    /// read on its line, in version order.
    fn new(
        y: &[Option<f64>],
        versions: &[Option<VersionNumber>],
        changepoints: Vec<JsonConsoleLineChangepoint>,
    ) -> Self {
        if changepoints.is_empty() {
            return Self::default();
        }
        let read = changepoints
            .iter()
            .map(|changepoint| changepoint.version)
            .collect::<HashSet<_>>();
        let mut drawn = HashSet::new();
        let mut points = BTreeSet::new();
        let marked = y
            .iter()
            .zip(versions)
            .enumerate()
            .filter_map(|(point, (value, version))| {
                value
                    .and(*version)
                    .filter(|version| read.contains(version))
                    .map(|version| (point, version))
            });
        for (point, version) in marked {
            drawn.insert(version);
            points.insert(point);
        }
        Self {
            changepoints: changepoints
                .into_iter()
                .filter(|changepoint| drawn.contains(&changepoint.version))
                .collect(),
            points,
        }
    }
}

/// Give each report the title of its hash's commit, read for every report of a response at once.
fn fill_titles(
    conn: &mut DbConnection,
    project_id: ProjectId,
    reports: &mut [JsonConsolePointReport],
) -> diesel::QueryResult<()> {
    let titles = commit::titles(
        conn,
        project_id,
        reports.iter().filter_map(|report| report.hash.as_ref()),
    )?;
    for report in reports {
        report.title = report
            .hash
            .as_ref()
            .and_then(|hash| titles.get(&hash.to_ascii_lowercase()).cloned());
    }
    Ok(())
}

fn millis(timestamp: i64) -> DateTimeMillis {
    DateTime::try_from(timestamp).map_or_else(
        |_| {
            debug_assert!(false, "a stored time is always valid");
            DateTimeMillis::from(DateTime::default())
        },
        Into::into,
    )
}

fn to_index(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}

/// One line's columns, filled point by point.
struct SeriesBuilder {
    y: Vec<Option<f64>>,
    baseline: Vec<Option<f64>>,
    lower: Vec<Option<f64>>,
    upper: Vec<Option<f64>>,
    alerts: Vec<JsonConsoleAlertPoint>,
    /// The points the followed threshold's own boundary drew.
    followed: Vec<bool>,
}

impl SeriesBuilder {
    fn new(points: usize) -> Self {
        Self {
            y: vec![None; points],
            baseline: vec![None; points],
            lower: vec![None; points],
            upper: vec![None; points],
            alerts: Vec::new(),
            followed: vec![false; points],
        }
    }

    fn value(&mut self, point: usize, value: f64) {
        if let Some(y) = self.y.get_mut(point) {
            *y = Some(value);
        }
    }

    /// The followed threshold's own boundary at a point, and its alert.
    fn limits(&mut self, point: usize, limits: Limits, alert: Option<JsonConsoleAlert>) {
        if let Some(followed) = self.followed.get_mut(point) {
            *followed = true;
        }
        self.set_limits(point, limits);
        if let Some(JsonConsoleAlert {
            uuid,
            limit,
            status,
        }) = alert
        {
            self.alerts.push(JsonConsoleAlertPoint {
                index: to_index(point),
                uuid,
                limit,
                status,
            });
        }
    }

    /// A counterpart's boundary at a point the followed threshold did not check. Its alert
    /// is the counterpart's own, so it stays off the line.
    fn counterpart_limits(&mut self, point: usize, limits: Limits) {
        if self.followed.get(point) == Some(&false) {
            self.set_limits(point, limits);
        }
    }

    fn set_limits(&mut self, point: usize, limits: Limits) {
        let Limits {
            baseline,
            lower_limit,
            upper_limit,
        } = limits;
        for (column, value) in [
            (&mut self.baseline, baseline),
            (&mut self.lower, lower_limit),
            (&mut self.upper, upper_limit),
        ] {
            if let Some(cell) = column.get_mut(point) {
                *cell = value;
            }
        }
    }

    fn build(self) -> JsonConsoleSeries {
        let Self {
            y,
            baseline,
            lower,
            upper,
            mut alerts,
            followed: _,
        } = self;
        alerts.sort_by_key(|alert| alert.index);
        let present =
            |column: Vec<Option<f64>>| column.iter().any(Option::is_some).then_some(column);
        JsonConsoleSeries {
            index: None,
            y,
            baseline: present(baseline),
            lower: present(lower),
            upper: present(upper),
            alerts,
        }
    }
}

/// What a boundary computed for one value.
#[derive(Clone, Copy)]
struct Limits {
    baseline: Option<f64>,
    lower_limit: Option<f64>,
    upper_limit: Option<f64>,
}

/// The thresholds that lines follow, each with those of its counterparts that checked its lines, so
/// that a line also draws their limits. A counterpart is a threshold on another branch that checks
/// the same testbed, parameters, measure, and metric, such as one that a branch cloned from its
/// start point, whose boundaries the history it inherited carries.
#[derive(Default)]
struct Counterparts(HashSet<(ThresholdId, ThresholdId)>);

impl Counterparts {
    /// Those among the `checks`, each the threshold that a line follows and one that checked it.
    fn read<I: Iterator<Item = (ThresholdId, ThresholdId)>>(
        conn: &mut DbConnection,
        checks: I,
    ) -> diesel::QueryResult<Self> {
        let mut checked: HashMap<_, HashSet<_>> = HashMap::new();
        for (followed, threshold_id) in checks {
            if threshold_id != followed {
                checked.entry(followed).or_default().insert(threshold_id);
            }
        }
        let mut counterparts = HashSet::new();
        for (followed, threshold_ids) in checked {
            let found: Vec<_> = read_by_id(threshold_ids, |ids| {
                counterparts_of(followed, ids).load::<ThresholdId>(conn)
            })?;
            counterparts.extend(found.into_iter().map(|id| (followed, id)));
        }
        Ok(Self(counterparts))
    }

    /// Whether `other` is a counterpart of `followed`.
    fn of(&self, followed: ThresholdId, other: ThresholdId) -> bool {
        self.0.contains(&(followed, other))
    }
}

/// Compared in SQL, since nothing limits how many thresholds checked a line or how wide they are.
fn counterparts_of(
    followed_id: ThresholdId,
    threshold_ids: &[ThresholdId],
) -> impl LoadQuery<'_, DbConnection, ThresholdId> {
    let followed = diesel::alias!(schema::threshold as followed);
    schema::threshold::table
        .inner_join(
            followed.on(
                // Each threshold is read by its identifier, and never all of those of a testbed or
                // a measure.
                (schema::threshold::testbed_id + 0)
                    .eq(followed.field(schema::threshold::testbed_id))
                    .and(
                        (schema::threshold::measure_id + 0)
                            .eq(followed.field(schema::threshold::measure_id)),
                    )
                    .and(schema::threshold::metric.is(followed.field(schema::threshold::metric)))
                    .and(
                        schema::threshold::parameters
                            .is(followed.field(schema::threshold::parameters)),
                    ),
            ),
        )
        .filter(followed.field(schema::threshold::id).eq(followed_id))
        .filter(schema::threshold::id.eq_any(threshold_ids))
        .select(schema::threshold::id)
}

/// One threshold's check of one value: the boundary it computed, the model it
/// used, and the alert it raised, if any.
#[derive(Clone)]
struct Check {
    threshold_id: ThresholdId,
    threshold_uuid: ThresholdUuid,
    model: ModelRow,
    limits: Limits,
    alert: Option<JsonConsoleAlert>,
}

impl Check {
    /// Of the thresholds that checked one value, the line follows the one that
    /// alerted, and otherwise the oldest.
    fn choose(checks: Vec<Self>) -> Option<Self> {
        checks
            .into_iter()
            .min_by_key(|check| (check.alert.is_none(), check.threshold_id))
    }

    fn model_json(&self) -> JsonConsoleModel {
        model_json(self.threshold_uuid, self.model)
    }

    /// How far the value has moved toward the side the threshold guards: positive
    /// is worse. `None` when there is no baseline to compare with.
    fn score(&self, value: f64) -> Option<f64> {
        let (_, _, _, _, _, lower_boundary, upper_boundary) = self.model;
        let baseline = self.limits.baseline?;
        // Against the magnitude, so a negative baseline keeps the guarded side.
        let delta = (value - baseline) / baseline.abs();
        match (lower_boundary.is_some(), upper_boundary.is_some()) {
            (true, true) => Some(delta.abs()),
            (false, true) => Some(delta),
            (true, false) => Some(-delta),
            (false, false) => None,
        }
        .filter(|score| score.is_finite())
    }
}

fn model_json(threshold: ThresholdUuid, model: ModelRow) -> JsonConsoleModel {
    let (uuid, test, min_sample_size, max_sample_size, window, lower_boundary, upper_boundary) =
        model;
    JsonConsoleModel {
        uuid,
        threshold,
        test,
        min_sample_size,
        max_sample_size,
        window,
        lower_boundary,
        upper_boundary,
    }
}

type ModelRow = (
    ModelUuid,
    ModelTest,
    Option<SampleSize>,
    Option<SampleSize>,
    Option<Window>,
    Option<Boundary>,
    Option<Boundary>,
);

type AlertRow = (AlertUuid, BoundaryLimit, AlertStatus);

fn alert_json(alert: Option<AlertRow>) -> Option<JsonConsoleAlert> {
    alert.map(|(uuid, limit, status)| JsonConsoleAlert {
        uuid,
        limit,
        status,
    })
}

type BenchmarkRow = (BenchmarkId, BenchmarkUuid, BenchmarkName, BenchmarkSlug);
type VariantRow = (VariantId, VariantUuid, ParameterSet);
type MeasureRow = (
    MeasureId,
    MeasureUuid,
    ResourceName,
    MeasureSlug,
    ResourceName,
    Option<MeasureBetter>,
    Scale,
);

type MeasureColumns = (
    schema::measure::id,
    schema::measure::uuid,
    schema::measure::name,
    schema::measure::slug,
    schema::measure::units,
    schema::measure::better,
    schema::measure::scale,
);

/// The columns of a [`MeasureRow`].
const MEASURE_COLUMNS: MeasureColumns = (
    schema::measure::id,
    schema::measure::uuid,
    schema::measure::name,
    schema::measure::slug,
    schema::measure::units,
    schema::measure::better,
    schema::measure::scale,
);

/// The dimensions a response refers to, each once, by position.
#[derive(Default)]
struct Tables {
    benchmarks: Vec<JsonConsoleBenchmark>,
    benchmark_index: HashMap<BenchmarkId, u32>,
    variants: Vec<JsonConsoleVariant>,
    variant_index: HashMap<VariantId, u32>,
    measures: Vec<JsonConsoleMeasure>,
    measure_index: HashMap<MeasureId, u32>,
    models: Vec<JsonConsoleModel>,
    model_index: HashMap<ModelUuid, u32>,
}

impl Tables {
    fn benchmark(&mut self, row: &BenchmarkRow) -> u32 {
        let (id, uuid, name, slug) = row;
        *self.benchmark_index.entry(*id).or_insert_with(|| {
            self.benchmarks.push(JsonConsoleBenchmark {
                uuid: *uuid,
                name: name.clone(),
                slug: slug.clone(),
            });
            to_index(self.benchmarks.len() - 1)
        })
    }

    fn variant(&mut self, row: &VariantRow, benchmark: u32) -> u32 {
        let (id, uuid, parameters) = row;
        *self.variant_index.entry(*id).or_insert_with(|| {
            self.variants.push(JsonConsoleVariant {
                uuid: *uuid,
                benchmark,
                parameters: parameters.clone(),
            });
            to_index(self.variants.len() - 1)
        })
    }

    fn measure(&mut self, row: &MeasureRow) -> u32 {
        let (id, uuid, name, slug, units, better, scale) = row;
        *self.measure_index.entry(*id).or_insert_with(|| {
            self.measures.push(JsonConsoleMeasure {
                uuid: *uuid,
                name: name.clone(),
                slug: slug.clone(),
                units: units.clone(),
                better: *better,
                scale: Some(scale.clone()),
            });
            to_index(self.measures.len() - 1)
        })
    }

    fn model(&mut self, check: &Check) -> u32 {
        self.model_json(check.model_json())
    }

    fn model_json(&mut self, json: JsonConsoleModel) -> u32 {
        *self.model_index.entry(json.uuid).or_insert_with(|| {
            self.models.push(json);
            to_index(self.models.len() - 1)
        })
    }
}

fn unique<T: Copy + Eq + Hash, I: Iterator<Item = T>>(items: I) -> Vec<T> {
    let mut seen = HashSet::new();
    items.filter(|item| seen.insert(*item)).collect()
}

/// A history cut down to what its row can draw, on the points some line keeps.
struct Thinned {
    points: JsonConsolePoints,
    reports: Vec<JsonConsolePointReport>,
    series: Vec<JsonConsoleSeries>,
    /// Each line's changepoints, which thinning leaves whole.
    #[cfg(feature = "plus")]
    changepoints: Vec<Vec<JsonConsoleLineChangepoint>>,
}

/// Thin every series with more than `limit` values to the lowest and highest
/// value of each of `limit / 2` equal stretches of its values, every alerting
/// point, the report's own points, and every point on the version of one of its
/// line's changepoints, then keep only the points some series still has a value at.
fn thin(
    points: Points,
    series: Vec<JsonConsoleSeries>,
    #[cfg(feature = "plus")] steps: Vec<LineSteps>,
    report: ReportId,
    limit: usize,
) -> Thinned {
    let Points {
        json,
        reports,
        index,
    } = points;
    let own = index
        .iter()
        .filter(|((report_id, _), _)| *report_id == report)
        .map(|(_, point)| *point)
        .collect::<BTreeSet<_>>();
    #[cfg(feature = "plus")]
    let (changepoints, steps): (Vec<_>, Vec<_>) = steps
        .into_iter()
        .map(|steps| (steps.changepoints, steps.points))
        .unzip();
    #[cfg(not(feature = "plus"))]
    let steps = Vec::<BTreeSet<usize>>::new();
    let no_steps = BTreeSet::new();
    let kept = series
        .iter()
        .enumerate()
        .map(|(line, series)| {
            kept_points(series, &own, steps.get(line).unwrap_or(&no_steps), limit)
        })
        .collect::<Vec<_>>();
    let used = series
        .iter()
        .zip(&kept)
        .flat_map(|(series, kept)| match kept {
            Some(kept) => kept.clone(),
            None => present(series),
        })
        .collect::<BTreeSet<_>>();
    if kept.iter().all(Option::is_none) && used.len() == json.x.len() {
        return Thinned {
            points: json,
            reports,
            series,
            #[cfg(feature = "plus")]
            changepoints,
        };
    }
    let position = used
        .iter()
        .enumerate()
        .map(|(position, point)| (*point, position))
        .collect::<HashMap<_, _>>();
    let (points, reports) = keep_points(json, &reports, &used);
    let series = series
        .into_iter()
        .zip(kept)
        .map(|(series, kept)| match kept {
            Some(kept) => {
                let index = kept
                    .iter()
                    .filter_map(|point| position.get(point).copied().map(to_index))
                    .collect();
                keep_series(series, &kept, Some(index))
            },
            None => keep_series(series, &used.iter().copied().collect::<Vec<_>>(), None),
        })
        .collect();
    Thinned {
        points,
        reports,
        series,
        #[cfg(feature = "plus")]
        changepoints,
    }
}

/// The points a series has a value at.
fn present(series: &JsonConsoleSeries) -> Vec<usize> {
    series
        .y
        .iter()
        .enumerate()
        .filter_map(|(point, y)| y.is_some().then_some(point))
        .collect()
}

/// The points a thinned series keeps, or `None` when it fits.
fn kept_points(
    series: &JsonConsoleSeries,
    own: &BTreeSet<usize>,
    steps: &BTreeSet<usize>,
    limit: usize,
) -> Option<Vec<usize>> {
    let values = present(series);
    if values.len() <= limit {
        return None;
    }
    let stretches = limit.div_euclid(2).max(1);
    let mut kept = BTreeSet::new();
    for stretch in 0..stretches {
        let bound = |stretch: usize| {
            stretch
                .saturating_mul(values.len())
                .checked_div(stretches)
                .unwrap_or_default()
        };
        let Some(points) = values.get(bound(stretch)..bound(stretch + 1)) else {
            continue;
        };
        let value = |point: &usize| series.y.get(*point).copied().flatten();
        let mut lowest: Option<(usize, f64)> = None;
        let mut highest: Option<(usize, f64)> = None;
        for point in points {
            let Some(value) = value(point) else {
                continue;
            };
            if lowest.is_none_or(|(_, low)| value < low) {
                lowest = Some((*point, value));
            }
            if highest.is_none_or(|(_, high)| value > high) {
                highest = Some((*point, value));
            }
        }
        kept.extend(lowest.into_iter().chain(highest).map(|(point, _)| point));
    }
    kept.extend(series.alerts.iter().map(|alert| alert.index as usize));
    kept.extend(
        own.iter()
            .chain(steps)
            .copied()
            .filter(|point| values.binary_search(point).is_ok()),
    );
    Some(kept.into_iter().collect())
}

/// The shared x and its reports table on only the points in `used`.
fn keep_points(
    json: JsonConsolePoints,
    reports: &[JsonConsolePointReport],
    used: &BTreeSet<usize>,
) -> (JsonConsolePoints, Vec<JsonConsolePointReport>) {
    let JsonConsolePoints {
        x,
        report,
        iteration,
    } = json;
    let mut table = Vec::new();
    let mut table_index = HashMap::new();
    let mut points = JsonConsolePoints::default();
    let mut iterations = Vec::new();
    for point in used {
        let (Some(x), Some(report_index)) = (x.get(*point), report.get(*point)) else {
            continue;
        };
        let Some(entry) = reports.get(*report_index as usize) else {
            continue;
        };
        let new_index = *table_index.entry(*report_index).or_insert_with(|| {
            table.push(entry.clone());
            to_index(table.len() - 1)
        });
        points.x.push(*x);
        points.report.push(new_index);
        if let Some(iteration) = iteration
            .as_ref()
            .and_then(|iteration| iteration.get(*point))
        {
            iterations.push(*iteration);
        }
    }
    if iterations.iter().any(|iteration| iteration.0 != 0) {
        points.iteration = Some(iterations);
    }
    (points, table)
}

/// A series on only the given points, with its alerts pointing into the columns
/// that remain.
fn keep_series(
    series: JsonConsoleSeries,
    points: &[usize],
    index: Option<Vec<u32>>,
) -> JsonConsoleSeries {
    let JsonConsoleSeries {
        index: _,
        y,
        baseline,
        lower,
        upper,
        alerts,
    } = series;
    let keep = |column: Vec<Option<f64>>| {
        points
            .iter()
            .map(|point| column.get(*point).copied().flatten())
            .collect::<Vec<_>>()
    };
    let alerts = alerts
        .into_iter()
        .filter_map(|alert| {
            let position = points.binary_search(&(alert.index as usize)).ok()?;
            Some(JsonConsoleAlertPoint {
                index: to_index(position),
                ..alert
            })
        })
        .collect();
    JsonConsoleSeries {
        index,
        y: keep(y),
        baseline: baseline.map(keep),
        lower: lower.map(keep),
        upper: upper.map(keep),
        alerts,
    }
}

#[cfg(test)]
mod tests {
    use super::{Limits, SeriesBuilder};

    fn upper(upper_limit: Option<f64>) -> Limits {
        Limits {
            baseline: None,
            lower_limit: None,
            upper_limit,
        }
    }

    // Kills: a counterpart's limits drawn over the followed threshold's own boundary at a
    // point that has both, in either order the rows come in, even where the followed
    // threshold's boundary has no limits yet.
    #[test]
    fn followed_limits_win_over_a_counterparts() {
        let mut builder = SeriesBuilder::new(3);
        builder.counterpart_limits(0, upper(Some(1.0)));
        builder.limits(0, upper(Some(2.0)), None);
        builder.limits(1, upper(Some(2.0)), None);
        builder.counterpart_limits(1, upper(Some(1.0)));
        builder.limits(2, upper(None), None);
        builder.counterpart_limits(2, upper(Some(1.0)));
        assert_eq!(
            builder.build().upper,
            Some(vec![Some(2.0), Some(2.0), None])
        );
    }
}
