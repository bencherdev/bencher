#![cfg(feature = "plus")]

use std::{collections::HashSet, time::Duration};

use bencher_endpoint::{CorsResponse, Endpoint, Get, Patch, ResponseOk};
use bencher_json::{
    BranchUuid, ChangepointUuid, DateTime, MeasureUuid, ProjectResourceId, SpecUuid, TestbedUuid,
    VersionUuid,
    project::{
        changepoint::ChangepointStatus,
        console::{
            DEFAULT_CONSOLE_CHANGEPOINTS_PER_PAGE, JsonChangepointsFilter, JsonConsoleChangepoint,
            JsonConsoleChangepointDetail, JsonConsoleChangepoints, JsonConsoleChangepointsCounts,
            JsonConsoleChangepointsQueryParams, JsonConsolePerf, JsonConsoleWindow,
            JsonUpdateChangepoints, JsonUpdatedChangepoints, MAX_CONSOLE_CHANGEPOINTS_PER_PAGE,
            MAX_CONSOLE_SUPERSEDED,
        },
    },
};
use bencher_rbac::project::Permission;
use bencher_schema::{
    actor_conn, auth_conn,
    context::{ApiContext, DbConnection},
    error::{bad_request_error, resource_conflict_err, resource_not_found_err, with_auth_hint},
    model::{
        project::{
            QueryProject,
            branch::version::QueryVersion,
            threshold::{
                alert::archived_filter,
                changepoint::{CONFIRMED, ChangepointId, ChangepointState, QueryChangepoint},
            },
        },
        spec::SpecId,
        user::actor::{ApiActor, PubProjectBearerToken},
    },
    schema, write_conn,
};
use diesel::{
    BoolExpressionMethods as _, BoxableExpression, ExpressionMethods as _, JoinOnDsl as _,
    NullableExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    SelectableHelper as _,
    dsl::{max, min},
    sql_types::{BigInt, Bool},
    sqlite::Sqlite,
};
use dropshot::{HttpError, Path, Query, RequestContext, TypedBody, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

use super::thresholds::readable_project;
use crate::console::{
    before, last_whole_second,
    perf::{LineDimensions, Window, draw_spec_line},
};

#[derive(Deserialize, JsonSchema)]
pub struct ProjConsoleChangepointsParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

pub(crate) fn register(
    api_description: &mut dropshot::ApiDescription<ApiContext>,
    http_options: bool,
) -> Result<(), dropshot::ApiDescriptionRegisterError> {
    if http_options {
        api_description.register(proj_console_changepoints_options)?;
        api_description.register(proj_console_changepoint_options)?;
    }
    api_description.register(proj_console_changepoints_get)?;
    api_description.register(proj_console_changepoints_patch)?;
    api_description.register(proj_console_changepoint_get)?;
    Ok(())
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/console/projects/{project}/changepoints",
    tags = ["projects", "changepoints"],
    unpublished = true,
}]
pub async fn proj_console_changepoints_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjConsoleChangepointsParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Patch.into()]))
}

/// List changepoints for the console
///
/// A page of the changepoints of a project with one status, active by default, the last
/// confirmed first, with the count of each status under the filters.
/// A changepoint that a newer one supersedes is listed only on its successor's page.
/// The user must be signed in and allowed to view the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/console/projects/{project}/changepoints",
    tags = ["projects", "changepoints"],
    unpublished = true,
}]
pub async fn proj_console_changepoints_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjConsoleChangepointsParams>,
    query_params: Query<JsonConsoleChangepointsQueryParams>,
) -> Result<ResponseOk<JsonConsoleChangepoints>, HttpError> {
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let context = rqctx.context();
    let json = actor_conn!(context, &api_actor, |conn| {
        let project =
            readable_project(conn, context, &path_params.into_inner().project, &api_actor)?;
        list(conn, context, &project, &query_params.into_inner())
    })
    .map_err(with_auth_hint)?;
    Ok(Get::auth_response_ok(json))
}

