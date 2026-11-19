//! The daily alert digest: the users it is due for at a wake, and the alerts it lists for each.

use std::{cmp::Ordering, collections::HashMap};

use bencher_json::{
    AlertDigest, AlertUuid, BenchmarkName, BranchName, DateTime, MetricName, ParameterSet,
    ProjectSlug, ProjectUuid, ResourceName, UserUuid,
    project::{alert::AlertStatus, boundary::BoundaryLimit},
};
use bencher_token::{TokenError, TokenKey};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, dsl::count_star};
use url::Url;

use super::{QueryUser, UserId};
use crate::{
    context::{AlertDigestBody, Body, DbConnection, Message, list_unsubscribe_url},
    macros::sql::max,
    model::project::{
        ProjectId,
        threshold::alert::{AlertId, archived_filter},
    },
    schema,
};

/// The most new alerts a project lists.
const MAX_ALERTS: usize = 8;
/// How long before the send a window ends: a report takes its time when its upload starts, so an
/// upload still running at the send dates its alerts inside the window that just ended.
const GRACE: chrono::Duration = chrono::Duration::hours(1);
/// How long a digest's unsubscribe link works, in seconds: a year.
const UNSUBSCRIBE_TTL: u32 = 365 * 24 * 60 * 60;

/// A user whose digest is due, the window it covers, and the projects it lists.
#[derive(Debug, Clone)]
pub struct Digest {
    pub user: QueryUser,
    pub window: DigestWindow,
    /// Only the projects with a new alert, so empty on a day with none.
    pub projects: Vec<DigestProject>,
}

impl Digest {
    /// Every user whose digest is due at `now`, with what it lists.
    pub fn select(conn: &mut DbConnection, now: DateTime) -> diesel::QueryResult<Vec<Self>> {
        schema::user::table
            .filter(schema::user::digest.eq(AlertDigest::Daily))
            .filter(schema::user::locked.eq(false))
            .order(schema::user::id)
            .load::<QueryUser>(conn)?
            .into_iter()
            .filter_map(|user| DigestWindow::due(&user, now).map(|window| (user, window)))
            .map(|(user, window)| {
                let projects = DigestProject::select(conn, user.id, window)?;
                Ok(Self {
                    user,
                    window,
                    projects,
                })
            })
            .collect()
    }

    /// The email of the digest, with a link that turns it off.
    pub fn message(
        &self,
        console_url: &Url,
        token_key: &TokenKey,
        now: DateTime,
    ) -> Result<Message, TokenError> {
        let Self { user, projects, .. } = self;
        let token = token_key.new_unsubscribe(now, UNSUBSCRIBE_TTL, user.uuid)?;
        let body = AlertDigestBody::new(console_url, &user.slug, projects.clone(), &token);
        Ok(Message {
            to_name: None,
            to_email: user.email.to_string(),
            subject: Some(body.subject()),
            list_unsubscribe: Some(list_unsubscribe_url(console_url, &token)),
            body: Some(Body::AlertDigest(body)),
        })
    }

    /// Move the user's mark to the end of the window, unless a return to the digest or an unlock
    /// has already moved it later.
    pub fn mark(&self, conn: &mut DbConnection) -> diesel::QueryResult<()> {
        diesel::update(schema::user::table.filter(schema::user::id.eq(self.user.id)))
            .set(
                schema::user::digest_through.eq(max(schema::user::digest_through, self.window.end)),
            )
            .execute(conn)
            .map(drop)
    }
}

/// Turn the user's digest off, and change nothing else of theirs. Whether the user exists.
pub fn unsubscribe(conn: &mut DbConnection, user: UserUuid) -> diesel::QueryResult<bool> {
    diesel::update(schema::user::table.filter(schema::user::uuid.eq(user)))
        .set(schema::user::digest.eq(AlertDigest::Never))
        .execute(conn)
        .map(|updated| updated > 0)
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
}

impl DigestProject {
    /// Each project of each organization the user belongs to that has a new alert, by name.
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
            .load::<(ProjectId, ProjectUuid, ProjectSlug, ResourceName)>(conn)?;
        if projects.is_empty() {
            return Ok(Vec::new());
        }
        let project_ids = projects.iter().map(|(id, ..)| *id).collect::<Vec<_>>();
        let mut new_alerts = RankedAlert::select_new(conn, &project_ids, window)?;
        if new_alerts.is_empty() {
            return Ok(Vec::new());
        }
        let with_new = new_alerts.keys().copied().collect::<Vec<_>>();
        let outstanding = count_outstanding(conn, &with_new, window.start)?;

