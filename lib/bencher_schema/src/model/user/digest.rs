//! The daily alert digest: the users it is due for at a wake, and the alerts and changepoints it
//! lists for each.

use std::{cmp::Ordering, collections::HashMap};

use bencher_json::{
    AlertDigest, AlertUuid, BenchmarkName, BranchName, DateTime, GitHash, MetricName, ParameterSet,
    ProjectSlug, ProjectUuid, ResourceName, Scale, UnsubscribeScope, VersionUuid,
    project::{alert::AlertStatus, boundary::BoundaryLimit, head::VersionNumber},
};
use bencher_token::{TokenError, TokenKey};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _, OptionalExtension as _,
    QueryDsl as _, RunQueryDsl as _,
    connection::DefaultLoadingMode,
    dsl::{count_star, sql},
    sql_types::{BigInt, Bool},
};
use url::Url;

use super::{QueryUser, UserId, gets_alert_emails};
use crate::{
    context::{AlertDigestBody, Body, DbConnection, Message, list_unsubscribe_url},
    macros::sql::max,
    model::project::{
        ProjectId,
        branch::version::VersionId,
        report::whole_report,
        threshold::{
            alert::{AlertId, archived_filter},
            changepoint::{CONFIRMED, ChangepointId, ChangepointState},
        },
    },
    schema,
};

/// The most new alerts a project lists.
const MAX_ALERTS: usize = 8;
/// The most versions a project lists new changepoints at.
const MAX_VERSIONS: usize = 8;
/// The most changes a version lists.
const MAX_CHANGES: usize = 3;
/// The most projects that 1 statement of a selection names, each as 1 of the 32,766 variables that
/// SQLite takes.
const MAX_PROJECTS: usize = 1024;
/// How long before the send a window ends: a report takes its time when its upload starts, so an
/// upload still running at the send dates its alerts inside the window that just ended.
const GRACE: chrono::Duration = chrono::Duration::hours(1);
/// How long an email's unsubscribe link works, in seconds: a year.
pub(crate) const UNSUBSCRIBE_TTL: u32 = 365 * 24 * 60 * 60;

/// A user whose digest is due, and the window it covers.
#[derive(Debug, Clone)]
pub struct DueDigest {
    pub user: QueryUser,
    pub window: DigestWindow,
}

impl DueDigest {
    /// Every user whose digest is due at `now`. A user who cannot be read is an error of their own.
    pub fn all(
        conn: &mut DbConnection,
        now: DateTime,
    ) -> diesel::QueryResult<Vec<diesel::QueryResult<Self>>> {
        Ok(recipients()
            .order(schema::user::id)
            .load_iter::<QueryUser, DefaultLoadingMode>(conn)?
            .filter_map(|user| {
                user.map(|user| DigestWindow::due(&user, now).map(|window| Self { user, window }))
                    .transpose()
            })
            .collect())
    }

    /// The digest, with what it lists.
    pub fn select(self, conn: &mut DbConnection) -> diesel::QueryResult<Digest> {
        let Self { user, window } = self;
        let projects = DigestProject::select(conn, user.id, window)?;
        Ok(Digest {
            user,
            window,
            projects,
        })
    }
}

/// A user whose digest is due, the window it covers, and the projects it lists.
#[derive(Debug, Clone)]
pub struct Digest {
    pub user: QueryUser,
    pub window: DigestWindow,
    /// Only the projects with a new alert or a new changepoint, so empty on a day with neither.
    pub projects: Vec<DigestProject>,
}

impl Digest {
    /// Whether the user still gets the digest, at the email they had when it was selected.
    pub fn is_wanted(&self, conn: &mut DbConnection) -> diesel::QueryResult<bool> {
        recipients()
            .filter(schema::user::id.eq(self.user.id))
            .filter(schema::user::email.eq(&self.user.email))
            .select(schema::user::id)
            .first::<UserId>(conn)
            .optional()
            .map(|user| user.is_some())
    }

    /// The email of the digest, with a link that turns it off.
    pub fn message(
        &self,
        console_url: &Url,
        token_key: &TokenKey,
        now: DateTime,
    ) -> Result<Message, TokenError> {
        let Self { user, projects, .. } = self;
        let token =
            token_key.new_unsubscribe(now, UNSUBSCRIBE_TTL, user.uuid, UnsubscribeScope::Digest)?;
        let body = AlertDigestBody::new(console_url, &user.slug, projects.clone(), &token, now);
        Ok(Message {
            to_name: None,
            to_email: user.email.to_string(),
            subject: Some(body.subject()),
            list_unsubscribe: Some(list_unsubscribe_url(console_url, &token)),
            body: Some(Body::AlertDigest(body)),
        })
    }

    /// Move the user's mark to the end of the window, unless a return to the digest, an unlock, or
    /// a verification has already moved it later.
    pub fn mark(&self, conn: &mut DbConnection) -> diesel::QueryResult<()> {
        diesel::update(schema::user::table.filter(schema::user::id.eq(self.user.id)))
            .set(
                schema::user::digest_through.eq(max(schema::user::digest_through, self.window.end)),
            )
            .execute(conn)
            .map(drop)
    }
}

/// The users who get the digest.
#[diesel::dsl::auto_type]
fn recipients() -> _ {
    let daily: AlertDigest = AlertDigest::Daily;
    schema::user::table
        .filter(schema::user::digest.eq(daily))
        .filter(gets_alert_emails())
}

/// The alerts created in `[start, end)` are new.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DigestWindow {
    pub start: DateTime,
    pub end: DateTime,
}

impl DigestWindow {
    /// The window from the user's mark to the grace before their latest send at or before
    /// `now`, unless the mark has already reached it.
    fn due(user: &QueryUser, now: DateTime) -> Option<Self> {
        let end = user.time_zone.struck(user.digest_hour, now)? - GRACE;
        (user.digest_through.timestamp() < end.timestamp()).then_some(Self {
            start: user.digest_through,
            end,
        })
    }
}

#[derive(Debug, Clone)]
pub struct DigestProject {
    pub uuid: ProjectUuid,
    pub slug: ProjectSlug,
    pub name: ResourceName,
    /// The worst of the new alerts, worst first.
    pub alerts: Vec<DigestAlert>,
    /// The new alerts past the ones listed.
    pub more: u32,
    /// The active alerts created before the window.
    pub outstanding: u32,
    /// The versions that the new changepoints stepped at, worst first.
    pub versions: Vec<DigestVersion>,
    /// The versions with a new changepoint past the ones listed.
    pub more_versions: u32,
    /// The new changepoints at every version, listed or not.
    pub changepoints: u32,
}

impl DigestProject {
    /// Each project of each organization the user belongs to that has a new alert or a new
    /// changepoint, by name.
    fn select(
        conn: &mut DbConnection,
        user: UserId,
        window: DigestWindow,
    ) -> diesel::QueryResult<Vec<Self>> {
        let projects = schema::project::table
            .inner_join(schema::organization::table.inner_join(schema::organization_role::table))
            .filter(schema::organization_role::user_id.eq(user))
            .filter(schema::organization::deleted.is_null())
            .filter(schema::project::deleted.is_null())
            .order((schema::project::name, schema::project::id))
            .select((
                schema::project::id,
                schema::project::uuid,
                schema::project::slug,
                schema::project::name,
            ))
            .load::<ProjectRow>(conn)?;
        let mut listed = Vec::new();
        for projects in projects.chunks(MAX_PROJECTS) {
            listed.extend(Self::select_from(conn, projects, window)?);
        }
        Ok(listed)
    }

    /// Those of `projects` that have a new alert or a new changepoint, in the same order.
    fn select_from(
        conn: &mut DbConnection,
        projects: &[ProjectRow],
        window: DigestWindow,
    ) -> diesel::QueryResult<Vec<Self>> {
        let project_ids = projects.iter().map(|(id, ..)| *id).collect::<Vec<_>>();
        let mut new_alerts = RankedAlert::select_new(conn, &project_ids, window)?;
        let mut new_versions = NewChangepoint::select_new(conn, &project_ids, window)?
            .into_iter()
            .map(|(project_id, changepoints)| (project_id, Versions::group(changepoints)))
            .collect::<HashMap<_, _>>();
        if new_alerts.is_empty() && new_versions.is_empty() {
            return Ok(Vec::new());
        }
        let with_new = new_alerts.keys().copied().collect::<Vec<_>>();
        let outstanding = if with_new.is_empty() {
            HashMap::new()
        } else {
            count_outstanding(conn, &with_new, window.start)?
        };
        let listed = new_versions
            .values()
            .flat_map(|versions| versions.listed.iter().map(|(id, _)| *id))
            .collect::<Vec<_>>();
        let first_measured = if listed.is_empty() {
            HashMap::new()
        } else {
            first_measured(conn, &listed)?
        };

        Ok(projects
            .iter()
            .filter_map(|(id, uuid, slug, name)| {
                let alerts = new_alerts.remove(id);
                let versions = new_versions.remove(id);
                if alerts.is_none() && versions.is_none() {
                    return None;
                }
                let mut alerts = alerts.unwrap_or_default();
                alerts.sort_by(RankedAlert::worst_first);
                let more = saturate(alerts.len().saturating_sub(MAX_ALERTS));
                let Versions {
                    listed,
                    more: more_versions,
                    changepoints,
                } = versions.unwrap_or_default();
                Some(Self {
                    uuid: *uuid,
                    slug: slug.clone(),
                    name: name.clone(),
                    alerts: alerts
                        .into_iter()
                        .take(MAX_ALERTS)
                        .map(|ranked| ranked.alert)
                        .collect(),
                    more,
                    outstanding: outstanding.get(id).copied().unwrap_or_default(),
                    versions: listed
                        .into_iter()
                        .map(|(version_id, mut version)| {
                            version.first_measured = first_measured.get(&version_id).copied();
                            version
                        })
                        .collect(),
                    more_versions,
                    changepoints,
                })
            })
            .collect())
    }
}

type ProjectRow = (ProjectId, ProjectUuid, ProjectSlug, ResourceName);

#[derive(Debug, Clone)]
pub struct DigestAlert {
    pub uuid: AlertUuid,
    pub benchmark: BenchmarkName,
    /// The parameters of the alert's variant.
    pub parameters: ParameterSet,
    pub measure: ResourceName,
    pub metric: MetricName,
    /// The measure's units, which its value and limit print in.
    pub units: ResourceName,
    /// The units they print in besides those.
    pub scale: Scale,
    pub branch: BranchName,
    pub testbed: ResourceName,
    pub value: f64,
    pub lower_limit: Option<f64>,
    pub upper_limit: Option<f64>,
    /// The side of the limit the value crossed.
    pub side: BoundaryLimit,
    pub created: DateTime,
}

impl DigestAlert {
    /// The limit the value crossed.
    pub fn limit(&self) -> Option<f64> {
        match self.side {
            BoundaryLimit::Lower => self.lower_limit,
            BoundaryLimit::Upper => self.upper_limit,
        }
    }
}

/// A new alert, with what breaks the last tie in its rank.
struct RankedAlert {
    id: AlertId,
    alert: DigestAlert,
}