/// How far a changepoint's page draws its line either side of its version.
const AROUND_VERSION: Duration = Duration::from_hours(28 * 24);

/// The statuses a user may move a changepoint between.
const CHANGEABLE: [ChangepointState; 2] = [ChangepointState::Active, ChangepointState::Dismissed];

diesel::alias!(schema::changepoint as successor: Successor);

/// The active changepoints the Changepoints list shows by default.
pub fn count_active(conn: &mut DbConnection, project: &QueryProject) -> diesel::QueryResult<i64> {
    Filter::default()
        .listed(project)
        .filter(schema::changepoint::status.eq(ChangepointState::Active))
        .count()
        .get_result(conn)
}

fn list(
    conn: &mut DbConnection,
    context: &ApiContext,
    project: &QueryProject,
    query_params: &JsonConsoleChangepointsQueryParams,
) -> Result<JsonConsoleChangepoints, HttpError> {
    let read_time = context.clock.now();
    let &JsonConsoleChangepointsQueryParams {
        status,
        branch,
        testbed,
        measure,
        version,
        offset,
        per_page,
    } = query_params;
    let per_page = per_page.unwrap_or(DEFAULT_CONSOLE_CHANGEPOINTS_PER_PAGE);
    if per_page > MAX_CONSOLE_CHANGEPOINTS_PER_PAGE {
        return Err(bad_request_error(format!(
            "A page holds at most {MAX_CONSOLE_CHANGEPOINTS_PER_PAGE} changepoints"
        )));
    }
    let filter = Filter {
        branch,
        testbed,
        measure,
        version,
    };

    let mut count = |state: ChangepointState| {
        filter
            .listed(project)
            .filter(schema::changepoint::status.eq(state))
            .count()
            .get_result::<i64>(&mut *conn)
            .map(|count| u32::try_from(count).unwrap_or(u32::MAX))
            .map_err(resource_not_found_err!(Changepoint, project))
    };
    let json_counts = JsonConsoleChangepointsCounts {
        active: count(ChangepointState::Active)?,
        dismissed: count(ChangepointState::Dismissed)?,
        silenced: count(ChangepointState::Silenced)?,
        withdrawn: count(ChangepointState::Withdrawn)?,
    };
    let status = status.unwrap_or_default();
    let total = match status {
        ChangepointStatus::Active => json_counts.active,
        ChangepointStatus::Dismissed => json_counts.dismissed,
        ChangepointStatus::Silenced => json_counts.silenced,
        ChangepointStatus::Withdrawn => json_counts.withdrawn,
    };

    let rows = if per_page == 0 {
        Vec::new()
    } else {
        filter
            .listed(project)
            .filter(schema::changepoint::status.eq(ChangepointState::from(status)))
            .order((
                diesel::dsl::sql::<BigInt>(CONFIRMED).desc(),
                schema::changepoint::id.desc(),
            ))
            .offset(i64::from(offset.unwrap_or_default()))
            .limit(i64::from(per_page))
            .select((
                QueryChangepoint::as_select(),
                diesel::dsl::sql::<BigInt>(CONFIRMED),
            ))
            .load::<(QueryChangepoint, DateTime)>(conn)
            .map_err(resource_not_found_err!(Changepoint, project))?
    };
    let filtered_version = version
        .map(|uuid| {
            schema::version::table
                .filter(schema::version::uuid.eq(uuid))
                .filter(schema::version::project_id.eq(project.id))
                .select(QueryVersion::as_select())
                .first(conn)
                .optional()
        })
        .transpose()
        .map_err(resource_not_found_err!(Version, project))?
        .flatten()
        .map(QueryVersion::into_json);
    let changepoints = rows
        .into_iter()
        .map(|(changepoint, confirmed)| {
            Ok(JsonConsoleChangepoint {
                changepoint: changepoint.into_json_for_project(conn, project)?,
                confirmed: confirmed.into(),
            })
        })
        .collect::<Result<Vec<_>, HttpError>>()?;

    Ok(JsonConsoleChangepoints {
        total,
        counts: json_counts,
        read_time: read_time.into(),
        version: filtered_version,
        changepoints,
    })
}