        Ok(projects
            .into_iter()
            .filter_map(|(id, uuid, slug, name)| {
                let mut alerts = new_alerts.remove(&id)?;
                alerts.sort_by(RankedAlert::worst_first);
                let more = saturate(alerts.len().saturating_sub(MAX_ALERTS));
                Some(Self {
                    uuid,
                    slug,
                    name,
                    alerts: alerts
                        .into_iter()
                        .take(MAX_ALERTS)
                        .map(|ranked| ranked.alert)
                        .collect(),
                    more,
                    outstanding: outstanding.get(&id).copied().unwrap_or_default(),
                })
            })
            .collect())
    }
}

#[derive(Debug, Clone)]
pub struct DigestAlert {
    pub uuid: AlertUuid,
    pub benchmark: BenchmarkName,
    /// The parameters of the alert's variant.
    pub parameters: ParameterSet,
    pub measure: ResourceName,
    pub metric: MetricName,
    /// The measure's units, which scale how its value and limit print.
    pub units: ResourceName,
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
            .select((
                schema::alert::project_id,
                schema::alert::id,
                schema::alert::uuid,
                schema::benchmark::name,
                schema::variant::parameters,
                schema::measure::name,
                schema::metric::name,
                schema::measure::units,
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

fn saturate<N>(count: N) -> u32
where
    u32: TryFrom<N>,
{
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        AlertDigest, AlertUuid, DateTime, Jwt, MetricName, ParameterSet, ProjectUuid, UserUuid,
        project::{alert::AlertStatus, boundary::BoundaryLimit},
    };
    use bencher_token::{DEFAULT_SECRET_KEY, TokenKey};
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use pretty_assertions::assert_eq;

    use super::{Digest, DigestWindow};
    use crate::{
        context::list_unsubscribe_url,
        macros::sql::last_insert_rowid,
        model::{
            organization::OrganizationId,
            project::{
                ProjectId,
                benchmark::BenchmarkId,
                branch::{BranchId, head::HeadId, version::VersionId},
                measure::MeasureId,
                testbed::TestbedId,
                threshold::{ThresholdId, boundary::BoundaryId, model::ModelId},
            },
            user::UserId,
        },
        schema,
        test_util::{
            BranchIds, archive_benchmark, archive_measure, archive_testbed,
            create_branch_with_head, create_measure, create_model, create_named_metric,
            create_report, create_report_benchmark_for_variant, create_testbed, create_threshold,
            create_variant, create_version, get_empty_variant, setup_test_db,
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

        let digests = Digest::select(&mut conn, now()).unwrap();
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
            summary(&Digest::select(&mut conn, now()).unwrap()),
            vec![(user, window(), vec![(project_uuid, vec![active], 0, 0)])]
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
            summary(&Digest::select(&mut conn, now()).unwrap()),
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
            summary(&Digest::select(&mut conn, now()).unwrap()),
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
            summary(&Digest::select(&mut conn, now()).unwrap()),
            vec![(user, window(), Vec::new())]
        );
    }

    // A user who opted out and a locked user get no digest, even with new alerts.
    #[test]
    fn never_and_locked_are_not_due() {
        let mut conn = setup_test_db();
        let organization = organization(&mut conn);
        let (project, project_uuid) = project(&mut conn, organization, "Project");
        let dims = dims(&mut conn, project, "main");
        let new = alert(&mut conn, &dims, start() + minutes(1), 30.0, upper(10.0));
        let daily = user(&mut conn, "UTC", 14, start());
        let never = user(&mut conn, "UTC", 14, start());
        let locked = user(&mut conn, "UTC", 14, start());
        for user in [daily, never, locked] {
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

        assert_eq!(
            summary(&Digest::select(&mut conn, now()).unwrap()),
            vec![(daily, window(), vec![(project_uuid, vec![new], 0, 0)])]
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
            summary(&Digest::select(&mut conn, now()).unwrap()),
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
            summary(&Digest::select(&mut conn, now()).unwrap()),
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
            summary(&Digest::select(&mut conn, now()).unwrap()),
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
            summary(&Digest::select(&mut conn, now()).unwrap()),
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
            summary(&Digest::select(&mut conn, now).unwrap())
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
        let digest = Digest::select(&mut conn, now())
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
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

        let digests = Digest::select(&mut conn, now()).unwrap();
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

    /// A user who gets the digest daily at `hour` in `time_zone`, last sent through `through`.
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
                schema::user::time_zone.eq(time_zone.parse::<bencher_json::TimeZone>().unwrap()),
                schema::user::digest.eq(AlertDigest::Daily),
                schema::user::digest_hour.eq(bencher_json::Hour::try_from(hour).unwrap()),
                schema::user::digest_through.eq(through),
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
