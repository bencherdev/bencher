//! Test utilities for `bencher_schema` unit tests.
//!
//! This module provides helper functions for setting up test databases
//! and creating test fixtures for unit testing.
//!
//! # Transaction safety of `last_insert_rowid()`
//!
//! The helpers in this module call `last_insert_rowid()` outside explicit transactions.
//! This is safe because each test runs on its own single-threaded, in-memory `SqliteConnection`,
//! so no concurrent INSERT can interleave between the INSERT and the `last_insert_rowid()` call.

#[cfg(feature = "plus")]
use bencher_json::{ArtifactUuid, JobStatus, JobUuid, Priority};
use bencher_json::{
    DateTime, MetricName, ParameterFilter, ParameterSet, VariantUuid,
    project::{
        alert::AlertStatus,
        boundary::BoundaryLimit,
        plot::{XAxis, YAxis},
    },
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SqliteConnection};

#[cfg(feature = "plus")]
use crate::model::project::artifact::ArtifactId;
#[cfg(feature = "plus")]
use crate::model::project::threshold::changepoint::{
    ChangepointId, ChangepointLine, ChangepointState, InsertChangepoint, QueryChangepoint, Scanned,
};
#[cfg(feature = "plus")]
use crate::model::runner::JobId;
#[cfg(feature = "plus")]
use crate::model::user::UserId;
use crate::{
    macros::sql::last_insert_rowid,
    model::{
        organization::OrganizationId,
        project::{
            ProjectId,
            benchmark::BenchmarkId,
            branch::{BranchId, head::HeadId, head_version::HeadVersionId, version::VersionId},
            measure::MeasureId,
            metric::MetricId,
            plot::PlotId,
            report::{ReportId, report_benchmark::ReportBenchmarkId},
            testbed::TestbedId,
            threshold::{ThresholdId, alert::AlertId, boundary::BoundaryId, model::ModelId},
            variant::VariantId,
        },
        spec::SpecId,
    },
    run_migrations, schema, test_db,
};

/// Create an in-memory `SQLite` database with migrations applied.
pub fn setup_test_db() -> SqliteConnection {
    let mut conn = test_db::in_memory().expect("Failed to create in-memory database");
    run_migrations(&mut conn).expect("Failed to run migrations");
    conn
}

/// IDs returned from creating base entities.
#[derive(Debug, Clone, Copy)]
pub struct BaseEntityIds {
    pub organization_id: OrganizationId,
    pub project_id: ProjectId,
}