/// The branch, testbed, measure, and version a list is filtered by.
#[derive(Default)]
struct Filter {
    branch: Option<BranchUuid>,
    testbed: Option<TestbedUuid>,
    measure: Option<MeasureUuid>,
    version: Option<VersionUuid>,
}

impl Filter {
    /// The project's changepoints a user sees under the filter, on no archived branch,
    /// testbed, or measure, leaving out each that a newer changepoint supersedes.
    fn listed<'q>(&self, project: &QueryProject) -> ListQuery<'q> {
        let superseded = successor
            .filter(
                successor
                    .field(schema::changepoint::project_id)
                    .eq(project.id),
            )
            .filter(
                successor
                    .field(schema::changepoint::status)
                    .ne(ChangepointState::Candidate),
            )
            .filter(
                successor
                    .field(schema::changepoint::supersedes_id)
                    .is_not_null(),
            )
            .select(successor.field(schema::changepoint::supersedes_id));
        let mut query = schema::changepoint::table
            .inner_join(schema::threshold::table.inner_join(schema::branch::table))
            .inner_join(schema::testbed::table)
            .inner_join(schema::measure::table)
            .into_boxed()
            .filter(schema::changepoint::project_id.eq(project.id))
            .filter(schema::changepoint::status.ne(ChangepointState::Candidate))
            .filter(archived_filter(None))
            .filter(diesel::dsl::not(
                schema::changepoint::id.nullable().eq_any(superseded),
            ));
        if let Some(branch) = self.branch {
            query = query.filter(schema::branch::uuid.eq(branch));
        }
        if let Some(testbed) = self.testbed {
            query = query.filter(schema::testbed::uuid.eq(testbed));
        }
        if let Some(measure) = self.measure {
            query = query.filter(schema::measure::uuid.eq(measure));
        }
        if let Some(version) = self.version {
            query = query.filter(schema::changepoint::version_id.eq_any(version_ids(version)));
        }
        query
    }
}

type ListQuery<'q> = diesel::dsl::IntoBoxed<
    'q,
    diesel::dsl::InnerJoin<
        diesel::dsl::InnerJoin<
            diesel::dsl::InnerJoin<
                schema::changepoint::table,
                diesel::dsl::InnerJoin<schema::threshold::table, schema::branch::table>,
            >,
            schema::testbed::table,
        >,
        schema::measure::table,
    >,
    Sqlite,
>;

/// Update many changepoints for the console
///
/// Dismiss or reactivate the changepoints of a project that a filter selects.
/// The user must have `edit` permissions for the project,
/// or provide a valid project key for the project.
/// A silenced or a withdrawn changepoint never changes.
#[endpoint {
    method = PATCH,
    path =  "/v0/console/projects/{project}/changepoints",
    tags = ["projects", "changepoints"],
    unpublished = true,
}]
pub async fn proj_console_changepoints_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjConsoleChangepointsParams>,
    body: TypedBody<JsonUpdateChangepoints>,
) -> Result<ResponseOk<JsonUpdatedChangepoints>, HttpError> {
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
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
    path_params: ProjConsoleChangepointsParams,
    json_changepoints: JsonUpdateChangepoints,
) -> Result<JsonUpdatedChangepoints, HttpError> {
    let query_project = QueryProject::is_allowed_actor_auth(
        auth_conn!(context),
        &context.rbac,
        &context.rate_limiting,
        &path_params.project,
        api_actor,
        Permission::Edit,
    )?;

    let JsonUpdateChangepoints { status, filter } = json_changepoints;
    let new_state = ChangepointState::from(ChangepointStatus::from(status));
    let changed = diesel::update(
        schema::changepoint::table
            .filter(schema::changepoint::project_id.eq(query_project.id))
            .filter(schema::changepoint::status.eq_any(CHANGEABLE))
            .filter(schema::changepoint::status.ne(new_state))
            .filter(matching(&filter)),
    )
    .set((
        schema::changepoint::status.eq(new_state),
        schema::changepoint::modified.eq(context.clock.now()),
    ))
    .execute(write_conn!(context))
    .map_err(resource_conflict_err!(
        Changepoint,
        (&query_project, status)
    ))?;

    Ok(JsonUpdatedChangepoints {
        changed: u32::try_from(changed).unwrap_or(u32::MAX),
    })
}