impl RankedAlert {
    /// The new alerts of each project that has any.
    fn select_new(
        conn: &mut DbConnection,
        project_ids: &[ProjectId],
        window: DigestWindow,
    ) -> diesel::QueryResult<HashMap<ProjectId, Vec<Self>>> {
        digest_alerts()
            .filter(schema::alert::project_id.eq_any(project_ids))
            .filter(schema::alert::created.ge(window.start))
            .filter(schema::alert::created.lt(window.end))
            // Keeps SQLite off the status index, which would read every active alert the project
            // has, and on the creation index, which reads only the window.
            .filter((schema::alert::status + 0).eq(AlertStatus::Active))
            .filter(archived_filter(None))
            .filter(sql::<Bool>(&whole_report("alert.report_id")))
            .select((
                schema::alert::project_id,
                schema::alert::id,
                schema::alert::uuid,
                schema::benchmark::name,
                schema::variant::parameters,
                schema::measure::name,
                schema::metric::name,
                schema::measure::units,
                schema::measure::scale,
                schema::branch::name,
                schema::testbed::name,
                schema::metric::value,
                schema::boundary::lower_limit,
                schema::boundary::upper_limit,
                schema::alert::boundary_limit,
                schema::alert::created,
            ))
            .load::<NewAlertRow>(conn)
            .map(|rows| {
                rows.into_iter().fold(
                    HashMap::<ProjectId, Vec<Self>>::new(),
                    |mut new_alerts, row| {
                        let (project_id, ranked) = Self::from_row(row);
                        new_alerts.entry(project_id).or_default().push(ranked);
                        new_alerts
                    },
                )
            })
    }

    fn from_row(row: NewAlertRow) -> (ProjectId, Self) {
        let (
            project_id,
            id,
            uuid,
            benchmark,
            parameters,
            measure,
            metric,
            units,
            scale,
            branch,
            testbed,
            value,
            lower_limit,
            upper_limit,
            side,
            created,
        ) = row;
        let alert = DigestAlert {
            uuid,
            benchmark,
            parameters,
            measure,
            metric,
            units,
            scale,
            branch,
            testbed,
            value,
            lower_limit,
            upper_limit,
            side,
            created,
        };
        (project_id, Self { id, alert })
    }

    /// Worst first by how far past its limit the alert landed, then the older, then the one
    /// written first.
    fn worst_first(a: &Self, b: &Self) -> Ordering {
        b.distance()
            .total_cmp(&a.distance())
            .then_with(|| {
                a.alert
                    .created
                    .timestamp()
                    .cmp(&b.alert.created.timestamp())
            })
            .then_with(|| a.id.cmp(&b.id))
    }

    /// How far past its limit the alert landed, relative to the limit, so that alerts in
    /// different units compare. A value past a limit of 0 is infinitely far.
    fn distance(&self) -> f64 {
        let value = self.alert.value;
        self.alert.limit().map_or(f64::NEG_INFINITY, |limit| {
            (value - limit).abs() / limit.abs()
        })
    }
}

type NewAlertRow = (
    ProjectId,
    AlertId,
    AlertUuid,
    BenchmarkName,
    ParameterSet,
    ResourceName,
    MetricName,
    ResourceName,
    Scale,
    BranchName,
    ResourceName,
    f64,
    Option<f64>,
    Option<f64>,
    BoundaryLimit,
    DateTime,
);

/// The active alerts of each project created before `before`.
fn count_outstanding(
    conn: &mut DbConnection,
    project_ids: &[ProjectId],
    before: DateTime,
) -> diesel::QueryResult<HashMap<ProjectId, u32>> {
    alert_dimensions()
        .filter(schema::alert::project_id.eq_any(project_ids))
        .filter(schema::alert::status.eq(AlertStatus::Active))
        // Keeps SQLite off the creation index, which would read every alert the project ever
        // raised, and on the status index, which reads only the active ones: the first guard
        // takes the range on `created` away, and the second names a column the creation index
        // does not hold, so that index no longer covers the query.
        .filter((schema::alert::created + 0i64).lt(before))
        .filter(schema::alert::boundary_id.is_not_null())
        .filter(archived_filter(None))
        .filter(sql::<Bool>(&whole_report("alert.report_id")))
        .group_by(schema::alert::project_id)
        .select((schema::alert::project_id, count_star()))
        .load::<(ProjectId, i64)>(conn)
        .map(|counts| {
            counts
                .into_iter()
                .map(|(project_id, count)| (project_id, saturate(count)))
                .collect()
        })
}

/// Each alert joined to the dimensions it hangs off, its variant, and the value and limit it
/// crossed.
fn digest_alerts() -> DigestAlerts {
    alert_dimensions().inner_join(
        schema::boundary::table.inner_join(
            schema::metric::table.inner_join(
                schema::report_benchmark::table
                    .inner_join(schema::benchmark::table)
                    .inner_join(schema::variant::table),
            ),
        ),
    )
}

type DigestAlerts = diesel::dsl::InnerJoin<
    AlertDimensions,
    diesel::dsl::InnerJoin<
        schema::boundary::table,
        diesel::dsl::InnerJoin<
            schema::metric::table,
            diesel::dsl::InnerJoin<
                diesel::dsl::InnerJoin<schema::report_benchmark::table, schema::benchmark::table>,
                schema::variant::table,
            >,
        >,
    >,
>;

/// Each alert joined to the branch, testbed, and measure that can hide it.
fn alert_dimensions() -> AlertDimensions {
    schema::alert::table.inner_join(
        schema::threshold::table
            .inner_join(schema::branch::table)
            .inner_join(schema::testbed::table)
            .inner_join(schema::measure::table),
    )
}

type AlertDimensions = diesel::dsl::InnerJoin<
    schema::alert::table,
    diesel::dsl::InnerJoin<
        diesel::dsl::InnerJoin<
            diesel::dsl::InnerJoin<schema::threshold::table, schema::branch::table>,
            schema::testbed::table,
        >,
        schema::measure::table,
    >,
>;

// The changepoint a new one supersedes, and that one's version, which marks the new one as moved
// from it or as confirmed again at it.
diesel::alias!(
    schema::changepoint as predecessor: Predecessor,
    schema::version as predecessor_version: PredecessorVersion,
);

/// The new changepoints of a project at one version: one item of its digest.
#[derive(Debug, Clone)]
pub struct DigestVersion {
    pub uuid: VersionUuid,
    pub number: VersionNumber,
    pub hash: Option<GitHash>,
    /// How many lines stepped up, onto their upper side.
    pub up: u32,
    /// How many lines stepped down, onto their lower side.
    pub down: u32,
    /// The measures of the lines that stepped, each once, by name.
    pub measures: Vec<ResourceName>,
    /// The largest changes, largest first.
    pub changes: Vec<DigestChange>,
    /// When a report first measured the version, unless no report on it is left.
    pub first_measured: Option<DateTime>,
}

/// The step of one line at a version.
#[derive(Debug, Clone)]
pub struct DigestChange {
    pub benchmark: BenchmarkName,
    /// The parameters of the line's variant.
    pub parameters: ParameterSet,
    pub measure: ResourceName,
    pub metric: MetricName,
    /// The measure's units, which its means print in.
    pub units: ResourceName,
    /// The units they print in besides those.
    pub scale: Scale,
    pub branch: BranchName,
    pub testbed: ResourceName,
    pub mean_before: f64,
    pub mean_after: f64,
    /// The changepoint this one supersedes, unless it supersedes none or its version is gone.
    pub supersedes: Option<Supersedes>,
}

/// Where the withdrawn changepoint that a step supersedes was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Supersedes {
    /// At another version, which the step moved from.
    Moved {
        number: VersionNumber,
        hash: Option<GitHash>,
    },
    /// At the step's own version, where it was confirmed again.
    ConfirmedAgain,
}

impl DigestChange {
    /// How large the step is, relative to the mean before, so that steps in different units
    /// compare. A step from a mean of 0 is infinitely large.
    fn size(&self) -> f64 {
        let step = (self.mean_after - self.mean_before).abs();
        if step == 0.0 {
            0.0
        } else {
            step / self.mean_before.abs()
        }
    }
}

/// A new changepoint: an active one confirmed in the window.
struct NewChangepoint {
    id: ChangepointId,
    version: (VersionId, VersionUuid, VersionNumber, Option<GitHash>),
    change: DigestChange,
}

impl NewChangepoint {
    /// The new changepoints of each project that has any.
    fn select_new(
        conn: &mut DbConnection,
        project_ids: &[ProjectId],
        window: DigestWindow,
    ) -> diesel::QueryResult<HashMap<ProjectId, Vec<Self>>> {
        schema::changepoint::table
            .inner_join(schema::threshold::table.inner_join(schema::branch::table))
            .inner_join(schema::testbed::table)
            .inner_join(schema::measure::table)
            .inner_join(schema::benchmark::table)
            .inner_join(schema::variant::table)
            .inner_join(schema::version::table)
            .left_join(
                predecessor.on(schema::changepoint::supersedes_id
                    .eq(predecessor.field(schema::changepoint::id).nullable())),
            )
            .left_join(
                predecessor_version.on(predecessor_version
                    .field(schema::version::id)
                    .eq(predecessor.field(schema::changepoint::version_id))),
            )
            .filter(schema::changepoint::project_id.eq_any(project_ids))
            .filter(schema::changepoint::status.eq(ChangepointState::Active))
            // A changepoint's last write is at its confirmation or after it, so one confirmed in
            // the window was written at or after its start, and the project, status, and
            // modified index reads only those.
            .filter(schema::changepoint::modified.ge(window.start))
            .filter(sql::<BigInt>(CONFIRMED).ge(window.start))
            .filter(sql::<BigInt>(CONFIRMED).lt(window.end))
            .filter(archived_filter(None))
            .select((
                schema::changepoint::project_id,
                schema::changepoint::id,
                (
                    schema::version::id,
                    schema::version::uuid,
                    schema::version::number,
                    schema::version::hash,
                ),
                schema::benchmark::name,
                schema::variant::parameters,
                schema::measure::name,
                schema::changepoint::metric,
                schema::measure::units,
                schema::measure::scale,
                schema::branch::name,
                schema::testbed::name,
                schema::changepoint::mean_before,
                schema::changepoint::mean_after,
                predecessor_version
                    .fields((
                        schema::version::id,
                        schema::version::number,
                        schema::version::hash,
                    ))
                    .nullable(),
            ))
            .load::<NewChangepointRow>(conn)
            .map(|rows| {
                rows.into_iter().fold(
                    HashMap::<ProjectId, Vec<Self>>::new(),
                    |mut new_changepoints, row| {
                        let (project_id, changepoint) = Self::from_row(row);
                        new_changepoints
                            .entry(project_id)
                            .or_default()
                            .push(changepoint);
                        new_changepoints
                    },
                )
            })
    }