/// Create the base entities (organization, project) required for most tests.
pub fn create_base_entities(conn: &mut SqliteConnection) -> BaseEntityIds {
    diesel::insert_into(schema::organization::table)
        .values((
            schema::organization::uuid.eq("00000000-0000-0000-0000-000000000001"),
            schema::organization::name.eq("Test Org"),
            schema::organization::slug.eq("test-org"),
            schema::organization::created.eq(DateTime::TEST),
            schema::organization::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert organization");

    let organization_id: OrganizationId = diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get organization id");

    diesel::insert_into(schema::project::table)
        .values((
            schema::project::uuid.eq("00000000-0000-0000-0000-000000000002"),
            schema::project::organization_id.eq(organization_id),
            schema::project::name.eq("Test Project"),
            schema::project::slug.eq("test-project"),
            schema::project::visibility.eq(0),
            schema::project::created.eq(DateTime::TEST),
            schema::project::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert project");

    let project_id: ProjectId = diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get project id");

    BaseEntityIds {
        organization_id,
        project_id,
    }
}

/// Create a user for testing.
#[cfg(feature = "plus")]
pub fn create_user(conn: &mut SqliteConnection) -> UserId {
    diesel::insert_into(schema::user::table)
        .values((
            schema::user::uuid.eq("00000000-0000-0000-0000-000000000003"),
            schema::user::name.eq("Test User"),
            schema::user::slug.eq("test-user"),
            schema::user::email.eq("user@example.com"),
            schema::user::time_zone.eq("UTC"),
            schema::user::digest.eq(0),
            schema::user::digest_hour.eq(0),
            schema::user::digest_through.eq(DateTime::TEST),
            schema::user::admin.eq(false),
            schema::user::locked.eq(false),
            schema::user::created.eq(DateTime::TEST),
            schema::user::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert user");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get user id")
}

/// IDs returned from creating a branch with head.
#[derive(Debug, Clone, Copy)]
pub struct BranchIds {
    pub branch_id: BranchId,
    pub head_id: HeadId,
}

/// Create a branch and head for testing.
pub fn create_branch_with_head(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    branch_uuid: &str,
    branch_name: &str,
    branch_slug: &str,
    head_uuid: &str,
) -> BranchIds {
    // First create branch without head_id
    diesel::insert_into(schema::branch::table)
        .values((
            schema::branch::uuid.eq(branch_uuid),
            schema::branch::project_id.eq(project_id),
            schema::branch::name.eq(branch_name),
            schema::branch::slug.eq(branch_slug),
            schema::branch::created.eq(DateTime::TEST),
            schema::branch::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert branch");

    let branch_id: BranchId = diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get branch id");

    diesel::insert_into(schema::head::table)
        .values((
            schema::head::uuid.eq(head_uuid),
            schema::head::branch_id.eq(branch_id),
            schema::head::created.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert head");

    let head_id: HeadId = diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get head id");

    // Update branch to point to head
    let updated = diesel::update(schema::branch::table.filter(schema::branch::id.eq(branch_id)))
        .set(schema::branch::head_id.eq(head_id))
        .execute(conn)
        .expect("Failed to update branch head_id");
    assert_eq!(updated, 1, "expected exactly 1 branch row updated");

    BranchIds { branch_id, head_id }
}

/// Create a version for testing.
pub fn create_version(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    version_uuid: &str,
    version_number: i32,
    hash: Option<&str>,
) -> VersionId {
    let values = if let Some(h) = hash {
        diesel::insert_into(schema::version::table)
            .values((
                schema::version::uuid.eq(version_uuid),
                schema::version::project_id.eq(project_id),
                schema::version::number.eq(version_number),
                schema::version::hash.eq(h),
            ))
            .execute(conn)
    } else {
        diesel::insert_into(schema::version::table)
            .values((
                schema::version::uuid.eq(version_uuid),
                schema::version::project_id.eq(project_id),
                schema::version::number.eq(version_number),
            ))
            .execute(conn)
    };
    values.expect("Failed to insert version");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get version id")
}

/// Link a version to a head.
pub fn create_head_version(
    conn: &mut SqliteConnection,
    head_id: HeadId,
    version_id: VersionId,
) -> HeadVersionId {
    diesel::insert_into(schema::head_version::table)
        .values((
            schema::head_version::head_id.eq(head_id),
            schema::head_version::version_id.eq(version_id),
        ))
        .execute(conn)
        .expect("Failed to insert head_version");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get head_version id")
}

/// Create a testbed for testing.
pub fn create_testbed(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    testbed_uuid: &str,
    testbed_name: &str,
    testbed_slug: &str,
) -> TestbedId {
    diesel::insert_into(schema::testbed::table)
        .values((
            schema::testbed::uuid.eq(testbed_uuid),
            schema::testbed::project_id.eq(project_id),
            schema::testbed::name.eq(testbed_name),
            schema::testbed::slug.eq(testbed_slug),
            schema::testbed::created.eq(DateTime::TEST),
            schema::testbed::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert testbed");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get testbed id")
}

/// Create a measure for testing.
pub fn create_measure(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    measure_uuid: &str,
    measure_name: &str,
    measure_slug: &str,
) -> MeasureId {
    diesel::insert_into(schema::measure::table)
        .values((
            schema::measure::uuid.eq(measure_uuid),
            schema::measure::project_id.eq(project_id),
            schema::measure::name.eq(measure_name),
            schema::measure::slug.eq(measure_slug),
            schema::measure::units.eq("ns"),
            schema::measure::scale.eq("[]"),
            schema::measure::created.eq(DateTime::TEST),
            schema::measure::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert measure");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get measure id")
}

pub fn create_threshold(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    branch_id: BranchId,
    testbed_id: TestbedId,
    measure_id: MeasureId,
    threshold_uuid: &str,
) -> ThresholdId {
    create_threshold_with_dimensions(
        conn,
        project_id,
        branch_id,
        testbed_id,
        None,
        measure_id,
        None,
        threshold_uuid,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "a threshold is every dimension it hangs off"
)]
pub fn create_threshold_with_dimensions(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    branch_id: BranchId,
    testbed_id: TestbedId,
    parameters: Option<ParameterFilter>,
    measure_id: MeasureId,
    metric: Option<MetricName>,
    threshold_uuid: &str,
) -> ThresholdId {
    diesel::insert_into(schema::threshold::table)
        .values((
            schema::threshold::uuid.eq(threshold_uuid),
            schema::threshold::project_id.eq(project_id),
            schema::threshold::branch_id.eq(branch_id),
            schema::threshold::testbed_id.eq(testbed_id),
            schema::threshold::parameters.eq(parameters),
            schema::threshold::measure_id.eq(measure_id),
            schema::threshold::metric.eq(metric),
            schema::threshold::created.eq(DateTime::TEST),
            schema::threshold::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert threshold");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get threshold id")
}

/// Create a model for a threshold.
pub fn create_model(
    conn: &mut SqliteConnection,
    threshold_id: ThresholdId,
    model_uuid: &str,
    test_type: i32,
) -> ModelId {
    diesel::insert_into(schema::model::table)
        .values((
            schema::model::uuid.eq(model_uuid),
            schema::model::threshold_id.eq(threshold_id),
            schema::model::test.eq(test_type),
            schema::model::created.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert model");

    let model_id: ModelId = diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get model id");

    // Update threshold to reference model
    let updated =
        diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(threshold_id)))
            .set(schema::threshold::model_id.eq(model_id))
            .execute(conn)
            .expect("Failed to update threshold with model_id");
    assert_eq!(updated, 1, "expected exactly 1 threshold row updated");

    model_id
}

/// Get all `head_version` records for a given head.
pub fn get_head_versions(conn: &mut SqliteConnection, head_id: HeadId) -> Vec<(HeadId, VersionId)> {
    use diesel::QueryDsl as _;

    schema::head_version::table
        .filter(schema::head_version::head_id.eq(head_id))
        .select((
            schema::head_version::head_id,
            schema::head_version::version_id,
        ))
        .load::<(HeadId, VersionId)>(conn)
        .expect("Failed to get head_versions")
}

/// Get count of `head_version` records for a given head.
pub fn count_head_versions(conn: &mut SqliteConnection, head_id: HeadId) -> i64 {
    schema::head_version::table
        .filter(schema::head_version::head_id.eq(head_id))
        .count()
        .get_result(conn)
        .expect("Failed to count head_versions")
}

/// Get all thresholds for a given branch.
pub fn get_thresholds_for_branch(
    conn: &mut SqliteConnection,
    branch_id: BranchId,
) -> Vec<ThresholdId> {
    schema::threshold::table
        .filter(schema::threshold::branch_id.eq(branch_id))
        .select(schema::threshold::id)
        .load::<ThresholdId>(conn)
        .expect("Failed to get thresholds")
}

/// Get threshold `model_id`.
pub fn get_threshold_model_id(
    conn: &mut SqliteConnection,
    threshold_id: ThresholdId,
) -> Option<ModelId> {
    schema::threshold::table
        .filter(schema::threshold::id.eq(threshold_id))
        .select(schema::threshold::model_id)
        .first::<Option<ModelId>>(conn)
        .expect("Failed to get threshold model_id")
}

/// Arguments for creating a spec.
#[derive(Debug, Clone, Copy)]
pub struct CreateSpecArgs<'a> {
    pub uuid: &'a str,
    pub name: &'a str,
    pub slug: &'a str,
    pub os: &'a str,
    pub architecture: &'a str,
    pub cpu: i32,
    pub memory: i64,
    pub disk: i64,
    pub network: bool,
}

/// Create a spec for testing.
pub fn create_spec(conn: &mut SqliteConnection, args: CreateSpecArgs<'_>) -> SpecId {
    let CreateSpecArgs {
        uuid,
        name,
        slug,
        os,
        architecture,
        cpu,
        memory,
        disk,
        network,
    } = args;
    diesel::insert_into(schema::spec::table)
        .values((
            schema::spec::uuid.eq(uuid),
            schema::spec::name.eq(name),
            schema::spec::slug.eq(slug),
            schema::spec::os.eq(os),
            schema::spec::architecture.eq(architecture),
            schema::spec::cpu.eq(cpu),
            schema::spec::memory.eq(memory),
            schema::spec::disk.eq(disk),
            schema::spec::network.eq(network),
            schema::spec::created.eq(DateTime::TEST),
            schema::spec::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert spec");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get spec id")
}

/// Get testbed `spec_id`.
pub fn get_testbed_spec_id(conn: &mut SqliteConnection, testbed_id: TestbedId) -> Option<SpecId> {
    schema::testbed::table
        .filter(schema::testbed::id.eq(testbed_id))
        .select(schema::testbed::spec_id)
        .first::<Option<SpecId>>(conn)
        .expect("Failed to get testbed spec_id")
}

/// Set testbed `spec_id`.
pub fn set_testbed_spec(conn: &mut SqliteConnection, testbed_id: TestbedId, spec_id: SpecId) {
    let updated = diesel::update(schema::testbed::table.filter(schema::testbed::id.eq(testbed_id)))
        .set(schema::testbed::spec_id.eq(Some(spec_id)))
        .execute(conn)
        .expect("Failed to set testbed spec_id");
    assert_eq!(updated, 1, "expected exactly 1 testbed row updated");
}

/// Clear testbed `spec_id`.
pub fn clear_testbed_spec(conn: &mut SqliteConnection, testbed_id: TestbedId) {
    let updated = diesel::update(schema::testbed::table.filter(schema::testbed::id.eq(testbed_id)))
        .set(schema::testbed::spec_id.eq(None::<SpecId>))
        .execute(conn)
        .expect("Failed to clear testbed spec_id");
    assert_eq!(updated, 1, "expected exactly 1 testbed row updated");
}

/// Set report `spec_id`.
pub fn set_report_spec(conn: &mut SqliteConnection, report_id: ReportId, spec_id: SpecId) {
    let updated = diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
        .set(schema::report::spec_id.eq(Some(spec_id)))
        .execute(conn)
        .expect("Failed to set report spec_id");
    assert_eq!(updated, 1, "expected exactly 1 report row updated");
}

/// Delete a spec by id.
pub fn delete_spec(conn: &mut SqliteConnection, spec_id: SpecId) {
    let deleted = diesel::delete(schema::spec::table.filter(schema::spec::id.eq(spec_id)))
        .execute(conn)
        .expect("Failed to delete spec");
    assert_eq!(deleted, 1, "expected exactly 1 spec row deleted");
}

/// Archive a testbed.
pub fn archive_testbed(conn: &mut SqliteConnection, testbed_id: TestbedId) {
    let updated = diesel::update(schema::testbed::table.filter(schema::testbed::id.eq(testbed_id)))
        .set(schema::testbed::archived.eq(Some(DateTime::TEST)))
        .execute(conn)
        .expect("Failed to archive testbed");
    assert_eq!(updated, 1, "expected exactly 1 testbed row updated");
}

/// Get testbed `archived` timestamp.
pub fn get_testbed_archived(
    conn: &mut SqliteConnection,
    testbed_id: TestbedId,
) -> Option<DateTime> {
    schema::testbed::table
        .filter(schema::testbed::id.eq(testbed_id))
        .select(schema::testbed::archived)
        .first::<Option<DateTime>>(conn)
        .expect("Failed to get testbed archived")
}

/// Create a report for testing.
pub fn create_report(
    conn: &mut SqliteConnection,
    report_uuid: &str,
    project_id: ProjectId,
    head_id: HeadId,
    version_id: VersionId,
    testbed_id: TestbedId,
) -> ReportId {
    diesel::insert_into(schema::report::table)
        .values((
            schema::report::uuid.eq(report_uuid),
            schema::report::project_id.eq(project_id),
            schema::report::head_id.eq(head_id),
            schema::report::version_id.eq(version_id),
            schema::report::testbed_id.eq(testbed_id),
            schema::report::adapter.eq(0),
            schema::report::start_time.eq(DateTime::TEST),
            schema::report::end_time.eq(DateTime::TEST),
            schema::report::created.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert report");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get report id")
}

/// Create a benchmark for testing, with the empty variant every benchmark is born with.
pub fn create_benchmark(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    benchmark_uuid: &str,
    benchmark_name: &str,
    benchmark_slug: &str,
) -> BenchmarkId {
    diesel::insert_into(schema::benchmark::table)
        .values((
            schema::benchmark::uuid.eq(benchmark_uuid),
            schema::benchmark::project_id.eq(project_id),
            schema::benchmark::name.eq(benchmark_name),
            schema::benchmark::slug.eq(benchmark_slug),
            schema::benchmark::created.eq(DateTime::TEST),
            schema::benchmark::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert benchmark");

    let benchmark_id: BenchmarkId = diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get benchmark id");

    create_variant(conn, benchmark_id, &ParameterSet::default());

    benchmark_id
}

/// Create a variant for a benchmark.
pub fn create_variant(
    conn: &mut SqliteConnection,
    benchmark_id: BenchmarkId,
    parameters: &ParameterSet,
) -> VariantId {
    diesel::insert_into(schema::variant::table)
        .values((
            schema::variant::uuid.eq(VariantUuid::new()),
            schema::variant::benchmark_id.eq(benchmark_id),
            schema::variant::parameters.eq(parameters),
            schema::variant::created.eq(DateTime::TEST),
            schema::variant::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert variant");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get variant id")
}

/// Get a benchmark's empty variant.
pub fn get_empty_variant(conn: &mut SqliteConnection, benchmark_id: BenchmarkId) -> VariantId {
    schema::variant::table
        .filter(schema::variant::benchmark_id.eq(benchmark_id))
        .filter(schema::variant::parameters.eq(ParameterSet::default()))
        .select(schema::variant::id)
        .first(conn)
        .expect("Failed to get empty variant")
}

/// Create a report benchmark for testing, on the benchmark's empty variant.
pub fn create_report_benchmark(
    conn: &mut SqliteConnection,
    report_benchmark_uuid: &str,
    report_id: ReportId,
    iteration: i32,
    benchmark_id: BenchmarkId,
) -> ReportBenchmarkId {
    let variant_id = get_empty_variant(conn, benchmark_id);
    create_report_benchmark_for_variant(
        conn,
        report_benchmark_uuid,
        report_id,
        iteration,
        benchmark_id,
        variant_id,
    )
}

/// Create a report benchmark for testing, on an explicit variant.
pub fn create_report_benchmark_for_variant(
    conn: &mut SqliteConnection,
    report_benchmark_uuid: &str,
    report_id: ReportId,
    iteration: i32,
    benchmark_id: BenchmarkId,
    variant_id: VariantId,
) -> ReportBenchmarkId {
    diesel::insert_into(schema::report_benchmark::table)
        .values((
            schema::report_benchmark::uuid.eq(report_benchmark_uuid),
            schema::report_benchmark::report_id.eq(report_id),
            schema::report_benchmark::iteration.eq(iteration),
            schema::report_benchmark::benchmark_id.eq(benchmark_id),
            schema::report_benchmark::variant_id.eq(variant_id),
        ))
        .execute(conn)
        .expect("Failed to insert report_benchmark");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get report_benchmark id")
}

/// Create a metric for testing: the conventional point estimate.
pub fn create_metric(
    conn: &mut SqliteConnection,
    metric_uuid: &str,
    report_benchmark_id: ReportBenchmarkId,
    measure_id: MeasureId,
    value: f64,
) -> MetricId {
    create_named_metric(
        conn,
        metric_uuid,
        report_benchmark_id,
        measure_id,
        &MetricName::value(),
        value,
    )
}

/// Create a metric for testing under any name.
pub fn create_named_metric(
    conn: &mut SqliteConnection,
    metric_uuid: &str,
    report_benchmark_id: ReportBenchmarkId,
    measure_id: MeasureId,
    name: &MetricName,
    value: f64,
) -> MetricId {
    diesel::insert_into(schema::metric::table)
        .values((
            schema::metric::uuid.eq(metric_uuid),
            schema::metric::report_benchmark_id.eq(report_benchmark_id),
            schema::metric::measure_id.eq(measure_id),
            schema::metric::name.eq(name),
            schema::metric::value.eq(value),
        ))
        .execute(conn)
        .expect("Failed to insert metric");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get metric id")
}

/// Create a boundary for testing.
pub fn create_boundary(
    conn: &mut SqliteConnection,
    boundary_uuid: &str,
    metric_id: MetricId,
    threshold_id: ThresholdId,
    model_id: ModelId,
) -> BoundaryId {
    diesel::insert_into(schema::boundary::table)
        .values((
            schema::boundary::uuid.eq(boundary_uuid),
            schema::boundary::metric_id.eq(metric_id),
            schema::boundary::threshold_id.eq(threshold_id),
            schema::boundary::model_id.eq(model_id),
        ))
        .execute(conn)
        .expect("Failed to insert boundary");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get boundary id")
}

/// Create an alert for testing, under its boundary's threshold and that threshold's project.
pub fn create_alert(
    conn: &mut SqliteConnection,
    alert_uuid: &str,
    boundary_id: BoundaryId,
    boundary_limit: BoundaryLimit,
    status: AlertStatus,
) -> AlertId {
    let (project_id, threshold_id): (ProjectId, ThresholdId) = schema::boundary::table
        .inner_join(schema::threshold::table)
        .filter(schema::boundary::id.eq(boundary_id))
        .select((schema::threshold::project_id, schema::threshold::id))
        .first(conn)
        .expect("Failed to get the boundary's threshold");
    let (report_id, created): (ReportId, DateTime) = schema::boundary::table
        .inner_join(
            schema::metric::table
                .inner_join(schema::report_benchmark::table.inner_join(schema::report::table)),
        )
        .filter(schema::boundary::id.eq(boundary_id))
        .select((schema::report::id, schema::report::created))
        .first(conn)
        .expect("Failed to get the boundary's report");
    diesel::insert_into(schema::alert::table)
        .values((
            schema::alert::uuid.eq(alert_uuid),
            schema::alert::project_id.eq(project_id),
            schema::alert::report_id.eq(report_id),
            schema::alert::threshold_id.eq(threshold_id),
            schema::alert::boundary_id.eq(boundary_id),
            schema::alert::boundary_limit.eq(boundary_limit),
            schema::alert::status.eq(status),
            schema::alert::created.eq(created),
            schema::alert::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert alert");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get alert id")
}

/// Get alert status by id.
pub fn get_alert_status(conn: &mut SqliteConnection, alert_id: AlertId) -> AlertStatus {
    schema::alert::table
        .filter(schema::alert::id.eq(alert_id))
        .select(schema::alert::status)
        .first::<AlertStatus>(conn)
        .expect("Failed to get alert status")
}

/// Get branch `head_id`.
pub fn get_branch_head_id(conn: &mut SqliteConnection, branch_id: BranchId) -> Option<HeadId> {
    schema::branch::table
        .filter(schema::branch::id.eq(branch_id))
        .select(schema::branch::head_id)
        .first::<Option<HeadId>>(conn)
        .expect("Failed to get branch head_id")
}

/// Get head `replaced` timestamp.
pub fn get_head_replaced(conn: &mut SqliteConnection, head_id: HeadId) -> Option<DateTime> {
    schema::head::table
        .filter(schema::head::id.eq(head_id))
        .select(schema::head::replaced)
        .first::<Option<DateTime>>(conn)
        .expect("Failed to get head replaced")
}

/// Archive a benchmark.
pub fn archive_benchmark(conn: &mut SqliteConnection, benchmark_id: BenchmarkId) {
    let updated =
        diesel::update(schema::benchmark::table.filter(schema::benchmark::id.eq(benchmark_id)))
            .set(schema::benchmark::archived.eq(Some(DateTime::TEST)))
            .execute(conn)
            .expect("Failed to archive benchmark");
    assert_eq!(updated, 1, "expected exactly 1 benchmark row updated");
}

/// Archive a measure.
pub fn archive_measure(conn: &mut SqliteConnection, measure_id: MeasureId) {
    let updated = diesel::update(schema::measure::table.filter(schema::measure::id.eq(measure_id)))
        .set(schema::measure::archived.eq(Some(DateTime::TEST)))
        .execute(conn)
        .expect("Failed to archive measure");
    assert_eq!(updated, 1, "expected exactly 1 measure row updated");
}

/// Get benchmark `archived` timestamp.
pub fn get_benchmark_archived(
    conn: &mut SqliteConnection,
    benchmark_id: BenchmarkId,
) -> Option<DateTime> {
    schema::benchmark::table
        .filter(schema::benchmark::id.eq(benchmark_id))
        .select(schema::benchmark::archived)
        .first::<Option<DateTime>>(conn)
        .expect("Failed to get benchmark archived")
}

/// Get measure `archived` timestamp.
pub fn get_measure_archived(
    conn: &mut SqliteConnection,
    measure_id: MeasureId,
) -> Option<DateTime> {
    schema::measure::table
        .filter(schema::measure::id.eq(measure_id))
        .select(schema::measure::archived)
        .first::<Option<DateTime>>(conn)
        .expect("Failed to get measure archived")
}

/// Create a plot for testing.
pub fn create_plot(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    uuid: &str,
    rank: i64,
) -> PlotId {
    diesel::insert_into(schema::plot::table)
        .values((
            schema::plot::uuid.eq(uuid),
            schema::plot::project_id.eq(project_id),
            schema::plot::rank.eq(rank),
            schema::plot::lower_value.eq(true),
            schema::plot::upper_value.eq(true),
            schema::plot::lower_boundary.eq(false),
            schema::plot::upper_boundary.eq(false),
            schema::plot::x_axis.eq(XAxis::DateTime),
            schema::plot::y_axis.eq(YAxis::Auto),
            schema::plot::points.eq(0),
            schema::plot::window.eq(2_592_000i64),
            schema::plot::formulas.eq("[]"),
            schema::plot::created.eq(DateTime::TEST),
            schema::plot::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert plot");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get plot id")
}

/// Get plot rank.
pub fn get_plot_rank(conn: &mut SqliteConnection, plot_id: PlotId) -> i64 {
    schema::plot::table
        .filter(schema::plot::id.eq(plot_id))
        .select(schema::plot::rank)
        .first::<i64>(conn)
        .expect("Failed to get plot rank")
}

/// Get plot branch IDs.
pub fn get_plot_branches(conn: &mut SqliteConnection, plot_id: PlotId) -> Vec<BranchId> {
    schema::plot_branch::table
        .filter(schema::plot_branch::plot_id.eq(plot_id))
        .order(schema::plot_branch::rank.asc())
        .select(schema::plot_branch::branch_id)
        .load(conn)
        .expect("Failed to get plot branches")
}

/// Get plot testbed IDs.
pub fn get_plot_testbeds(conn: &mut SqliteConnection, plot_id: PlotId) -> Vec<TestbedId> {
    schema::plot_testbed::table
        .filter(schema::plot_testbed::plot_id.eq(plot_id))
        .order(schema::plot_testbed::rank.asc())
        .select(schema::plot_testbed::testbed_id)
        .load(conn)
        .expect("Failed to get plot testbeds")
}

/// Get plot benchmark IDs.
pub fn get_plot_benchmarks(conn: &mut SqliteConnection, plot_id: PlotId) -> Vec<BenchmarkId> {
    schema::plot_benchmark::table
        .filter(schema::plot_benchmark::plot_id.eq(plot_id))
        .order(schema::plot_benchmark::rank.asc())
        .select(schema::plot_benchmark::benchmark_id)
        .load(conn)
        .expect("Failed to get plot benchmarks")
}

/// IDs a job row needs: its organization, report, and spec.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Copy)]
pub struct JobFixture {
    pub project_id: ProjectId,
    pub organization_id: OrganizationId,
    pub report_id: ReportId,
    pub spec_id: SpecId,
}

/// Create the base entities, a report, and a spec for jobs to run on.
#[cfg(feature = "plus")]
pub fn create_job_fixture(conn: &mut SqliteConnection) -> JobFixture {
    let base = create_base_entities(conn);
    let branch = create_branch_with_head(
        conn,
        base.project_id,
        "00000000-0000-0000-0000-000000000010",
        "main",
        "main",
        "00000000-0000-0000-0000-000000000011",
    );
    let testbed_id = create_testbed(
        conn,
        base.project_id,
        "00000000-0000-0000-0000-000000000020",
        "localhost",
        "localhost",
    );
    let version_id = create_version(
        conn,
        base.project_id,
        "00000000-0000-0000-0000-000000000030",
        0,
        None,
    );
    create_head_version(conn, branch.head_id, version_id);
    let report_id = create_report(
        conn,
        "00000000-0000-0000-0000-000000000040",
        base.project_id,
        branch.head_id,
        version_id,
        testbed_id,
    );
    let spec_id = create_spec(
        conn,
        CreateSpecArgs {
            uuid: "00000000-0000-0000-0000-000000000050",
            name: "Test Spec",
            slug: "test-spec",
            os: "linux",
            architecture: "x86_64",
            cpu: 2,
            memory: 0x0001_0000_0000,
            disk: 0x0002_8000_0000,
            network: false,
        },
    );
    JobFixture {
        project_id: base.project_id,
        organization_id: base.organization_id,
        report_id,
        spec_id,
    }
}

/// Create a job in the given status.
#[cfg(feature = "plus")]
pub fn create_job(conn: &mut SqliteConnection, fixture: JobFixture, status: JobStatus) -> JobId {
    let config = serde_json::json!({
        "registry": "https://registry.bencher.dev",
        "project": "00000000-0000-0000-0000-000000000002",
        "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        "timeout": 3600
    });
    diesel::insert_into(schema::job::table)
        .values((
            schema::job::uuid.eq(JobUuid::new()),
            schema::job::report_id.eq(fixture.report_id),
            schema::job::project_id.eq(fixture.project_id),
            schema::job::organization_id.eq(fixture.organization_id),
            schema::job::source_ip.eq("127.0.0.1"),
            schema::job::spec_id.eq(fixture.spec_id),
            schema::job::config.eq(config.to_string()),
            schema::job::timeout.eq(3600),
            schema::job::priority.eq(Priority::Plus),
            schema::job::status.eq(status),
            schema::job::created.eq(DateTime::TEST),
            schema::job::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert job");

    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get job id")
}

/// Create a runner for the executions of jobs, and return its ID.
#[cfg(feature = "plus")]
pub fn create_runner(conn: &mut SqliteConnection) -> i32 {
    diesel::insert_into(schema::runner::table)
        .values((
            schema::runner::uuid.eq("00000000-0000-0000-0000-000000000090"),
            schema::runner::name.eq("runner"),
            schema::runner::slug.eq("runner"),
            schema::runner::key_hash.eq("0".repeat(64)),
            schema::runner::created.eq(DateTime::TEST),
            schema::runner::modified.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert runner");
    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get runner id")
}

/// A `.pprof` file that a job of 2 iterations left, and what the job ran.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Copy)]
pub struct ProfileFixture {
    pub runner_id: i32,
    pub image: &'static str,
    pub command: &'static [&'static str],
    pub path: &'static str,
    pub evicted: bool,
    /// Whether an iteration of the job left it, and not Bencher.
    pub by_the_job: bool,
}

/// Create a processed job of the fixture's report, with the file and the execution that left it.
#[cfg(feature = "plus")]
pub fn create_profile(
    conn: &mut SqliteConnection,
    fixture: JobFixture,
    profile: ProfileFixture,
) -> ArtifactId {
    let report_id = fixture.report_id;
    let job_id = create_job(conn, fixture, JobStatus::Processed);
    let config = serde_json::json!({
        "registry": "https://registry.bencher.dev",
        "project": "00000000-0000-0000-0000-000000000002",
        "digest": format!("sha256:{}", "0".repeat(64)),
        "image": profile.image,
        "cmd": profile.command,
        "timeout": 3600,
        "iter": 2,
        "profile": true,
    });
    diesel::update(schema::job::table.filter(schema::job::id.eq(job_id)))
        .set(schema::job::config.eq(config.to_string()))
        .execute(conn)
        .expect("Failed to set job config");
    diesel::insert_into(schema::job_execution::table)
        .values((
            schema::job_execution::uuid.eq(JobUuid::new()),
            schema::job_execution::job_id.eq(job_id),
            schema::job_execution::report_id.eq(report_id),
            schema::job_execution::iteration.eq(if profile.by_the_job { 1 } else { 2 }),
            schema::job_execution::runner_id.eq(profile.runner_id),
            schema::job_execution::timeout.eq(3600),
            schema::job_execution::status.eq(2),
            schema::job_execution::sent.eq(DateTime::TEST),
            schema::job_execution::last_heartbeat.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert job_execution");
    let execution_id: i32 = diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get job_execution id");
    diesel::insert_into(schema::artifact::table)
        .values((
            schema::artifact::uuid.eq(ArtifactUuid::new()),
            schema::artifact::report_id.eq(report_id),
            schema::artifact::job_execution_id.eq(execution_id),
            schema::artifact::iteration.eq(0),
            schema::artifact::path.eq(profile.path),
            schema::artifact::kind.eq("pprof"),
            schema::artifact::digest.eq(format!("sha256:{}", "0".repeat(64))),
            schema::artifact::size.eq(1i64),
            schema::artifact::created.eq(DateTime::TEST),
            schema::artifact::evicted.eq(profile.evicted.then_some(DateTime::TEST)),
        ))
        .execute(conn)
        .expect("Failed to insert artifact");
    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get artifact id")
}

/// The line, version, threshold, and changepoint model a changepoint needs, on a branch's head.
#[cfg(feature = "plus")]
#[derive(Debug, Clone)]
pub struct ChangepointFixture {
    pub line: ChangepointLine,
    pub version_id: VersionId,
    pub threshold_id: ThresholdId,
    pub model_id: ModelId,
}

/// Create a testbed, measure, benchmark, version on the head, and a threshold whose changepoint
/// slot holds a changepoint model, all named apart from the other helpers' defaults by `label`.
#[cfg(feature = "plus")]
pub fn create_changepoint_fixture(
    conn: &mut SqliteConnection,
    project_id: ProjectId,
    branch: BranchIds,
    label: u8,
) -> ChangepointFixture {
    let uuid = |kind: u8| format!("00000000-0000-0000-00c{kind:x}-0000000000{label:02x}");
    let name = format!("changepoint-{label}");
    let testbed_id = create_testbed(conn, project_id, &uuid(1), &name, &name);
    let measure_id = create_measure(conn, project_id, &uuid(2), &name, &name);
    let benchmark_id = create_benchmark(conn, project_id, &uuid(3), &name, &name);
    let variant_id = get_empty_variant(conn, benchmark_id);
    let version_id = create_version(conn, project_id, &uuid(4), i32::from(label), None);
    create_head_version(conn, branch.head_id, version_id);
    let threshold_id = create_threshold(
        conn,
        project_id,
        branch.branch_id,
        testbed_id,
        measure_id,
        &uuid(5),
    );
    diesel::insert_into(schema::model::table)
        .values((
            schema::model::uuid.eq(uuid(6)),
            schema::model::threshold_id.eq(threshold_id),
            schema::model::test.eq(bencher_json::ModelTest::Changepoint),
            schema::model::max_sample_size.eq(50),
            schema::model::upper_boundary.eq(0.05),
            schema::model::significance.eq(0.001),
            schema::model::confirmations.eq(5),
            schema::model::created.eq(DateTime::TEST),
        ))
        .execute(conn)
        .expect("Failed to insert changepoint model");
    let model_id: ModelId = diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get changepoint model id");
    diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(threshold_id)))
        .set(schema::threshold::changepoint_model_id.eq(model_id))
        .execute(conn)
        .expect("Failed to fill the changepoint slot");
    ChangepointFixture {
        line: ChangepointLine {
            project_id,
            head_id: branch.head_id,
            testbed_id,
            spec_id: None,
            benchmark_id,
            variant_id,
            measure_id,
            metric: MetricName::value(),
        },
        version_id,
        threshold_id,
        model_id,
    }
}

/// A step from 100 to 110, as the port measures one.
#[cfg(feature = "plus")]
pub const MEASURED_STEP: bencher_changepoint::Changepoint = bencher_changepoint::Changepoint {
    index: 50,
    mean_before: 100.0,
    mean_after: 110.0,
    stddev_before: 2.0,
    stddev_after: 2.5,
    pvalue: 0.000_1,
    tstatistic: -21.5,
    degrees_of_freedom: 98,
};

/// What a scan found at a changepoint, read from points that hash to 0.
#[cfg(feature = "plus")]
pub fn scanned(changepoint: &bencher_changepoint::Changepoint) -> Scanned<'_> {
    Scanned {
        changepoint,
        points_hash: 0,
    }
}

/// Create a changepoint on the fixture's line, inserted as a candidate at `created` and then
/// set to `state` as it stands.
#[cfg(feature = "plus")]
pub fn create_changepoint(
    conn: &mut SqliteConnection,
    fixture: &ChangepointFixture,
    state: ChangepointState,
    created: DateTime,
) -> ChangepointId {
    let changepoint_id = InsertChangepoint::candidate(
        conn,
        fixture.line.clone(),
        fixture.version_id,
        fixture.threshold_id,
        fixture.model_id,
        scanned(&MEASURED_STEP),
        created,
    )
    .expect("Failed to insert changepoint");
    diesel::update(schema::changepoint::table.filter(schema::changepoint::id.eq(changepoint_id)))
        .set(schema::changepoint::status.eq(state))
        .execute(conn)
        .expect("Failed to set changepoint status");
    changepoint_id
}

/// Get a changepoint row by id, if it is still there.
#[cfg(feature = "plus")]
pub fn find_changepoint(
    conn: &mut SqliteConnection,
    changepoint_id: ChangepointId,
) -> Option<QueryChangepoint> {
    use diesel::{OptionalExtension as _, SelectableHelper as _};

    schema::changepoint::table
        .filter(schema::changepoint::id.eq(changepoint_id))
        .select(QueryChangepoint::as_select())
        .first(conn)
        .optional()
        .expect("Failed to get changepoint")
}