type Selection = Box<dyn BoxableExpression<schema::changepoint::table, Sqlite, SqlType = Bool>>;

/// The changepoints that the filter matches, leaving out those on an archived branch,
/// testbed, or measure as the list does.
///
/// An update reads no join, so the branch, testbed, and measure are read by subquery.
fn matching(filter: &JsonChangepointsFilter) -> Selection {
    let &JsonChangepointsFilter {
        status,
        branch,
        testbed,
        measure,
        version,
        end_time,
    } = filter;
    let mut heads = schema::head::table
        .inner_join(schema::branch::table.on(schema::branch::id.eq(schema::head::branch_id)))
        .filter(schema::branch::archived.is_null())
        .select(schema::head::id)
        .into_boxed();
    if let Some(branch) = branch {
        heads = heads.filter(schema::branch::uuid.eq(branch));
    }
    let mut testbeds = schema::testbed::table
        .filter(schema::testbed::archived.is_null())
        .select(schema::testbed::id)
        .into_boxed();
    if let Some(testbed) = testbed {
        testbeds = testbeds.filter(schema::testbed::uuid.eq(testbed));
    }
    let mut measures = schema::measure::table
        .filter(schema::measure::archived.is_null())
        .select(schema::measure::id)
        .into_boxed();
    if let Some(measure) = measure {
        measures = measures.filter(schema::measure::uuid.eq(measure));
    }
    let mut selection: Selection = Box::new(
        schema::changepoint::head_id
            .eq_any(heads)
            .and(schema::changepoint::testbed_id.eq_any(testbeds))
            .and(schema::changepoint::measure_id.eq_any(measures)),
    );
    if let Some(version) = version {
        selection =
            Box::new(selection.and(schema::changepoint::version_id.eq_any(version_ids(version))));
    }
    if let Some(status) = status {
        selection = Box::new(selection.and(
            schema::changepoint::status.eq(ChangepointState::from(ChangepointStatus::from(status))),
        ));
    }
    if let Some(end_time) = end_time {
        selection =
            Box::new(selection.and(schema::changepoint::modified.le(last_whole_second(end_time))));
    }
    selection
}

/// The version with this UUID, as a subquery of at most one id.
fn version_ids(version: VersionUuid) -> VersionIds {
    schema::version::table
        .filter(schema::version::uuid.eq(version))
        .select(schema::version::id)
}

type VersionIds = diesel::dsl::Select<
    diesel::dsl::Filter<
        schema::version::table,
        diesel::dsl::Eq<schema::version::uuid, VersionUuid>,
    >,
    schema::version::id,
>;