    fn from_row(row: NewChangepointRow) -> (ProjectId, Self) {
        let (
            project_id,
            id,
            version,
            benchmark,
            parameters,
            measure,
            metric,
            units,
            scale,
            branch,
            testbed,
            mean_before,
            mean_after,
            supersedes,
        ) = row;
        let change = DigestChange {
            benchmark,
            parameters,
            measure,
            metric,
            units,
            scale,
            branch,
            testbed,
            mean_before,
            mean_after,
            supersedes: supersedes.map(|(version_id, number, hash)| {
                if version_id == version.0 {
                    Supersedes::ConfirmedAgain
                } else {
                    Supersedes::Moved { number, hash }
                }
            }),
        };
        (
            project_id,
            Self {
                id,
                version,
                change,
            },
        )
    }

    /// Largest first, then the one written first.
    fn largest_first(a: &Self, b: &Self) -> Ordering {
        b.change
            .size()
            .total_cmp(&a.change.size())
            .then_with(|| a.id.cmp(&b.id))
    }
}

type NewChangepointRow = (
    ProjectId,
    ChangepointId,
    (VersionId, VersionUuid, VersionNumber, Option<GitHash>),
    BenchmarkName,
    ParameterSet,
    ResourceName,
    MetricName,
    ResourceName,
    Scale,
    BranchName,
    ResourceName,
    f64,
    f64,
    Option<(VersionId, VersionNumber, Option<GitHash>)>,
);

/// A project's new changepoints, grouped by version.
#[derive(Default)]
struct Versions {
    /// The worst versions, worst first, by id.
    listed: Vec<(VersionId, DigestVersion)>,
    /// The versions past the ones listed.
    more: u32,
    /// The new changepoints at every version.
    changepoints: u32,
}

impl Versions {
    /// Worst first by the largest step at each, then by more lines stepped, then the newer.
    fn group(new_changepoints: Vec<NewChangepoint>) -> Self {
        let changepoints = saturate(new_changepoints.len());
        let mut by_version = HashMap::<VersionId, Vec<NewChangepoint>>::new();
        for changepoint in new_changepoints {
            by_version
                .entry(changepoint.version.0)
                .or_default()
                .push(changepoint);
        }
        let mut versions = by_version
            .into_values()
            .map(|mut changepoints| {
                changepoints.sort_by(NewChangepoint::largest_first);
                changepoints
            })
            .collect::<Vec<_>>();
        versions.sort_by(|a, b| Self::worst_first(a, b));
        let more = saturate(versions.len().saturating_sub(MAX_VERSIONS));
        let listed = versions
            .into_iter()
            .take(MAX_VERSIONS)
            .filter_map(Self::version)
            .collect();
        Self {
            listed,
            more,
            changepoints,
        }
    }

    /// Two versions' changepoints, each largest first.
    fn worst_first(a: &[NewChangepoint], b: &[NewChangepoint]) -> Ordering {
        let largest = |changepoints: &[NewChangepoint]| {
            changepoints
                .first()
                .map_or(0.0, |changepoint| changepoint.change.size())
        };
        let number = |changepoints: &[NewChangepoint]| {
            changepoints
                .first()
                .map(|changepoint| (changepoint.version.2.0, changepoint.version.0))
        };
        largest(b)
            .total_cmp(&largest(a))
            .then_with(|| b.len().cmp(&a.len()))
            .then_with(|| number(b).cmp(&number(a)))
    }

    /// The item of one version's changepoints, largest first.
    fn version(changepoints: Vec<NewChangepoint>) -> Option<(VersionId, DigestVersion)> {
        let (id, uuid, number, hash) = changepoints.first()?.version.clone();
        let up = saturate(
            changepoints
                .iter()
                .filter(|changepoint| {
                    changepoint.change.mean_after > changepoint.change.mean_before
                })
                .count(),
        );
        let down = saturate(changepoints.len()).saturating_sub(up);
        let mut measures = changepoints
            .iter()
            .map(|changepoint| changepoint.change.measure.clone())
            .collect::<Vec<_>>();
        measures.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
        measures.dedup();
        let changes = changepoints
            .into_iter()
            .take(MAX_CHANGES)
            .map(|changepoint| changepoint.change)
            .collect();
        Some((
            id,
            DigestVersion {
                uuid,
                number,
                hash,
                up,
                down,
                measures,
                changes,
                first_measured: None,
            },
        ))
    }
}

/// When a report first measured each version, for those with a report.
fn first_measured(
    conn: &mut DbConnection,
    version_ids: &[VersionId],
) -> diesel::QueryResult<HashMap<VersionId, DateTime>> {
    schema::report::table
        .filter(schema::report::version_id.eq_any(version_ids))
        .group_by(schema::report::version_id)
        .select((
            schema::report::version_id,
            diesel::dsl::min(schema::report::start_time),
        ))
        .load::<(VersionId, Option<DateTime>)>(conn)
        .map(|rows| {
            rows.into_iter()
                .filter_map(|(version_id, start_time)| Some((version_id, start_time?)))
                .collect()
        })
}