#[derive(Deserialize, JsonSchema)]
pub struct ProjConsoleChangepointParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for a changepoint.
    pub changepoint: ChangepointUuid,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/console/projects/{project}/changepoints/{changepoint}",
    tags = ["projects", "changepoints"],
    unpublished = true,
}]
pub async fn proj_console_changepoint_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjConsoleChangepointParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// View a changepoint for the console
///
/// A changepoint of a project with its scans, the withdrawn changepoints it supersedes, the
/// changepoint that supersedes it, and its line from four weeks before its version to four
/// weeks after.
/// The user must be signed in and allowed to view the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/console/projects/{project}/changepoints/{changepoint}",
    tags = ["projects", "changepoints"],
    unpublished = true,
}]
pub async fn proj_console_changepoint_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjConsoleChangepointParams>,
) -> Result<ResponseOk<JsonConsoleChangepointDetail>, HttpError> {
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let context = rqctx.context();
    let ProjConsoleChangepointParams {
        project,
        changepoint,
    } = path_params.into_inner();
    let json = actor_conn!(context, &api_actor, |conn| {
        let project = readable_project(conn, context, &project, &api_actor)?;
        detail(conn, context, &project, changepoint)
    })
    .map_err(with_auth_hint)?;
    Ok(Get::auth_response_ok(json))
}

fn detail(
    conn: &mut DbConnection,
    context: &ApiContext,
    project: &QueryProject,
    uuid: ChangepointUuid,
) -> Result<JsonConsoleChangepointDetail, HttpError> {
    let query_changepoint = QueryChangepoint::from_uuid(conn, project.id, uuid)?;
    let id = query_changepoint.id;
    let perf = line_around_version(conn, context, project, &query_changepoint)?;

    let mut supersedes = Vec::new();
    let mut seen = HashSet::from([id]);
    let mut next = query_changepoint.supersedes_id;
    while let Some(superseded_id) = next {
        if supersedes.len() == MAX_CONSOLE_SUPERSEDED || !seen.insert(superseded_id) {
            break;
        }
        let older = QueryChangepoint::get(conn, superseded_id)?;
        next = older.supersedes_id;
        supersedes.push(console_json(conn, project, older, false)?);
    }
    let superseded_by = schema::changepoint::table
        .filter(schema::changepoint::supersedes_id.eq(id))
        .filter(schema::changepoint::status.ne(ChangepointState::Candidate))
        .order(schema::changepoint::id.desc())
        .select(QueryChangepoint::as_select())
        .first::<QueryChangepoint>(conn)
        .optional()
        .map_err(resource_not_found_err!(Changepoint, uuid))?
        .map(|row| console_json(conn, project, row, false))
        .transpose()?;

    Ok(JsonConsoleChangepointDetail {
        changepoint: console_json(conn, project, query_changepoint, true)?,
        supersedes,
        superseded_by,
        perf,
    })
}

/// A changepoint with when it was confirmed, and with its scans when asked.
fn console_json(
    conn: &mut DbConnection,
    project: &QueryProject,
    query_changepoint: QueryChangepoint,
    scans: bool,
) -> Result<JsonConsoleChangepoint, HttpError> {
    let confirmed = confirmed(conn, query_changepoint.id)?.unwrap_or(query_changepoint.created);
    let changepoint = if scans {
        query_changepoint.into_json_with_scans_for_project(conn, project)?
    } else {
        query_changepoint.into_json_for_project(conn, project)?
    };
    Ok(JsonConsoleChangepoint {
        changepoint,
        confirmed: confirmed.into(),
    })
}

/// When the changepoint's last scan ran, which is the one that confirmed it.
fn confirmed(conn: &mut DbConnection, id: ChangepointId) -> Result<Option<DateTime>, HttpError> {
    schema::changepoint_scan::table
        .filter(schema::changepoint_scan::changepoint_id.eq(id))
        .select(max(schema::changepoint_scan::created))
        .first::<Option<DateTime>>(conn)
        .map_err(resource_not_found_err!(Changepoint, id))
}

/// The changepoint's line, read under its spec, from four weeks before the first report on
/// its version to four weeks after, or to now if that is sooner.
fn line_around_version(
    conn: &mut DbConnection,
    context: &ApiContext,
    project: &QueryProject,
    changepoint: &QueryChangepoint,
) -> Result<JsonConsolePerf, HttpError> {
    let version_start = schema::report::table
        .filter(schema::report::head_id.eq(changepoint.head_id))
        .filter(schema::report::testbed_id.eq(changepoint.testbed_id))
        .filter(schema::report::version_id.eq(changepoint.version_id))
        .select(min(schema::report::start_time))
        .first::<Option<DateTime>>(conn)
        .map_err(resource_not_found_err!(Report, changepoint.uuid))?
        .unwrap_or(changepoint.created);
    let now = context.clock.now();
    let start_time = before(version_start, AROUND_VERSION).unwrap_or(version_start);
    let end_time = after(version_start, AROUND_VERSION)
        .filter(|end| end.timestamp() < now.timestamp())
        .unwrap_or(now);
    let window = JsonConsoleWindow {
        start_time: start_time.into(),
        end_time: end_time.into(),
        clamped: false,
    };

    let (line, spec) = line_dimensions(conn, changepoint)?;
    draw_spec_line(
        conn,
        project,
        line,
        spec,
        Window::new(start_time, end_time),
        window,
    )
}

/// The dimensions of the changepoint's line, and the spec it was read under.
fn line_dimensions(
    conn: &mut DbConnection,
    changepoint: &QueryChangepoint,
) -> Result<(LineDimensions, Option<(SpecId, SpecUuid)>), HttpError> {
    let (branch, head) = schema::head::table
        .inner_join(schema::branch::table.on(schema::branch::id.eq(schema::head::branch_id)))
        .filter(schema::head::id.eq(changepoint.head_id))
        .select((
            (
                schema::branch::id,
                schema::branch::uuid,
                schema::branch::name,
                schema::branch::slug,
            ),
            schema::head::uuid,
        ))
        .first(conn)
        .map_err(resource_not_found_err!(Branch, changepoint.uuid))?;
    let testbed = schema::testbed::table
        .filter(schema::testbed::id.eq(changepoint.testbed_id))
        .select((
            schema::testbed::id,
            schema::testbed::uuid,
            schema::testbed::name,
            schema::testbed::slug,
        ))
        .first(conn)
        .map_err(resource_not_found_err!(Testbed, changepoint.uuid))?;
    let benchmark = schema::benchmark::table
        .filter(schema::benchmark::id.eq(changepoint.benchmark_id))
        .select((
            schema::benchmark::id,
            schema::benchmark::uuid,
            schema::benchmark::name,
            schema::benchmark::slug,
        ))
        .first(conn)
        .map_err(resource_not_found_err!(Benchmark, changepoint.uuid))?;
    let variant = schema::variant::table
        .filter(schema::variant::id.eq(changepoint.variant_id))
        .select((
            schema::variant::id,
            schema::variant::uuid,
            schema::variant::parameters,
        ))
        .first(conn)
        .map_err(resource_not_found_err!(Variant, changepoint.uuid))?;
    let measure = schema::measure::table
        .filter(schema::measure::id.eq(changepoint.measure_id))
        .select((
            schema::measure::id,
            schema::measure::uuid,
            schema::measure::name,
            schema::measure::slug,
            schema::measure::units,
            schema::measure::better,
        ))
        .first(conn)
        .map_err(resource_not_found_err!(Measure, changepoint.uuid))?;
    let spec = changepoint
        .spec_id
        .map(|spec_id| {
            schema::spec::table
                .filter(schema::spec::id.eq(spec_id))
                .select(schema::spec::uuid)
                .first::<SpecUuid>(conn)
                .map(|uuid| (spec_id, uuid))
        })
        .transpose()
        .map_err(resource_not_found_err!(Spec, changepoint.uuid))?;

    Ok((
        LineDimensions {
            branch,
            head_id: changepoint.head_id,
            head,
            testbed,
            benchmark,
            variant,
            measure,
            metric: changepoint.metric.clone(),
        },
        spec,
    ))
}

fn after(time: DateTime, duration: Duration) -> Option<DateTime> {
    let seconds = i64::try_from(duration.as_secs()).ok()?;
    DateTime::try_from(time.timestamp().checked_add(seconds)?).ok()
}