fn saturate<N>(count: N) -> u32
where
    u32: TryFrom<N>,
{
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use bencher_changepoint::Changepoint;
    use bencher_json::{
        AlertDigest, AlertUuid, DateTime, Jwt, MetricName, ParameterSet, ProjectUuid,
        UnsubscribeScope, UsageAlert, UserUuid, VersionUuid,
        project::{alert::AlertStatus, boundary::BoundaryLimit, head::VersionNumber},
    };
    use bencher_token::{DEFAULT_SECRET_KEY, TokenKey};
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use pretty_assertions::assert_eq;

    use super::{Digest, DigestWindow, DueDigest, Supersedes};
    use crate::{
        context::{FmtBody as _, list_unsubscribe_url},
        macros::sql::last_insert_rowid,
        model::{
            organization::OrganizationId,
            project::{
                ProjectId,
                benchmark::BenchmarkId,
                branch::{BranchId, head::HeadId, version::VersionId},
                measure::MeasureId,
                testbed::TestbedId,
                threshold::{
                    ThresholdId,
                    boundary::BoundaryId,
                    changepoint::{
                        ChangepointId, ChangepointLine, ChangepointState, InsertChangepoint,
                        QueryChangepoint,
                    },
                    changepoint_scan::tests::confirmed_again,
                    model::ModelId,
                },
            },
            user::{QueryUser, UserId},
        },
        schema,
        test_util::{
            BranchIds, MEASURED_STEP, archive_benchmark, archive_measure, archive_testbed,
            create_branch_with_head, create_measure, create_model, create_named_metric,
            create_report, create_report_benchmark_for_variant, create_testbed, create_threshold,
            create_variant, create_version, get_empty_variant, scanned, setup_test_db,
        },
    };

    /// Each due user, with their window, and each project listed: its new alerts in order, how
    /// many more, and how many outstanding.
    type Summary = Vec<(
        UserId,
        DigestWindow,
        Vec<(ProjectUuid, Vec<AlertUuid>, u32, u32)>,
    )>;

    // The window is [start, end): an alert at its start is new, one at its end is not, and one
    // created between its end and the wake is neither new nor outstanding.
    #[test]
    fn window_holds_its_start_and_not_its_end() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let at_start = alert(
            &mut conn,
            &dims,
            start(),
            30.0,
            (BoundaryLimit::Upper, Some(5.0), Some(10.0)),
        );
        alert(&mut conn, &dims, end(), 30.0, upper(10.0));
        alert(&mut conn, &dims, end() + minutes(30), 30.0, upper(10.0));
        alert(&mut conn, &dims, start() - minutes(1), 30.0, upper(10.0));

        let digests = digests(&mut conn, now());
        assert_eq!(
            summary(&digests),
            vec![(user, window(), vec![(project_uuid, vec![at_start], 0, 1)])]
        );

        let listed = digests
            .first()
            .and_then(|digest| digest.projects.first())
            .and_then(|project| project.alerts.first())
            .unwrap();
        assert_eq!(listed.benchmark.to_string(), "main-benchmark");
        assert_eq!(listed.measure.to_string(), "main-measure");
        assert_eq!(listed.units.to_string(), "ns");
        assert_eq!(listed.scale.to_string(), SCALE);
        assert_eq!(listed.branch.to_string(), "main-branch");
        assert_eq!(listed.testbed.to_string(), "main-testbed");
        assert_eq!(
            (
                listed.value.to_bits(),
                listed.lower_limit.map(f64::to_bits),
                listed.upper_limit.map(f64::to_bits),
                listed.limit().map(f64::to_bits),
            ),
            (
                30.0f64.to_bits(),
                Some(5.0f64.to_bits()),
                Some(10.0f64.to_bits()),
                Some(10.0f64.to_bits())
            )
        );
        assert_eq!(listed.side, BoundaryLimit::Upper);
        assert_eq!(listed.created, start());
        let project = digests
            .first()
            .and_then(|digest| digest.projects.first())
            .unwrap();
        assert_eq!(project.name.to_string(), "Project");
        assert_eq!(project.slug.to_string(), project_uuid.to_string());
    }

    // An alert dismissed inside the window is no longer new.
    #[test]
    fn dismissed_alert_is_not_listed() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let active = alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));
        let dismissed = alert(&mut conn, &dims, start() + minutes(2), 90.0, upper(10.0));
        set_status(&mut conn, dismissed, AlertStatus::Dismissed);

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(user, window(), vec![(project_uuid, vec![active], 0, 0)])]
        );
    }

    // A job's report that is part written can still fail, and its failure clears its alerts, so the
    // digest neither lists nor counts them until the report is whole.
    #[cfg(feature = "plus")]
    #[test]
    fn a_part_written_jobs_alerts_wait_for_its_report() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let listed = alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));
        let part = alert(&mut conn, &dims, start() + minutes(2), 20.0, upper(10.0));
        alert(&mut conn, &dims, start() - minutes(1), 30.0, upper(10.0));
        let part_before = alert(&mut conn, &dims, start() - minutes(2), 30.0, upper(10.0));
        let spec = crate::test_util::create_spec(
            &mut conn,
            crate::test_util::CreateSpecArgs {
                uuid: &uuid(),
                name: "spec",
                slug: "spec",
                os: "linux",
                architecture: "x86_64",
                cpu: 1,
                memory: 1,
                disk: 1,
                network: false,
            },
        );
        let reports = [part, part_before].map(|alert| {
            let report_id = schema::alert::table
                .filter(schema::alert::uuid.eq(alert))
                .select(schema::alert::report_id)
                .first(&mut conn)
                .unwrap();
            crate::test_util::create_job(
                &mut conn,
                crate::test_util::JobFixture {
                    project_id: project,
                    organization_id: organization,
                    report_id,
                    spec_id: spec,
                },
                bencher_json::JobStatus::Completed,
            );
            report_id
        });

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(user, window(), vec![(project_uuid, vec![listed], 0, 1)])]
        );

        for report_id in reports {
            diesel::insert_into(schema::job_duration_by_report::table)
                .values((
                    schema::job_duration_by_report::report_id.eq(report_id),
                    schema::job_duration_by_report::job_duration.eq(60),
                ))
                .execute(&mut conn)
                .unwrap();
        }
        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(
                user,
                window(),
                vec![(project_uuid, vec![listed, part], 0, 2)]
            )]
        );
    }

    // A user gets every project of every organization they belong to, in one digest, and no
    // project of an organization they do not.
    #[test]
    fn user_in_two_organizations_gets_both() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let mut listed = Vec::new();
        for name in ["Project A", "Project B"] {
            let organization = organization(&mut conn);
            member(&mut conn, user, organization);
            let (project, project_uuid) = project(&mut conn, organization, name);
            let dims = dims(&mut conn, project, "main");
            let alert = alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));
            listed.push((project_uuid, vec![alert], 0, 0));
        }
        let other = organization(&mut conn);
        let (project, _) = project(&mut conn, other, "Project C");
        let dims = dims(&mut conn, project, "main");
        alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(user, window(), listed)]
        );
    }

    // A user gets the news of every project, by name, however many projects they have.
    // Kills a statement with a variable for each project of its user, since SQLite takes 32,766.
    #[test]
    fn a_user_with_very_many_projects_gets_the_news_of_each() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        diesel::sql_query(
            "INSERT INTO project (uuid, organization_id, name, slug, visibility, created, modified)
            WITH RECURSIVE quiet (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM quiet WHERE n < 32766)
            SELECT printf('00000000-0000-4000-8000-%012d', n), ?, printf('Quiet %05d', n),
                printf('quiet-%05d', n), 0, 0, 0
            FROM quiet",
        )
        .bind::<diesel::sql_types::Integer, _>(organization)
        .execute(&mut conn)
        .unwrap();

        let listed = ["A project", "Quiet 16383 and a half", "Z project"]
            .into_iter()
            .map(|name| {
                let (project, project_uuid) = project(&mut conn, organization, name);
                let dims = dims(&mut conn, project, "main");
                alert(&mut conn, &dims, start() - minutes(1), 30.0, upper(10.0));
                let new = alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));
                (project_uuid, vec![new], 0, 1)
            })
            .collect();

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(user, window(), listed)]
        );
    }

    // A deleted project, and every project of a deleted organization, is left out.
    #[test]
    fn deleted_projects_are_left_out() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let deleted_organization = organization(&mut conn);
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        member(&mut conn, user, deleted_organization);
        let (live, live_uuid) = project(&mut conn, organization, "Live");
        let (deleted, _) = project(&mut conn, organization, "Deleted");
        let (orphaned, _) = project(&mut conn, deleted_organization, "Orphaned");
        let mut listed = Vec::new();
        for project in [live, deleted, orphaned] {
            let dims = dims(&mut conn, project, "main");
            listed.push(alert(
                &mut conn,
                &dims,
                start() + minutes(1),
                30.0,
                upper(10.0),
            ));
        }
        diesel::update(schema::project::table.filter(schema::project::id.eq(deleted)))
            .set(schema::project::deleted.eq(Some(DateTime::TEST)))
            .execute(&mut conn)
            .unwrap();
        diesel::update(
            schema::organization::table.filter(schema::organization::id.eq(deleted_organization)),
        )
        .set(schema::organization::deleted.eq(Some(DateTime::TEST)))
        .execute(&mut conn)
        .unwrap();

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(
                user,
                window(),
                vec![(live_uuid, listed.into_iter().take(1).collect(), 0, 0)]
            )]
        );
    }

    // A project with no members has nobody to tell.
    #[test]
    fn unclaimed_project_reaches_nobody() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let unclaimed = organization(&mut conn);
        let (project, _) = project(&mut conn, unclaimed, "Unclaimed");
        let dims = dims(&mut conn, project, "main");
        alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(user, window(), Vec::new())]
        );
    }

    // A user who opted out, a locked user, and one with no verified email get no digest, even with
    // new alerts.
    #[test]
    fn never_locked_and_unverified_are_not_due() {
        let mut conn = setup_test_db();
        let organization = organization(&mut conn);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let new = alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));
        let daily = user(&mut conn, "UTC", 14, start());
        let never = user(&mut conn, "UTC", 14, start());
        let locked = user(&mut conn, "UTC", 14, start());
        let unverified = user(&mut conn, "UTC", 14, start());
        for user in [daily, never, locked, unverified] {
            member(&mut conn, user, organization);
        }
        diesel::update(schema::user::table.filter(schema::user::id.eq(never)))
            .set(schema::user::digest.eq(AlertDigest::Never))
            .execute(&mut conn)
            .unwrap();
        diesel::update(schema::user::table.filter(schema::user::id.eq(locked)))
            .set(schema::user::locked.eq(true))
            .execute(&mut conn)
            .unwrap();
        set_email_verified(&mut conn, unverified, None);

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(daily, window(), vec![(project_uuid, vec![new], 0, 0)])]
        );
    }

    // The first digest after a user's email is verified has only the alerts since. A user whose
    // email was proved or is assumed gets every alert since their last digest, and loses none when
    // they sign in.
    // Kills a verification that keeps the mark of a user who had none, one that moves every mark,
    // one that takes an assumed email for none, and a digest that needs a proof.
    #[test]
    fn only_a_first_verification_moves_the_mark() {
        let mut conn = setup_test_db();
        let organization = organization(&mut conn);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let before = alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));
        let signed_in = start() + minutes(10);
        let after = alert(&mut conn, &dims, start() + minutes(20), 20.0, upper(10.0));
        let unverified = user(&mut conn, "UTC", 14, start());
        let verified = user(&mut conn, "UTC", 14, start());
        let assumed = user(&mut conn, "UTC", 14, start());
        let signed_out = user(&mut conn, "UTC", 14, start());
        set_email_verified(&mut conn, unverified, None);
        set_email_verified(&mut conn, assumed, Some(0));
        set_email_verified(&mut conn, signed_out, Some(0));
        member(&mut conn, signed_out, organization);
        for user in [unverified, verified, assumed] {
            member(&mut conn, user, organization);
            let email = QueryUser::get(&mut conn, user).unwrap().email;
            QueryUser::verify_email(&mut conn, user, &email, signed_in).unwrap();
        }

        let since = DigestWindow {
            start: signed_in,
            end: end(),
        };
        let all = vec![(project_uuid, vec![before, after], 0, 0)];
        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![
                (unverified, since, vec![(project_uuid, vec![after], 0, 1)]),
                (verified, window(), all.clone()),
                (assumed, window(), all.clone()),
                (signed_out, window(), all),
            ]
        );
    }

    // At most 8 alerts per project, worst first by how far past its limit each landed relative to
    // the limit, on either side. A limit of 0 is the worst. A tie goes to the older alert, then to
    // the one written first.
    #[test]
    fn project_lists_the_worst_8_and_counts_the_rest() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let at = |minute| start() + minutes(minute);
        // Written out of order, so that neither the order written nor the order created is the
        // order listed.
        let _one_hundredth = alert(&mut conn, &dims, at(1), 10.1, upper(10.0));
        let half_of_100 = alert(&mut conn, &dims, at(10), 150.0, upper(100.0));
        let half_older = alert(&mut conn, &dims, at(5), 15.0, upper(10.0));
        let twice = alert(&mut conn, &dims, at(2), 30.0, upper(10.0));
        let zero = alert(&mut conn, &dims, at(20), 5.0, upper(0.0));
        let _one_twentieth = alert(&mut conn, &dims, at(3), 10.5, upper(10.0));
        let half_later_written = alert(&mut conn, &dims, at(5), 15.0, upper(10.0));
        let three_tenths = alert(&mut conn, &dims, at(4), 13.0, upper(10.0));
        let thrice_below = alert(&mut conn, &dims, at(30), -40.0, lower(-10.0));
        let one_fifth = alert(&mut conn, &dims, at(6), 12.0, upper(10.0));
        let _one_tenth = alert(&mut conn, &dims, at(7), 11.0, upper(10.0));

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(
                user,
                window(),
                vec![(
                    project_uuid,
                    vec![
                        zero,
                        thrice_below,
                        twice,
                        half_older,
                        half_later_written,
                        half_of_100,
                        three_tenths,
                        one_fifth,
                    ],
                    3,
                    0
                )]
            )]
        );
    }

    // The outstanding count is the active alerts from before the window, and only a project with
    // a new alert carries one.
    #[test]
    fn outstanding_counts_only_beside_a_new_alert() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);

        let (busy, busy_uuid) = project(&mut conn, organization, "Busy");
        let busy_dims = dims(&mut conn, busy, "main");
        let new = alert(
            &mut conn,
            &busy_dims,
            start() + minutes(1),
            30.0,
            upper(10.0),
        );
        alert(
            &mut conn,
            &busy_dims,
            start() - minutes(1),
            30.0,
            upper(10.0),
        );
        alert(
            &mut conn,
            &busy_dims,
            start() - minutes(60 * 24 * 30),
            30.0,
            upper(10.0),
        );
        let dismissed = alert(
            &mut conn,
            &busy_dims,
            start() - minutes(2),
            30.0,
            upper(10.0),
        );
        set_status(&mut conn, dismissed, AlertStatus::Dismissed);
        let silenced = alert(
            &mut conn,
            &busy_dims,
            start() - minutes(3),
            30.0,
            upper(10.0),
        );
        set_status(&mut conn, silenced, AlertStatus::Silenced);

        let (quiet, _) = project(&mut conn, organization, "Quiet");
        let quiet_dims = dims(&mut conn, quiet, "main");
        for minute in 1..=3 {
            alert(
                &mut conn,
                &quiet_dims,
                start() - minutes(minute),
                30.0,
                upper(10.0),
            );
        }

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(user, window(), vec![(busy_uuid, vec![new], 0, 2)])]
        );
    }

    // An alert on an archived branch, testbed, or measure is neither listed nor counted
    // outstanding, as on the console's alert list. An archived benchmark hides nothing.
    #[test]
    fn archived_dimensions_hide_their_alerts() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");

        let live = dims(&mut conn, project, "live");
        let new = alert(&mut conn, &live, start() + minutes(1), 30.0, upper(10.0));
        alert(&mut conn, &live, start() - minutes(1), 30.0, upper(10.0));
        let [branch, testbed, measure] = ["branch", "testbed", "measure"].map(|name| {
            let archived = dims(&mut conn, project, name);
            alert(
                &mut conn,
                &archived,
                start() + minutes(2),
                90.0,
                upper(10.0),
            );
            alert(
                &mut conn,
                &archived,
                start() - minutes(2),
                90.0,
                upper(10.0),
            );
            archived
        });
        archive_branch(&mut conn, branch.branch);
        archive_testbed(&mut conn, testbed.testbed);
        archive_measure(&mut conn, measure.measure);

        let benchmark = dims(&mut conn, project, "benchmark");
        let on_archived_benchmark = alert(
            &mut conn,
            &benchmark,
            start() + minutes(2),
            90.0,
            upper(10.0),
        );
        alert(
            &mut conn,
            &benchmark,
            start() - minutes(2),
            90.0,
            upper(10.0),
        );
        archive_benchmark(&mut conn, benchmark.benchmark);

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![(
                user,
                window(),
                vec![(project_uuid, vec![on_archived_benchmark, new], 0, 2)]
            )]
        );
    }

    // A user whose hour has not come today is measured from yesterday's send. A user whose mark
    // has reached the end of the window is not due. A mark 3 days old opens a 3 day window.
    #[test]
    fn due_users_and_their_windows() {
        let mut conn = setup_test_db();
        let later = user(&mut conn, "UTC", 15, utc(2027, 1, 13, 14, 0));
        let at_end = user(&mut conn, "UTC", 14, end());
        let past_end = user(&mut conn, "UTC", 14, end() + minutes(30));
        let three_days = user(&mut conn, "UTC", 14, utc(2027, 1, 12, 13, 0));
        let organization = organization(&mut conn);
        for user in [later, at_end, past_end, three_days] {
            member(&mut conn, user, organization);
        }
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let two_days_ago = alert(&mut conn, &dims, utc(2027, 1, 13, 15, 0), 30.0, upper(10.0));

        assert_eq!(
            summary(&digests(&mut conn, now())),
            vec![
                (
                    later,
                    DigestWindow {
                        start: utc(2027, 1, 13, 14, 0),
                        end: utc(2027, 1, 14, 14, 0),
                    },
                    vec![(project_uuid, vec![two_days_ago], 0, 0)]
                ),
                (
                    three_days,
                    DigestWindow {
                        start: utc(2027, 1, 12, 13, 0),
                        end: end(),
                    },
                    vec![(project_uuid, vec![two_days_ago], 0, 0)]
                ),
            ]
        );
    }

    // The send is the user's local hour: an hour the clocks skip sends when they resume, an hour
    // they repeat sends at its first pass, and a zone off by half an hour sends on the half hour.
    #[test]
    fn send_follows_the_local_clock() {
        let mut conn = setup_test_db();
        let long_ago = utc(2027, 1, 1, 0, 0);
        let new_york_2 = user(&mut conn, "America/New_York", 2, long_ago);
        let new_york_1 = user(&mut conn, "America/New_York", 1, long_ago);
        let kolkata_9 = user(&mut conn, "Asia/Kolkata", 9, long_ago);
        let mut ends = |now| {
            summary(&digests(&mut conn, now))
                .into_iter()
                .map(|(user, window, _)| (user, window.end))
                .collect::<Vec<_>>()
        };

        // 2027-03-14 springs forward from 02:00 EST to 03:00 EDT, which is 07:00 UTC.
        assert!(
            ends(utc(2027, 3, 14, 12, 0)).contains(&(new_york_2, utc(2027, 3, 14, 6, 0))),
            "02:00 that day sends at 03:00 EDT"
        );
        // 2027-11-07 falls back from 02:00 EDT to 01:00 EST, so 01:00 passes at 05:00 and at
        // 06:00 UTC.
        assert!(
            ends(utc(2027, 11, 7, 12, 0)).contains(&(new_york_1, utc(2027, 11, 7, 4, 0))),
            "01:00 that day sends at 01:00 EDT"
        );
        // 09:00 IST is 03:30 UTC.
        assert!(
            ends(now()).contains(&(kolkata_9, utc(2027, 1, 15, 2, 30))),
            "09:00 IST"
        );
    }

    // The digest's email goes to its user, with the one-click unsubscribe through the console's
    // relay, and the same token, which names the user and lasts a year, behind the body's link.
    // Kills a message that loses its headers, mints a token for anyone else or for another
    // lifetime, or links the body to another token.
    #[test]
    fn message_carries_an_unsubscribe_for_its_user() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, _) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        alert(&mut conn, &dims, start(), 30.0, upper(10.0));
        let digest = digests(&mut conn, now()).into_iter().next().unwrap();
        let console_url: url::Url = "https://bencher.example".parse().unwrap();
        let token_key =
            TokenKey::new("https://bencher.example/".to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let message = digest.message(&console_url, &token_key, now()).unwrap();
        assert_eq!(message.to_email, digest.user.email.to_string());
        assert_eq!(message.subject.as_deref(), Some("1 new alert in Bencher"));
        let list_unsubscribe = message.list_unsubscribe.clone().unwrap();
        let (key, token) = list_unsubscribe.query_pairs().next().unwrap();
        assert_eq!(key, "token");
        let token: Jwt = token.parse().unwrap();
        assert_eq!(list_unsubscribe, list_unsubscribe_url(&console_url, &token));
        let claims = token_key.validate_unsubscribe(&token, now()).unwrap();
        assert_eq!(claims.sub, digest.user.uuid);
        assert_eq!(claims.scope, UnsubscribeScope::Digest);
        let year = DateTime::try_from(now().timestamp() + 365 * 24 * 60 * 60).unwrap();
        token_key.validate_unsubscribe(&token, year).unwrap();
        let past_year = DateTime::try_from(year.timestamp() + 1).unwrap();
        token_key
            .validate_unsubscribe(&token, past_year)
            .unwrap_err();
        let text = message.to_string();
        assert!(
            text.contains(&format!(
                "\nUnsubscribe: https://bencher.example/auth/unsubscribe#token={}\n",
                token.as_ref()
            )),
            "{text}"
        );
    }

    // An alert carries its variant's parameters and its metric, which name its line in the email.
    // Kills a selection that drops either.
    #[test]
    fn an_alert_carries_its_variant_and_metric() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, _) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let parameters: ParameterSet = r#"{"size": 64, "warm": true}"#.parse().unwrap();
        let median: MetricName = "median".parse().unwrap();
        let plain = alert(&mut conn, &dims, start(), 30.0, upper(10.0));
        let varied = alert_on(
            &mut conn,
            &dims,
            Some(&parameters),
            &median,
            start(),
            20.0,
            upper(10.0),
        );

        let digests = digests(&mut conn, now());
        let lines = digests[0].projects[0]
            .alerts
            .iter()
            .map(|alert| (alert.uuid, alert.parameters.clone(), alert.metric.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            lines,
            [
                (plain, ParameterSet::default(), MetricName::value()),
                (varied, parameters, median),
            ]
        );
    }

    // A new changepoint is an active one confirmed in the window, by the scan that confirmed it:
    // one confirmed at the window's start is new, and one confirmed at its end, before its start,
    // or still a candidate is not. One created before the window and confirmed in it is new, and
    // so is one restored after the window, but not one confirmed before the window and restored
    // in it. A dismissed, silenced, or withdrawn changepoint is not new.
    // Kills a window read from a changepoint's creation or its last change, and a candidate or a
    // settled changepoint listed.
    #[test]
    fn new_changepoints_are_active_and_confirmed_in_the_window() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let mut next = 0;
        let mut at = |conn: &mut diesel::SqliteConnection, name: &str, percent: f64| {
            next += 1;
            let version = version(conn, &dims, next, None);
            (version, name.to_owned(), step(percent))
        };
        let confirmed_at_start = at(&mut conn, "at-start", 10.0);
        confirm(
            &mut conn,
            &dims,
            &confirmed_at_start,
            start() - minutes(60),
            start(),
        );
        let at_end = at(&mut conn, "at-end", 20.0);
        confirm(&mut conn, &dims, &at_end, start(), end());
        let before = at(&mut conn, "before", 30.0);
        confirm(
            &mut conn,
            &dims,
            &before,
            start() - minutes(60),
            start() - minutes(1),
        );
        let candidate = at(&mut conn, "candidate", 40.0);
        candidate_at(&mut conn, &dims, &candidate, start() + minutes(1));
        let created_long_ago = at(&mut conn, "created-long-ago", 50.0);
        confirm(
            &mut conn,
            &dims,
            &created_long_ago,
            start() - minutes(60 * 24 * 10),
            start() + minutes(60),
        );
        let restored_after = at(&mut conn, "restored-after", 60.0);
        let id = confirm(
            &mut conn,
            &dims,
            &restored_after,
            start(),
            start() + minutes(2),
        );
        restore(&mut conn, id, end() + minutes(30));
        let restored_inside = at(&mut conn, "restored-inside", 70.0);
        let id = confirm(
            &mut conn,
            &dims,
            &restored_inside,
            start() - minutes(60),
            start() - minutes(30),
        );
        restore(&mut conn, id, start() + minutes(30));
        for (name, percent, state) in [
            ("dismissed", 80.0, ChangepointState::Dismissed),
            ("silenced", 90.0, ChangepointState::Silenced),
            ("withdrawn", 100.0, ChangepointState::Withdrawn),
        ] {
            let settled = at(&mut conn, name, percent);
            let id = confirm(&mut conn, &dims, &settled, start(), start() + minutes(3));
            set_changepoint_state(&mut conn, id, state, start() + minutes(4));
        }

        assert_eq!(
            steps(&digests(&mut conn, now())),
            vec![(
                project_uuid,
                vec![
                    item(&mut conn, &restored_after),
                    item(&mut conn, &created_long_ago),
                    item(&mut conn, &confirmed_at_start),
                ],
                0,
                3
            )]
        );
    }

    // A changepoint that supersedes another is listed, and carries the version of the one it
    // supersedes, whether a digest listed that one or not:
    // - moved: its predecessor was confirmed before the window, so a digest listed it.
    // - lost: its predecessor was confirmed and withdrawn in the window, before any digest.
    // - chain: it moved twice, so it names the version of the last step it moved from.
    // - plain: it supersedes none, so it carries no version.
    // Kills a selection that skips a successor, drops the version it moved from, names the first
    // step of a chain, or names a version for a step that never moved.
    #[test]
    fn a_moved_step_lists_with_the_version_it_moved_from() {
        const HASH: &str = "1234567890abcdef1234567890abcdef12345678";
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start() - minutes(24 * 60));
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, _) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let mut next = 10;
        let mut at =
            |conn: &mut diesel::SqliteConnection, name: &str, percent: f64, hash: Option<&str>| {
                next += 1;
                let version = version(conn, &dims, next, hash);
                (version, name.to_owned(), step(percent))
            };
        let moved = |conn: &mut diesel::SqliteConnection,
                     to: &New,
                     predecessor: ChangepointId,
                     withdrawn: DateTime| {
            set_changepoint_state(conn, predecessor, ChangepointState::Withdrawn, withdrawn);
            let successor = confirm(conn, &dims, to, withdrawn, withdrawn + minutes(10));
            QueryChangepoint::supersede(conn, successor, Some(predecessor)).unwrap();
            successor
        };

        let listed = at(&mut conn, "listed", 10.0, Some(HASH));
        let listed_id = confirm(
            &mut conn,
            &dims,
            &listed,
            start() - minutes(120),
            start() - minutes(60),
        );
        let moved_on = at(&mut conn, "moved", 20.0, None);
        moved(&mut conn, &moved_on, listed_id, start() + minutes(30));

        let unlisted = at(&mut conn, "unlisted", 30.0, None);
        let unlisted_id = confirm(&mut conn, &dims, &unlisted, start(), start() + minutes(10));
        let lost = at(&mut conn, "lost", 40.0, None);
        moved(&mut conn, &lost, unlisted_id, start() + minutes(20));

        let first = at(&mut conn, "first", 50.0, None);
        let first_id = confirm(
            &mut conn,
            &dims,
            &first,
            start() - minutes(120),
            start() - minutes(60),
        );
        let second = at(&mut conn, "second", 60.0, None);
        let second_id = moved(&mut conn, &second, first_id, start() + minutes(30));
        let chain = at(&mut conn, "chain", 70.0, None);
        moved(&mut conn, &chain, second_id, start() + minutes(60));

        let plain = at(&mut conn, "plain", 80.0, None);
        confirm(&mut conn, &dims, &plain, start(), start() + minutes(10));

        assert_eq!(
            moves(&digests(&mut conn, now())),
            vec![
                ("plain".to_owned(), None),
                ("chain".to_owned(), Some(moved_from(16, None))),
                ("lost".to_owned(), Some(moved_from(13, None))),
                ("moved".to_owned(), Some(moved_from(11, Some(HASH)))),
            ]
        );
    }

    // A step that moves is listed again: the first wake lists a changepoint, and the second lists
    // the one that moved it, marked with the version it moved from. A changepoint withdrawn before
    // the first wake was never listed, and the second wake lists its move the same way.
    // Kills a selection that skips the move of a step a digest listed or of one it never did.
    #[test]
    fn a_step_that_moves_lists_again_across_wakes() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start() - minutes(24 * 60));
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let mut next = 0;
        let mut at = |conn: &mut diesel::SqliteConnection, name: &str, percent: f64| {
            next += 1;
            let version = version(conn, &dims, next, None);
            (version, name.to_owned(), step(percent))
        };
        let listed = at(&mut conn, "listed", 10.0);
        let listed_id = confirm(
            &mut conn,
            &dims,
            &listed,
            start() - minutes(180),
            start() - minutes(120),
        );
        let lost = at(&mut conn, "lost", 20.0);
        let lost_id = confirm(
            &mut conn,
            &dims,
            &lost,
            start() - minutes(180),
            start() - minutes(120),
        );
        set_changepoint_state(
            &mut conn,
            lost_id,
            ChangepointState::Withdrawn,
            start() + minutes(30),
        );

        let first = digests(&mut conn, now() - minutes(24 * 60));
        assert_eq!(
            steps(&first),
            vec![(project_uuid, vec![item(&mut conn, &listed)], 0, 1)]
        );
        assert_eq!(moves(&first), vec![("listed".to_owned(), None)]);
        for digest in &first {
            digest.mark(&mut conn).unwrap();
        }

        set_changepoint_state(
            &mut conn,
            listed_id,
            ChangepointState::Withdrawn,
            start() + minutes(120),
        );
        let mut moved = |conn: &mut diesel::SqliteConnection,
                         name: &str,
                         percent: f64,
                         predecessor: ChangepointId| {
            let to = at(conn, name, percent);
            let successor = confirm(
                conn,
                &dims,
                &to,
                start() + minutes(150),
                start() + minutes(180),
            );
            QueryChangepoint::supersede(conn, successor, Some(predecessor)).unwrap();
            to
        };
        let listed_moved = moved(&mut conn, "listed-moved", 30.0, listed_id);
        let lost_moved = moved(&mut conn, "lost-moved", 40.0, lost_id);

        let second = digests(&mut conn, now());
        assert_eq!(
            steps(&second),
            vec![(
                project_uuid,
                vec![item(&mut conn, &lost_moved), item(&mut conn, &listed_moved)],
                0,
                2
            )]
        );
        assert_eq!(
            moves(&second),
            vec![
                ("lost-moved".to_owned(), Some(moved_from(2, None))),
                ("listed-moved".to_owned(), Some(moved_from(1, None))),
            ]
        );
    }

    // A step withdrawn from its version, claimed by a candidate at the next version, that returns
    // before that candidate is confirmed, passes the claim to a new changepoint at its own version,
    // as the scan writes it. The digest lists that changepoint under its version as confirmed
    // again, not as moved from it, in both parts.
    // Kills a step confirmed again marked as moved, or with no mark.
    #[test]
    fn a_step_confirmed_again_at_its_version_is_marked_so() {
        let mut conn = confirmed_again().into_conn();
        let user = user(&mut conn, "UTC", 14, DateTime::TEST - minutes(60));
        let organization = schema::project::table
            .select(schema::project::organization_id)
            .first(&mut conn)
            .unwrap();
        member(&mut conn, user, organization);
        let wake = utc(2024, 7, 11, 14, 0);

        let digests = digests(&mut conn, wake);
        assert_eq!(
            moves(&digests),
            vec![("changepoint-0".to_owned(), Some(Supersedes::ConfirmedAgain))]
        );
        let console_url: url::Url = "https://bencher.example".parse().unwrap();
        let token_key =
            TokenKey::new("https://bencher.example/".to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let body = digests[0]
            .message(&console_url, &token_key, wake)
            .unwrap()
            .body
            .unwrap();
        let text = body.text();
        let html = body.html(&slog::Logger::root(slog::Discard, slog::o!()));
        let prefix = "  - changepoint-0, changepoint-0, main, changepoint-0: ";
        let changes = text
            .lines()
            .filter(|line| line.starts_with(prefix))
            .collect::<Vec<_>>();
        assert_eq!(changes.len(), 1, "{text}");
        assert!(changes[0].ends_with(", confirmed again"), "{text}");
        assert!(text.contains("\n- Version 20: "), "{text}");
        assert!(html.contains(", confirmed again</li>"), "{html}");
        assert!(!text.contains("moved from"), "{text}");
        assert!(!html.contains("moved from"), "{html}");
    }

    // Two equal changes at one version list the one written first first, though the other was
    // confirmed later and so is read first.
    // Kills a tie of equal changes broken by anything but the order they were written in.
    #[test]
    fn equal_changes_list_the_one_written_first_first() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let version = version(&mut conn, &dims, 1, None);
        let first = (version, "written-first".to_owned(), step(10.0));
        let second = (version, "written-second".to_owned(), step(10.0));
        confirm(
            &mut conn,
            &dims,
            &first,
            start() - minutes(60),
            start() + minutes(30),
        );
        confirm(
            &mut conn,
            &dims,
            &second,
            start() - minutes(60),
            start() + minutes(60),
        );

        assert_eq!(
            steps(&digests(&mut conn, now())),
            vec![(
                project_uuid,
                vec![(
                    version_uuid(&mut conn, version),
                    vec!["written-first".to_owned(), "written-second".to_owned()]
                )],
                0,
                2
            )]
        );
    }

    // A changepoint on an archived branch, testbed, or measure is left out, as on the console's
    // Changepoints list. An archived benchmark hides nothing.
    #[test]
    fn archived_dimensions_hide_their_changepoints() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let mut listed = Vec::new();
        for (number, name) in (1..).zip(["live", "branch", "testbed", "measure", "benchmark"]) {
            let dims = dims(&mut conn, project, name);
            let new = (
                version(&mut conn, &dims, number, None),
                name.to_owned(),
                step(f64::from(number)),
            );
            confirm(&mut conn, &dims, &new, start(), start() + minutes(1));
            match name {
                "branch" => archive_branch(&mut conn, dims.branch),
                "testbed" => archive_testbed(&mut conn, dims.testbed),
                "measure" => archive_measure(&mut conn, dims.measure),
                "benchmark" => {
                    archive_benchmark(&mut conn, dims.benchmark);
                    listed.push(new);
                },
                _ => listed.push(new),
            }
        }
        listed.reverse();

        let expected = listed
            .iter()
            .map(|new| item(&mut conn, new))
            .collect::<Vec<_>>();
        assert_eq!(
            steps(&digests(&mut conn, now())),
            vec![(project_uuid, expected, 0, 2)]
        );
    }

    // Each project lists only its own changepoints, a user only their organizations' projects,
    // and a user with no organization nothing.
    #[test]
    fn changepoints_reach_only_their_projects_members() {
        let mut conn = setup_test_db();
        let stranger = user(&mut conn, "UTC", 14, start());
        let user = user(&mut conn, "UTC", 14, start());
        let other = organization(&mut conn);
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let mut news = Vec::new();
        for (number, (organization, name)) in
            (1..).zip([(organization, "A"), (organization, "B"), (other, "C")])
        {
            let (project, project_uuid) = project(&mut conn, organization, name);
            let dims = dims(&mut conn, project, name);
            let new = (
                version(&mut conn, &dims, number, None),
                name.to_owned(),
                step(10.0),
            );
            confirm(&mut conn, &dims, &new, start(), start() + minutes(1));
            news.push((project_uuid, new));
        }

        let expected = news
            .iter()
            .take(2)
            .map(|(project_uuid, new)| (*project_uuid, vec![item(&mut conn, new)], 0, 1))
            .collect::<Vec<_>>();
        let digests = digests(&mut conn, now());
        assert_eq!(steps(&digests), expected);
        assert_eq!(
            summary(&digests)
                .into_iter()
                .map(|(user, window, projects)| (user, window, projects.len()))
                .collect::<Vec<_>>(),
            vec![(stranger, window(), 0), (user, window(), 2)]
        );
    }

    // A version's new changepoints are 1 item: how many lines stepped up and down, their measures
    // each once by name, and its 3 largest changes, largest first relative to the mean before, a
    // step from 0 the largest. Items go worst first by their largest change, then by more lines,
    // then the newer version.
    #[test]
    #[expect(clippy::too_many_lines, reason = "one version per rule of the order")]
    fn a_version_groups_its_changepoints_largest_first() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let latency = dims(&mut conn, project, "latency");
        let throughput = dims(&mut conn, project, "throughput");
        let x = version(
            &mut conn,
            &latency,
            1,
            Some("1234567890abcdef1234567890abcdef12345678"),
        );
        let y = version(&mut conn, &latency, 2, None);
        let z = version(&mut conn, &latency, 3, None);
        let w = version(&mut conn, &latency, 4, None);
        let mut minute = 0;
        let mut new = |conn: &mut diesel::SqliteConnection,
                       dims: &Dims,
                       version: VersionId,
                       name: &str,
                       (before, after): (f64, f64)| {
            minute += 1;
            let new = (version, name.to_owned(), (before, after));
            confirm(conn, dims, &new, start(), start() + minutes(minute));
        };
        new(&mut conn, &latency, x, "x-ten", step(10.0));
        new(&mut conn, &throughput, x, "x-halved", (100.0, 50.0));
        new(&mut conn, &latency, x, "x-thirty", step(30.0));
        new(&mut conn, &latency, x, "x-from-zero", (0.0, 5.0));
        new(&mut conn, &latency, y, "y", step(80.0));
        new(&mut conn, &latency, z, "z-one", step(80.0));
        new(&mut conn, &latency, z, "z-two", step(5.0));
        new(&mut conn, &latency, w, "w", step(80.0));

        let digests = digests(&mut conn, now());
        let uuid = |conn: &mut diesel::SqliteConnection, version| version_uuid(conn, version);
        assert_eq!(
            steps(&digests),
            vec![(
                project_uuid,
                vec![
                    (
                        uuid(&mut conn, x),
                        vec![
                            "x-from-zero".to_owned(),
                            "x-halved".to_owned(),
                            "x-thirty".to_owned()
                        ]
                    ),
                    (
                        uuid(&mut conn, z),
                        vec!["z-one".to_owned(), "z-two".to_owned()]
                    ),
                    (uuid(&mut conn, w), vec!["w".to_owned()]),
                    (uuid(&mut conn, y), vec!["y".to_owned()]),
                ],
                0,
                8
            )]
        );
        let listed = &digests.first().unwrap().projects.first().unwrap().versions;
        let first = listed.first().unwrap();
        assert_eq!(
            (
                first.number.0,
                first.hash.as_ref().map(ToString::to_string),
                first.up,
                first.down,
                first
                    .measures
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            ),
            (
                1,
                Some("1234567890abcdef1234567890abcdef12345678".to_owned()),
                3,
                1,
                vec![
                    "latency-measure".to_owned(),
                    "throughput-measure".to_owned()
                ]
            )
        );
        assert_eq!(
            first
                .changes
                .iter()
                .map(|change| {
                    (
                        change.benchmark.to_string(),
                        change.measure.to_string(),
                        change.units.to_string(),
                        change.scale.to_string(),
                        change.branch.to_string(),
                        change.testbed.to_string(),
                        change.mean_before.to_bits(),
                        change.mean_after.to_bits(),
                    )
                })
                .collect::<Vec<_>>(),
            [
                ("x-from-zero", "latency", 0.0f64, 5.0f64),
                ("x-halved", "throughput", 100.0, 50.0),
                ("x-thirty", "latency", 100.0, 130.0),
            ]
            .map(|(benchmark, dims, before, after)| {
                (
                    benchmark.to_owned(),
                    format!("{dims}-measure"),
                    "ns".to_owned(),
                    SCALE.to_owned(),
                    format!("{dims}-branch"),
                    format!("{dims}-testbed"),
                    before.to_bits(),
                    after.to_bits(),
                )
            })
        );
        assert_eq!(
            listed
                .iter()
                .map(|version| (version.up, version.down))
                .collect::<Vec<_>>(),
            [(3, 1), (2, 0), (1, 0), (1, 0)]
        );
    }

    // A change carries its line's variant parameters and metric name.
    #[test]
    fn a_change_carries_its_lines_variant_and_metric() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, _) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let new = (dims.version, "sized".to_owned(), step(10.0));
        let id = candidate_on(
            &mut conn,
            &dims,
            &new,
            start(),
            Some(r#"{"size": 64}"#),
            "median".parse().unwrap(),
        );
        assert_eq!(
            QueryChangepoint::confirm(&mut conn, id, scanned(&MEASURED_STEP), start() + minutes(1)),
            Ok(1)
        );

        let digests = digests(&mut conn, now());
        let change = digests
            .first()
            .and_then(|digest| digest.projects.first())
            .and_then(|project| project.versions.first())
            .and_then(|version| version.changes.first())
            .unwrap();
        assert_eq!(
            (
                change.parameters.tags().collect::<Vec<_>>(),
                change.metric.to_string()
            ),
            (vec!["size=64".to_owned()], "median".to_owned())
        );
    }

    // A project lists at most 8 versions, worst first, then counts the rest, and counts every new
    // changepoint, listed or not.
    #[test]
    fn a_project_lists_8_versions_and_counts_the_rest() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let mut news = Vec::new();
        for number in 1..=10 {
            let new = (
                version(&mut conn, &dims, number, None),
                format!("bench-{number}"),
                step(f64::from(number)),
            );
            confirm(
                &mut conn,
                &dims,
                &new,
                start(),
                start() + minutes(i64::from(number)),
            );
            news.push(new);
        }
        let smallest = news.first().unwrap().0;
        let again = (smallest, "bench-again".to_owned(), step(0.5));
        confirm(&mut conn, &dims, &again, start(), start() + minutes(11));

        let expected = news
            .iter()
            .rev()
            .take(8)
            .map(|new| item(&mut conn, new))
            .collect::<Vec<_>>();
        assert_eq!(
            steps(&digests(&mut conn, now())),
            vec![(project_uuid, expected, 2, 11)]
        );
    }

    // Each version carries when a report first measured it, its step's age, and none once no
    // report on it is left.
    #[test]
    fn each_version_carries_when_it_was_first_measured() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (project, _) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let measured = version(&mut conn, &dims, 1, None);
        let unmeasured = version(&mut conn, &dims, 2, None);
        let first = start() - minutes(60 * 24 * 47);
        for started in [first + minutes(60), first, first + minutes(120)] {
            let report = create_report(
                &mut conn,
                &uuid(),
                project,
                dims.head,
                measured,
                dims.testbed,
            );
            diesel::update(schema::report::table.filter(schema::report::id.eq(report)))
                .set(schema::report::start_time.eq(started))
                .execute(&mut conn)
                .unwrap();
        }
        let other = version(&mut conn, &dims, 3, None);
        let report = create_report(&mut conn, &uuid(), project, dims.head, other, dims.testbed);
        diesel::update(schema::report::table.filter(schema::report::id.eq(report)))
            .set(schema::report::start_time.eq(first - minutes(60)))
            .execute(&mut conn)
            .unwrap();
        confirm(
            &mut conn,
            &dims,
            &(measured, "measured".to_owned(), step(20.0)),
            start(),
            start() + minutes(1),
        );
        confirm(
            &mut conn,
            &dims,
            &(unmeasured, "unmeasured".to_owned(), step(10.0)),
            start(),
            start() + minutes(2),
        );

        let digests = digests(&mut conn, now());
        let versions = &digests.first().unwrap().projects.first().unwrap().versions;
        assert_eq!(
            versions
                .iter()
                .map(|version| version.first_measured)
                .collect::<Vec<_>>(),
            [Some(first), None]
        );
    }

    // A day with a new changepoint and no new alert lists the project, with no alerts and no
    // outstanding count, and a project with only alerts from before is not listed.
    #[test]
    fn a_day_with_only_changepoints_lists_their_project() {
        let mut conn = setup_test_db();
        let user = user(&mut conn, "UTC", 14, start());
        let organization = organization(&mut conn);
        member(&mut conn, user, organization);
        let (stepped, stepped_uuid) = project(&mut conn, organization, "Stepped");
        let stepped = dims(&mut conn, stepped, "stepped");
        alert(&mut conn, &stepped, start() - minutes(1), 30.0, upper(10.0));
        let new = (stepped.version, "stepped".to_owned(), step(10.0));
        confirm(&mut conn, &stepped, &new, start(), start() + minutes(1));
        let (quiet, _) = project(&mut conn, organization, "Quiet");
        let quiet = dims(&mut conn, quiet, "quiet");
        alert(&mut conn, &quiet, start() - minutes(1), 30.0, upper(10.0));

        let digests = digests(&mut conn, now());
        assert_eq!(
            summary(&digests),
            vec![(user, window(), vec![(stepped_uuid, Vec::new(), 0, 0)])]
        );
        assert_eq!(
            steps(&digests),
            vec![(stepped_uuid, vec![item(&mut conn, &new)], 0, 1)]
        );
    }

    /// The wake.
    fn now() -> DateTime {
        utc(2027, 1, 15, 14, 0)
    }

    /// The window of a user due at 14:00 UTC and last sent through the day before.
    fn window() -> DigestWindow {
        DigestWindow {
            start: start(),
            end: end(),
        }
    }

    fn start() -> DateTime {
        utc(2027, 1, 14, 13, 0)
    }

    fn end() -> DateTime {
        utc(2027, 1, 15, 13, 0)
    }

    fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime {
        chrono::NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|date| date.and_hms_opt(hour, minute, 0))
            .unwrap()
            .and_utc()
            .into()
    }

    fn minutes(minutes: i64) -> chrono::Duration {
        chrono::Duration::minutes(minutes)
    }

    /// Every digest due at `now`.
    fn digests(conn: &mut diesel::SqliteConnection, now: DateTime) -> Vec<Digest> {
        DueDigest::all(conn, now)
            .unwrap()
            .into_iter()
            .map(|due| due.unwrap().select(conn).unwrap())
            .collect()
    }

    fn summary(digests: &[Digest]) -> Summary {
        digests
            .iter()
            .map(|digest| {
                (
                    digest.user.id,
                    digest.window,
                    digest
                        .projects
                        .iter()
                        .map(|project| {
                            (
                                project.uuid,
                                project.alerts.iter().map(|alert| alert.uuid).collect(),
                                project.more,
                                project.outstanding,
                            )
                        })
                        .collect(),
                )
            })
            .collect()
    }

    /// A user with a verified email who gets the digest daily at `hour` in `time_zone`, last sent
    /// through `through`.
    fn user(
        conn: &mut diesel::SqliteConnection,
        time_zone: &str,
        hour: u8,
        through: DateTime,
    ) -> UserId {
        let uuid = UserUuid::new();
        diesel::insert_into(schema::user::table)
            .values((
                schema::user::uuid.eq(uuid),
                schema::user::name.eq("User"),
                schema::user::slug.eq(uuid.to_string()),
                schema::user::email.eq(format!("{uuid}@example.com")),
                schema::user::email_verified.eq(DateTime::TEST),
                schema::user::time_zone.eq(time_zone.parse::<bencher_json::TimeZone>().unwrap()),
                schema::user::digest.eq(AlertDigest::Daily),
                schema::user::digest_hour.eq(bencher_json::Hour::try_from(hour).unwrap()),
                schema::user::digest_through.eq(through),
                schema::user::usage_alert.eq(UsageAlert::Immediate),
                schema::user::admin.eq(false),
                schema::user::locked.eq(false),
                schema::user::created.eq(DateTime::TEST),
                schema::user::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap()
    }

    fn set_email_verified(conn: &mut diesel::SqliteConnection, user: UserId, at: Option<i64>) {
        diesel::update(schema::user::table.filter(schema::user::id.eq(user)))
            .set(schema::user::email_verified.eq(at))
            .execute(conn)
            .unwrap();
    }

    fn organization(conn: &mut diesel::SqliteConnection) -> OrganizationId {
        let uuid = uuid();
        diesel::insert_into(schema::organization::table)
            .values((
                schema::organization::uuid.eq(&uuid),
                schema::organization::name.eq("Organization"),
                schema::organization::slug.eq(&uuid),
                schema::organization::created.eq(DateTime::TEST),
                schema::organization::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap()
    }

    fn member(conn: &mut diesel::SqliteConnection, user: UserId, organization: OrganizationId) {
        diesel::insert_into(schema::organization_role::table)
            .values((
                schema::organization_role::user_id.eq(user),
                schema::organization_role::organization_id.eq(organization),
                schema::organization_role::role.eq("leader"),
                schema::organization_role::created.eq(DateTime::TEST),
                schema::organization_role::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
    }

    /// A project named `name`, slugged by its UUID.
    fn project(
        conn: &mut diesel::SqliteConnection,
        organization: OrganizationId,
        name: &str,
    ) -> (ProjectId, ProjectUuid) {
        let uuid = ProjectUuid::new();
        diesel::insert_into(schema::project::table)
            .values((
                schema::project::uuid.eq(uuid),
                schema::project::organization_id.eq(organization),
                schema::project::name.eq(name),
                schema::project::slug.eq(uuid.to_string()),
                schema::project::visibility.eq(0),
                schema::project::created.eq(DateTime::TEST),
                schema::project::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        let id = diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap();
        (id, uuid)
    }

    /// The scale of each measure of [`dims`], which is not the default for its units.
    const SCALE: &str = r#"[{"factor":60.0,"units":"ticks"}]"#;

    /// A branch, testbed, measure, and benchmark, each named `{name}-{dimension}`, under one
    /// threshold.
    struct Dims {
        project: ProjectId,
        branch: BranchId,
        head: HeadId,
        version: VersionId,
        testbed: TestbedId,
        measure: MeasureId,
        benchmark: BenchmarkId,
        threshold: ThresholdId,
        model: ModelId,
    }

    fn dims(conn: &mut diesel::SqliteConnection, project: ProjectId, name: &str) -> Dims {
        let BranchIds {
            branch_id: branch,
            head_id: head,
        } = create_branch_with_head(
            conn,
            project,
            &uuid(),
            &format!("{name}-branch"),
            &uuid(),
            &uuid(),
        );
        let version = create_version(conn, project, &uuid(), 0, None);
        let testbed = create_testbed(conn, project, &uuid(), &format!("{name}-testbed"), &uuid());
        let measure = create_measure(conn, project, &uuid(), &format!("{name}-measure"), &uuid());
        diesel::update(schema::measure::table.find(measure))
            .set(schema::measure::scale.eq(SCALE))
            .execute(conn)
            .unwrap();
        let benchmark = crate::test_util::create_benchmark(
            conn,
            project,
            &uuid(),
            &format!("{name}-benchmark"),
            &uuid(),
        );
        let threshold = create_threshold(conn, project, branch, testbed, measure, &uuid());
        let model = create_model(conn, threshold, &uuid(), 0);
        Dims {
            project,
            branch,
            head,
            version,
            testbed,
            measure,
            benchmark,
            threshold,
            model,
        }
    }

    /// The side the value crossed, and the lower and the upper limit.
    type Crossed = (BoundaryLimit, Option<f64>, Option<f64>);

    fn upper(limit: f64) -> Crossed {
        (BoundaryLimit::Upper, None, Some(limit))
    }

    fn lower(limit: f64) -> Crossed {
        (BoundaryLimit::Lower, Some(limit), None)
    }

    /// An active alert created at `created`, whose `value` crossed the limit on its side, in a
    /// report of its own, on the benchmark's empty variant and the `value` metric.
    fn alert(
        conn: &mut diesel::SqliteConnection,
        dims: &Dims,
        created: DateTime,
        value: f64,
        crossed: Crossed,
    ) -> AlertUuid {
        alert_on(
            conn,
            dims,
            None,
            &MetricName::value(),
            created,
            value,
            crossed,
        )
    }

    /// An alert as [`alert`] makes it, on a new variant with `parameters`, or else the empty one,
    /// and on `metric`.
    fn alert_on(
        conn: &mut diesel::SqliteConnection,
        dims: &Dims,
        parameters: Option<&ParameterSet>,
        metric: &MetricName,
        created: DateTime,
        value: f64,
        (side, lower_limit, upper_limit): Crossed,
    ) -> AlertUuid {
        let report = create_report(
            conn,
            &uuid(),
            dims.project,
            dims.head,
            dims.version,
            dims.testbed,
        );
        let variant = if let Some(parameters) = parameters {
            create_variant(conn, dims.benchmark, parameters)
        } else {
            get_empty_variant(conn, dims.benchmark)
        };
        let report_benchmark =
            create_report_benchmark_for_variant(conn, &uuid(), report, 0, dims.benchmark, variant);
        let metric =
            create_named_metric(conn, &uuid(), report_benchmark, dims.measure, metric, value);
        diesel::insert_into(schema::boundary::table)
            .values((
                schema::boundary::uuid.eq(uuid()),
                schema::boundary::metric_id.eq(metric),
                schema::boundary::threshold_id.eq(dims.threshold),
                schema::boundary::model_id.eq(dims.model),
                schema::boundary::lower_limit.eq(lower_limit),
                schema::boundary::upper_limit.eq(upper_limit),
            ))
            .execute(conn)
            .unwrap();
        let boundary: BoundaryId = diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap();
        let alert = AlertUuid::new();
        diesel::insert_into(schema::alert::table)
            .values((
                schema::alert::uuid.eq(alert),
                schema::alert::project_id.eq(dims.project),
                schema::alert::report_id.eq(report),
                schema::alert::threshold_id.eq(dims.threshold),
                schema::alert::boundary_id.eq(boundary),
                schema::alert::boundary_limit.eq(side),
                schema::alert::status.eq(AlertStatus::Active),
                schema::alert::created.eq(created),
                schema::alert::modified.eq(created),
            ))
            .execute(conn)
            .unwrap();
        alert
    }

    fn set_status(conn: &mut diesel::SqliteConnection, alert: AlertUuid, status: AlertStatus) {
        diesel::update(schema::alert::table.filter(schema::alert::uuid.eq(alert)))
            .set(schema::alert::status.eq(status))
            .execute(conn)
            .unwrap();
    }

    /// Each project listed, with each version it lists by the benchmarks of its changes in
    /// order, how many more versions, and how many new changepoints.
    type Steps = Vec<(ProjectUuid, Vec<(VersionUuid, Vec<String>)>, u32, u32)>;

    fn steps(digests: &[Digest]) -> Steps {
        digests
            .iter()
            .flat_map(|digest| &digest.projects)
            .map(|project| {
                (
                    project.uuid,
                    project
                        .versions
                        .iter()
                        .map(|version| {
                            (
                                version.uuid,
                                version
                                    .changes
                                    .iter()
                                    .map(|change| change.benchmark.to_string())
                                    .collect(),
                            )
                        })
                        .collect(),
                    project.more_versions,
                    project.changepoints,
                )
            })
            .collect()
    }

    /// Each change listed, in order, by its benchmark, with where the changepoint it supersedes
    /// was, if it supersedes one.
    type Moves = Vec<(String, Option<Supersedes>)>;

    fn moves(digests: &[Digest]) -> Moves {
        digests
            .iter()
            .flat_map(|digest| &digest.projects)
            .flat_map(|project| &project.versions)
            .flat_map(|version| &version.changes)
            .map(|change| (change.benchmark.to_string(), change.supersedes.clone()))
            .collect()
    }

    /// A step that moved from the version numbered `number`, with its hash if any.
    fn moved_from(number: u32, hash: Option<&str>) -> Supersedes {
        Supersedes::Moved {
            number: VersionNumber(number),
            hash: hash.map(|hash| hash.parse().unwrap()),
        }
    }

    /// A changepoint at a version, on the line of a benchmark of its own named `name`, and its
    /// means before and after.
    type New = (VersionId, String, (f64, f64));

    /// The listed item of a version with one changepoint.
    fn item(
        conn: &mut diesel::SqliteConnection,
        (version, name, _): &New,
    ) -> (VersionUuid, Vec<String>) {
        (version_uuid(conn, *version), vec![name.clone()])
    }

    /// The means of a step up by `percent`.
    fn step(percent: f64) -> (f64, f64) {
        (100.0, 100.0 + percent)
    }

    /// A version of the project numbered `number`, with its hash if any.
    fn version(
        conn: &mut diesel::SqliteConnection,
        dims: &Dims,
        number: i32,
        hash: Option<&str>,
    ) -> VersionId {
        create_version(conn, dims.project, &uuid(), number, hash)
    }

    fn version_uuid(conn: &mut diesel::SqliteConnection, version: VersionId) -> VersionUuid {
        schema::version::table
            .filter(schema::version::id.eq(version))
            .select(schema::version::uuid)
            .first(conn)
            .unwrap()
    }

    /// A candidate created at `created` on the dimensions' branch, testbed, and measure, which a
    /// scan confirms at `confirmed`.
    fn confirm(
        conn: &mut diesel::SqliteConnection,
        dims: &Dims,
        new: &New,
        created: DateTime,
        confirmed: DateTime,
    ) -> ChangepointId {
        let id = candidate_at(conn, dims, new, created);
        let (_, _, (mean_before, mean_after)) = new;
        let measured = Changepoint {
            mean_before: *mean_before,
            mean_after: *mean_after,
            ..MEASURED_STEP
        };
        assert_eq!(
            QueryChangepoint::confirm(conn, id, scanned(&measured), confirmed),
            Ok(1)
        );
        id
    }

    /// A candidate created at `created` on a benchmark of its own, its empty variant, and the
    /// metric `value`.
    fn candidate_at(
        conn: &mut diesel::SqliteConnection,
        dims: &Dims,
        new: &New,
        created: DateTime,
    ) -> ChangepointId {
        candidate_on(conn, dims, new, created, None, MetricName::value())
    }

    /// A candidate created at `created` on a benchmark of its own, on its variant with
    /// `parameters` or its empty one, and on `metric`.
    fn candidate_on(
        conn: &mut diesel::SqliteConnection,
        dims: &Dims,
        (version, name, (mean_before, mean_after)): &New,
        created: DateTime,
        parameters: Option<&str>,
        metric: MetricName,
    ) -> ChangepointId {
        let benchmark =
            crate::test_util::create_benchmark(conn, dims.project, &uuid(), name, &uuid());
        let variant = if let Some(parameters) = parameters {
            create_variant(conn, benchmark, &parameters.parse().unwrap())
        } else {
            get_empty_variant(conn, benchmark)
        };
        let line = ChangepointLine {
            project_id: dims.project,
            head_id: dims.head,
            testbed_id: dims.testbed,
            spec_id: None,
            benchmark_id: benchmark,
            variant_id: variant,
            measure_id: dims.measure,
            metric,
        };
        let measured = Changepoint {
            mean_before: *mean_before,
            mean_after: *mean_after,
            ..MEASURED_STEP
        };
        InsertChangepoint::candidate(
            conn,
            line,
            *version,
            dims.threshold,
            dims.model,
            scanned(&measured),
            created,
        )
        .unwrap()
    }

    fn set_changepoint_state(
        conn: &mut diesel::SqliteConnection,
        id: ChangepointId,
        state: ChangepointState,
        at: DateTime,
    ) {
        diesel::update(schema::changepoint::table.filter(schema::changepoint::id.eq(id)))
            .set((
                schema::changepoint::status.eq(state),
                schema::changepoint::modified.eq(at),
            ))
            .execute(conn)
            .unwrap();
    }

    /// Dismiss the changepoint and restore it at `at`.
    fn restore(conn: &mut diesel::SqliteConnection, id: ChangepointId, at: DateTime) {
        set_changepoint_state(conn, id, ChangepointState::Dismissed, at);
        set_changepoint_state(conn, id, ChangepointState::Active, at);
    }

    fn archive_branch(conn: &mut diesel::SqliteConnection, branch: BranchId) {
        diesel::update(schema::branch::table.filter(schema::branch::id.eq(branch)))
            .set(schema::branch::archived.eq(Some(DateTime::TEST)))
            .execute(conn)
            .unwrap();
    }

    fn uuid() -> String {
        AlertUuid::new().to_string()
    }
}
