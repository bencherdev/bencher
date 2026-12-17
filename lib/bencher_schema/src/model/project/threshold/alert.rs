use bencher_json::{
    AlertUuid, DateTime, MetricName, ReportUuid,
    project::{
        alert::{AlertStatus, JsonAlert, JsonPerfAlert, UpdateAlertStatus},
        boundary::BoundaryLimit,
        report::Iteration,
    },
};
use diesel::{
    BoolExpressionMethods as _, BoxableExpression, ExpressionMethods as _, JoinOnDsl as _,
    NullableExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableExpression,
    SelectableHelper as _,
};
use dropshot::HttpError;

use super::{
    QueryThreshold, ThresholdId,
    boundary::{BoundaryId, QueryBoundary},
};
use crate::{
    context::DbConnection,
    error::resource_not_found_err,
    macros::{
        fn_get::{fn_get, fn_get_id, fn_get_uuid},
        sql::max,
    },
    model::{
        project::{
            ProjectId, QueryProject,
            benchmark::QueryBenchmark,
            branch::{head::HeadId, version::VersionId},
            metric::{QueryMetric, bound_join, metric_lower_value, metric_upper_value},
            report::ReportId,
            variant::QueryVariant,
        },
        spec::SpecId,
    },
    schema::{self, alert as alert_table},
};

crate::macros::typed_id::typed_id!(AlertId);

#[derive(Debug, Clone, diesel::Queryable, diesel::Selectable)]
#[diesel(table_name = alert_table)]
pub struct QueryAlert {
    pub id: AlertId,
    pub uuid: AlertUuid,
    pub project_id: ProjectId,
    pub report_id: ReportId,
    pub threshold_id: ThresholdId,
    pub boundary_id: BoundaryId,
    pub boundary_limit: BoundaryLimit,
    pub status: AlertStatus,
    pub created: DateTime,
    pub modified: DateTime,
}

impl QueryAlert {
    fn_get!(alert, AlertId);
    fn_get_id!(alert, AlertId, AlertUuid);
    fn_get_uuid!(alert, AlertId, AlertUuid);

    pub fn from_uuid(
        conn: &mut DbConnection,
        project_id: ProjectId,
        uuid: AlertUuid,
    ) -> Result<Self, HttpError> {
        schema::alert::table
            .filter(schema::alert::uuid.eq(uuid.to_string()))
            .filter(schema::alert::project_id.eq(project_id))
            .select(Self::as_select())
            .first(conn)
            .map_err(resource_not_found_err!(Alert, (project_id, uuid)))
    }

    /// Date each alert of a report that holds its results whole or not at all at `raised`, when
    /// the report became whole, in the transaction that makes it whole. The digest skips the
    /// alerts until then, so a digest window that closed while the report was written misses
    /// none of them.
    pub fn raise(
        conn: &mut DbConnection,
        report_id: ReportId,
        raised: DateTime,
    ) -> diesel::QueryResult<()> {
        diesel::update(schema::alert::table.filter(schema::alert::report_id.eq(report_id)))
            .set((
                schema::alert::created.eq(raised),
                schema::alert::modified.eq(max(schema::alert::modified, raised)),
            ))
            .execute(conn)
            .map(drop)
    }

    pub fn silence_all(
        conn: &mut DbConnection,
        head_id: HeadId,
        now: DateTime,
    ) -> diesel::QueryResult<usize> {
        let alerts =
            schema::alert::table
                .inner_join(schema::boundary::table.inner_join(
                    schema::metric::table.inner_join(
                        schema::report_benchmark::table.inner_join(schema::report::table),
                    ),
                ))
                .filter(schema::report::head_id.eq(head_id))
                .select(schema::alert::id)
                .load::<AlertId>(conn)?;

        if alerts.is_empty() {
            return Ok(0);
        }

        let silenced_alert = UpdateAlert::silence(now);
        diesel::update(schema::alert::table.filter(schema::alert::id.eq_any(&alerts)))
            .set(&silenced_alert)
            .execute(conn)
    }

    pub fn into_json(self, conn: &mut DbConnection) -> Result<JsonAlert, HttpError> {
        let context = self.context(conn)?;
        let project = QueryProject::get(conn, context.query_benchmark.project_id)?;
        self.into_json_for_report(conn, &project, context)
    }

    /// The alert's JSON, for a caller that already holds the alert's project.
    pub fn into_json_for_project(
        self,
        conn: &mut DbConnection,
        project: &QueryProject,
    ) -> Result<JsonAlert, HttpError> {
        let context = self.context(conn)?;
        self.into_json_for_report(conn, project, context)
    }

    fn context(&self, conn: &mut DbConnection) -> Result<AlertContext, HttpError> {
        let (
            report_uuid,
            head_id,
            version_id,
            spec_id,
            iteration,
            query_benchmark,
            query_variant,
            query_boundary,
            query_metric,
            lower_value,
            upper_value,
        ) = schema::alert::table
            .filter(schema::alert::id.eq(self.id))
            // The alert names its boundary, the boundary names its metric row, and
            // that row names the variant it was measured under. Each hop is an
            // identifier seek off the hop before it.
            .inner_join(
                schema::boundary::table.on(schema::boundary::id.eq(schema::alert::boundary_id)),
            )
            .inner_join(schema::metric::table.on(schema::metric::id.eq(schema::boundary::metric_id)))
            .inner_join(
                schema::report_benchmark::table
                    .on(schema::report_benchmark::id.eq(schema::metric::report_benchmark_id)),
            )
            .inner_join(
                schema::report::table.on(schema::report::id.eq(schema::report_benchmark::report_id)),
            )
            .inner_join(
                schema::benchmark::table
                    .on(schema::benchmark::id.eq(schema::report_benchmark::benchmark_id)),
            )
            .inner_join(
                schema::variant::table
                    .on(schema::variant::id.eq(schema::report_benchmark::variant_id)),
            )
            .left_join(bound_join!(metric_lower_value, MetricName::lower_value()))
            .left_join(bound_join!(metric_upper_value, MetricName::upper_value()))
            .select((
                schema::report::uuid,
                schema::report::head_id,
                schema::report::version_id,
                schema::report::spec_id,
                schema::report_benchmark::iteration,
                QueryBenchmark::as_select(),
                QueryVariant::as_select(),
                QueryBoundary::as_select(),
                QueryMetric::as_select(),
                metric_lower_value
                    .field(schema::metric::value)
                    .nullable(),
                metric_upper_value
                    .field(schema::metric::value)
                    .nullable(),
            ))
            .first::<(
                ReportUuid,
                HeadId,
                VersionId,
                Option<SpecId>,
                Iteration,
                QueryBenchmark,
                QueryVariant,
                QueryBoundary,
                QueryMetric,
                Option<f64>,
                Option<f64>,
            )>(conn)
            .map_err(resource_not_found_err!(Alert, self))?;
        Ok(AlertContext {
            report_uuid,
            head_id,
            version_id,
            spec_id,
            iteration,
            query_benchmark,
            query_variant,
            query_boundary,
            query_metric,
            lower_value,
            upper_value,
        })
    }

    pub fn into_json_for_report(
        self,
        conn: &mut DbConnection,
        project: &QueryProject,
        context: AlertContext,
    ) -> Result<JsonAlert, HttpError> {
        let Self {
            uuid,
            boundary_limit,
            status,
            created,
            modified,
            ..
        } = self;
        let AlertContext {
            report_uuid,
            head_id,
            version_id,
            spec_id,
            iteration,
            query_benchmark,
            query_variant,
            query_boundary,
            query_metric,
            lower_value,
            upper_value,
        } = context;
        let threshold = QueryThreshold::get_alert_json(
            conn,
            query_boundary.threshold_id,
            query_boundary.model_id,
            head_id,
            version_id,
            spec_id,
        )?;
        let value = query_metric.value.into();
        let json_metric = (query_metric.name == MetricName::value())
            .then(|| query_metric.triple_with(lower_value, upper_value));
        let json_variant = query_variant.into_json_for_benchmark(&query_benchmark);
        Ok(JsonAlert {
            uuid,
            report: report_uuid,
            iteration,
            benchmark: query_benchmark.into_json_for_project(project),
            variant: json_variant,
            value,
            metric: json_metric,
            threshold,
            boundary: query_boundary.into_json(),
            limit: boundary_limit,
            status,
            created,
            modified,
        })
    }

    pub fn into_perf_json(self) -> JsonPerfAlert {
        let Self {
            uuid,
            boundary_limit,
            status,
            modified,
            ..
        } = self;
        JsonPerfAlert {
            uuid,
            limit: boundary_limit,
            status,
            modified,
        }
    }
}

/// Everything an alert's JSON needs beyond the alert row itself.
///
/// The report response reads all of it for every alert it embeds in one query, and
/// the alert endpoint reads it for one alert, so it travels as a value rather than
/// as a dozen positional arguments.
pub struct AlertContext {
    pub report_uuid: ReportUuid,
    pub head_id: HeadId,
    pub version_id: VersionId,
    pub spec_id: Option<SpecId>,
    pub iteration: Iteration,
    pub query_benchmark: QueryBenchmark,
    pub query_variant: QueryVariant,
    pub query_boundary: QueryBoundary,
    pub query_metric: QueryMetric,
    pub lower_value: Option<f64>,
    pub upper_value: Option<f64>,
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = alert_table)]
pub struct InsertAlert {
    pub uuid: AlertUuid,
    pub project_id: ProjectId,
    pub report_id: ReportId,
    pub threshold_id: ThresholdId,
    pub boundary_id: BoundaryId,
    pub boundary_limit: BoundaryLimit,
    pub status: AlertStatus,
    pub created: DateTime,
    pub modified: DateTime,
}

impl InsertAlert {
    /// Insert a new alert for the given boundary, raised by the report created at `created`.
    /// Must be called within a transaction.
    pub fn insert(
        conn: &mut DbConnection,
        project_id: ProjectId,
        report_id: ReportId,
        created: DateTime,
        threshold_id: ThresholdId,
        boundary_id: BoundaryId,
        boundary_limit: BoundaryLimit,
    ) -> diesel::QueryResult<()> {
        let insert_alert = Self {
            uuid: AlertUuid::new(),
            project_id,
            report_id,
            threshold_id,
            boundary_id,
            boundary_limit,
            status: AlertStatus::default(),
            created,
            modified: DateTime::now(),
        };

        diesel::insert_into(schema::alert::table)
            .values(&insert_alert)
            .execute(conn)?;

        Ok(())
    }
}

#[derive(Debug, Clone, diesel::AsChangeset)]
#[diesel(table_name = alert_table)]
pub struct UpdateAlert {
    pub status: Option<AlertStatus>,
    pub modified: DateTime,
}

impl UpdateAlert {
    pub fn status_change(status: Option<UpdateAlertStatus>, now: DateTime) -> Self {
        Self {
            status: status.map(Into::into),
            modified: now,
        }
    }

    pub fn silence(now: DateTime) -> Self {
        Self {
            status: Some(AlertStatus::Silenced),
            modified: now,
        }
    }
}

/// Alerts on an archived branch, testbed, or measure, or with `None` or `Some(false)`, on none.
pub fn archived_filter<QS>(
    archived: Option<bool>,
) -> Box<dyn BoxableExpression<QS, diesel::sqlite::Sqlite, SqlType = diesel::sql_types::Bool>>
where
    schema::branch::archived: SelectableExpression<QS>,
    schema::testbed::archived: SelectableExpression<QS>,
    schema::measure::archived: SelectableExpression<QS>,
{
    if let Some(true) = archived {
        Box::new(
            schema::branch::archived
                .is_not_null()
                .or(schema::testbed::archived.is_not_null())
                .or(schema::measure::archived.is_not_null()),
        )
    } else {
        Box::new(
            schema::branch::archived
                .is_null()
                .and(schema::testbed::archived.is_null())
                .and(schema::measure::archived.is_null()),
        )
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        DateTime,
        project::{alert::AlertStatus, boundary::BoundaryLimit},
    };
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    #[cfg(feature = "plus")]
    use crate::test_util::{
        CreateSpecArgs, clear_testbed_spec, create_spec, set_report_spec, set_testbed_spec,
    };

    use crate::{
        schema,
        test_util::{
            create_alert, create_base_entities, create_benchmark, create_boundary,
            create_branch_with_head, create_head_version, create_measure, create_metric,
            create_model, create_report, create_report_benchmark, create_testbed, create_threshold,
            create_version, get_alert_status, setup_test_db,
        },
    };

    use super::{AlertId, UpdateAlert};
    use crate::model::project::{
        ProjectId,
        branch::{BranchId, head::HeadId, version::VersionId},
        measure::MeasureId,
        report::ReportId,
        testbed::TestbedId,
    };

    /// Helper to create the full entity chain needed for an alert.
    /// Returns the alert id and the report id.
    #[expect(
        clippy::too_many_arguments,
        reason = "test helper builds full entity chain"
    )]
    fn create_alert_chain(
        conn: &mut diesel::SqliteConnection,
        base_project_id: ProjectId,
        head_id: HeadId,
        version_id: VersionId,
        testbed_id: TestbedId,
        branch_id: BranchId,
        measure_id: MeasureId,
        uuids: &AlertChainUuids<'_>,
    ) -> (AlertId, ReportId) {
        let report_id = create_report(
            conn,
            uuids.report_uuid,
            base_project_id,
            head_id,
            version_id,
            testbed_id,
        );
        let benchmark_id = create_benchmark(
            conn,
            base_project_id,
            uuids.benchmark_uuid,
            uuids.benchmark_name,
            uuids.benchmark_slug,
        );
        let report_benchmark_id = create_report_benchmark(
            conn,
            uuids.report_benchmark_uuid,
            report_id,
            0,
            benchmark_id,
        );
        let metric_id = create_metric(
            conn,
            uuids.metric_uuid,
            report_benchmark_id,
            measure_id,
            1.0,
        );
        let threshold_id = create_threshold(
            conn,
            base_project_id,
            branch_id,
            testbed_id,
            measure_id,
            uuids.threshold_uuid,
        );
        let model_id = create_model(conn, threshold_id, uuids.model_uuid, 0);
        let boundary_id =
            create_boundary(conn, uuids.boundary_uuid, metric_id, threshold_id, model_id);
        let alert_id = create_alert(
            conn,
            uuids.alert_uuid,
            boundary_id,
            BoundaryLimit::Upper,
            AlertStatus::Active,
        );
        (alert_id, report_id)
    }

    struct AlertChainUuids<'a> {
        report_uuid: &'a str,
        benchmark_uuid: &'a str,
        benchmark_name: &'a str,
        benchmark_slug: &'a str,
        report_benchmark_uuid: &'a str,
        metric_uuid: &'a str,
        threshold_uuid: &'a str,
        model_uuid: &'a str,
        boundary_uuid: &'a str,
        alert_uuid: &'a str,
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "test requires extensive setup")]
    fn silence_all_updates_all_alerts_for_head() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000011",
        );
        let testbed = create_testbed(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000020",
            "localhost",
            "localhost",
        );
        let version_id = create_version(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000030",
            1,
            None,
        );
        create_head_version(&mut conn, branch.head_id, version_id);
        let measure = create_measure(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000040",
            "latency",
            "latency",
        );

        // Create 3 alerts on the same head
        let (alert1, _) = create_alert_chain(
            &mut conn,
            base.project_id,
            branch.head_id,
            version_id,
            testbed,
            branch.branch_id,
            measure,
            &AlertChainUuids {
                report_uuid: "00000000-0000-0000-0000-000000000100",
                benchmark_uuid: "00000000-0000-0000-0000-000000000101",
                benchmark_name: "bench1",
                benchmark_slug: "bench1",
                report_benchmark_uuid: "00000000-0000-0000-0000-000000000102",
                metric_uuid: "00000000-0000-0000-0000-000000000103",
                threshold_uuid: "00000000-0000-0000-0000-000000000104",
                model_uuid: "00000000-0000-0000-0000-000000000105",
                boundary_uuid: "00000000-0000-0000-0000-000000000106",
                alert_uuid: "00000000-0000-0000-0000-000000000107",
            },
        );
        let measure2 = create_measure(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000041",
            "throughput",
            "throughput",
        );
        let (alert2, _) = create_alert_chain(
            &mut conn,
            base.project_id,
            branch.head_id,
            version_id,
            testbed,
            branch.branch_id,
            measure2,
            &AlertChainUuids {
                report_uuid: "00000000-0000-0000-0000-000000000200",
                benchmark_uuid: "00000000-0000-0000-0000-000000000201",
                benchmark_name: "bench2",
                benchmark_slug: "bench2",
                report_benchmark_uuid: "00000000-0000-0000-0000-000000000202",
                metric_uuid: "00000000-0000-0000-0000-000000000203",
                threshold_uuid: "00000000-0000-0000-0000-000000000204",
                model_uuid: "00000000-0000-0000-0000-000000000205",
                boundary_uuid: "00000000-0000-0000-0000-000000000206",
                alert_uuid: "00000000-0000-0000-0000-000000000207",
            },
        );
        let measure3 = create_measure(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000042",
            "filesize",
            "filesize",
        );
        let (alert3, _) = create_alert_chain(
            &mut conn,
            base.project_id,
            branch.head_id,
            version_id,
            testbed,
            branch.branch_id,
            measure3,
            &AlertChainUuids {
                report_uuid: "00000000-0000-0000-0000-000000000300",
                benchmark_uuid: "00000000-0000-0000-0000-000000000301",
                benchmark_name: "bench3",
                benchmark_slug: "bench3",
                report_benchmark_uuid: "00000000-0000-0000-0000-000000000302",
                metric_uuid: "00000000-0000-0000-0000-000000000303",
                threshold_uuid: "00000000-0000-0000-0000-000000000304",
                model_uuid: "00000000-0000-0000-0000-000000000305",
                boundary_uuid: "00000000-0000-0000-0000-000000000306",
                alert_uuid: "00000000-0000-0000-0000-000000000307",
            },
        );

        // All should be Active
        assert_eq!(get_alert_status(&mut conn, alert1), AlertStatus::Active);
        assert_eq!(get_alert_status(&mut conn, alert2), AlertStatus::Active);
        assert_eq!(get_alert_status(&mut conn, alert3), AlertStatus::Active);

        // Query alert IDs for this head
        let alert_ids: Vec<AlertId> =
            schema::alert::table
                .inner_join(schema::boundary::table.inner_join(
                    schema::metric::table.inner_join(
                        schema::report_benchmark::table.inner_join(schema::report::table),
                    ),
                ))
                .filter(schema::report::head_id.eq(branch.head_id))
                .select(schema::alert::id)
                .load::<AlertId>(&mut conn)
                .expect("Failed to query alerts");
        assert_eq!(alert_ids.len(), 3);

        // Bulk silence using eq_any
        let silenced_alert = UpdateAlert::silence(DateTime::TEST);
        diesel::update(schema::alert::table.filter(schema::alert::id.eq_any(&alert_ids)))
            .set(&silenced_alert)
            .execute(&mut conn)
            .expect("Failed to bulk silence alerts");

        // Verify all are now Silenced
        assert_eq!(get_alert_status(&mut conn, alert1), AlertStatus::Silenced);
        assert_eq!(get_alert_status(&mut conn, alert2), AlertStatus::Silenced);
        assert_eq!(get_alert_status(&mut conn, alert3), AlertStatus::Silenced);
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "test requires extensive setup")]
    fn silence_all_ignores_other_heads() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch1 = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000011",
        );
        let branch2 = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000012",
            "feature",
            "feature",
            "00000000-0000-0000-0000-000000000013",
        );
        let testbed = create_testbed(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000020",
            "localhost",
            "localhost",
        );
        let version_id = create_version(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000030",
            1,
            None,
        );
        create_head_version(&mut conn, branch1.head_id, version_id);
        create_head_version(&mut conn, branch2.head_id, version_id);
        let measure = create_measure(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000040",
            "latency",
            "latency",
        );

        // Create alert on head1
        let (alert_head1, _) = create_alert_chain(
            &mut conn,
            base.project_id,
            branch1.head_id,
            version_id,
            testbed,
            branch1.branch_id,
            measure,
            &AlertChainUuids {
                report_uuid: "00000000-0000-0000-0000-000000000100",
                benchmark_uuid: "00000000-0000-0000-0000-000000000101",
                benchmark_name: "bench1",
                benchmark_slug: "bench1",
                report_benchmark_uuid: "00000000-0000-0000-0000-000000000102",
                metric_uuid: "00000000-0000-0000-0000-000000000103",
                threshold_uuid: "00000000-0000-0000-0000-000000000104",
                model_uuid: "00000000-0000-0000-0000-000000000105",
                boundary_uuid: "00000000-0000-0000-0000-000000000106",
                alert_uuid: "00000000-0000-0000-0000-000000000107",
            },
        );
        let measure2 = create_measure(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000041",
            "throughput",
            "throughput",
        );

        // Create alert on head2
        let (alert_head2, _) = create_alert_chain(
            &mut conn,
            base.project_id,
            branch2.head_id,
            version_id,
            testbed,
            branch2.branch_id,
            measure2,
            &AlertChainUuids {
                report_uuid: "00000000-0000-0000-0000-000000000200",
                benchmark_uuid: "00000000-0000-0000-0000-000000000201",
                benchmark_name: "bench2",
                benchmark_slug: "bench2",
                report_benchmark_uuid: "00000000-0000-0000-0000-000000000202",
                metric_uuid: "00000000-0000-0000-0000-000000000203",
                threshold_uuid: "00000000-0000-0000-0000-000000000204",
                model_uuid: "00000000-0000-0000-0000-000000000205",
                boundary_uuid: "00000000-0000-0000-0000-000000000206",
                alert_uuid: "00000000-0000-0000-0000-000000000207",
            },
        );

        // Silence only head1's alerts
        let head1_alert_ids: Vec<AlertId> =
            schema::alert::table
                .inner_join(schema::boundary::table.inner_join(
                    schema::metric::table.inner_join(
                        schema::report_benchmark::table.inner_join(schema::report::table),
                    ),
                ))
                .filter(schema::report::head_id.eq(branch1.head_id))
                .select(schema::alert::id)
                .load::<AlertId>(&mut conn)
                .expect("Failed to query alerts");

        let silenced_alert = UpdateAlert::silence(DateTime::TEST);
        diesel::update(schema::alert::table.filter(schema::alert::id.eq_any(&head1_alert_ids)))
            .set(&silenced_alert)
            .execute(&mut conn)
            .expect("Failed to silence");

        // head1 alert silenced, head2 alert still active
        assert_eq!(
            get_alert_status(&mut conn, alert_head1),
            AlertStatus::Silenced
        );
        assert_eq!(
            get_alert_status(&mut conn, alert_head2),
            AlertStatus::Active
        );
    }

    #[test]
    fn silence_all_empty_returns_zero() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000011",
        );

        // Query alerts for a head with no alerts
        let alert_ids: Vec<AlertId> =
            schema::alert::table
                .inner_join(schema::boundary::table.inner_join(
                    schema::metric::table.inner_join(
                        schema::report_benchmark::table.inner_join(schema::report::table),
                    ),
                ))
                .filter(schema::report::head_id.eq(branch.head_id))
                .select(schema::alert::id)
                .load::<AlertId>(&mut conn)
                .expect("Failed to query alerts");

        assert_eq!(alert_ids, Vec::new());

        // Replicate the silence_all early-return logic:
        // When alert_ids is empty, the update should affect 0 rows.
        let silenced_alert = UpdateAlert::silence(DateTime::TEST);
        let updated =
            diesel::update(schema::alert::table.filter(schema::alert::id.eq_any(&alert_ids)))
                .set(&silenced_alert)
                .execute(&mut conn)
                .expect("Failed to bulk silence alerts");
        assert_eq!(updated, 0);
    }

    #[cfg(feature = "plus")]
    struct AlertSpecSetup {
        testbed: TestbedId,
        branch: BranchId,
        head: HeadId,
        version: VersionId,
        measure: MeasureId,
        project: ProjectId,
    }

    #[cfg(feature = "plus")]
    fn setup_alert_spec_entities(conn: &mut diesel::SqliteConnection) -> AlertSpecSetup {
        let base = create_base_entities(conn);
        let branch = create_branch_with_head(
            conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000110",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000111",
        );
        let testbed = create_testbed(
            conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000120",
            "localhost",
            "localhost",
        );
        let version = create_version(
            conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000130",
            1,
            None,
        );
        create_head_version(conn, branch.head_id, version);
        let measure = create_measure(
            conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000140",
            "latency",
            "latency",
        );
        AlertSpecSetup {
            testbed,
            branch: branch.branch_id,
            head: branch.head_id,
            version,
            measure,
            project: base.project_id,
        }
    }

    #[cfg(feature = "plus")]
    const ALERT_SPEC_UUIDS: AlertChainUuids<'_> = AlertChainUuids {
        report_uuid: "00000000-0000-0000-0000-000000000200",
        benchmark_uuid: "00000000-0000-0000-0000-000000000201",
        benchmark_name: "bench_spec",
        benchmark_slug: "bench-spec",
        report_benchmark_uuid: "00000000-0000-0000-0000-000000000202",
        metric_uuid: "00000000-0000-0000-0000-000000000203",
        threshold_uuid: "00000000-0000-0000-0000-000000000204",
        model_uuid: "00000000-0000-0000-0000-000000000205",
        boundary_uuid: "00000000-0000-0000-0000-000000000206",
        alert_uuid: "00000000-0000-0000-0000-000000000207",
    };

    #[cfg(feature = "plus")]
    fn spec_a_args() -> CreateSpecArgs<'static> {
        CreateSpecArgs {
            uuid: "00000000-0000-0000-0000-000000000150",
            name: "Spec A",
            slug: "spec-a",
            os: "linux",
            architecture: "x86_64",
            cpu: 4,
            memory: 0x2_0000_0000,
            disk: 0x4000_0000,
            network: false,
        }
    }

    #[cfg(feature = "plus")]
    fn spec_b_args() -> CreateSpecArgs<'static> {
        CreateSpecArgs {
            uuid: "00000000-0000-0000-0000-000000000160",
            name: "Spec B",
            slug: "spec-b",
            os: "linux",
            architecture: "aarch64",
            cpu: 8,
            memory: 0x4_0000_0000,
            disk: 0x8000_0000,
            network: true,
        }
    }

    #[cfg(feature = "plus")]
    #[test]
    fn alert_spec_both_none() {
        use super::QueryAlert;

        let mut conn = setup_test_db();
        let s = setup_alert_spec_entities(&mut conn);
        let (alert_id, _) = create_alert_chain(
            &mut conn,
            s.project,
            s.head,
            s.version,
            s.testbed,
            s.branch,
            s.measure,
            &ALERT_SPEC_UUIDS,
        );

        let alert = QueryAlert::get(&mut conn, alert_id).unwrap();
        let json_alert = alert.into_json(&mut conn).unwrap();
        assert!(
            json_alert.threshold.testbed.spec.is_none(),
            "both report and testbed have no spec"
        );
    }

    #[cfg(feature = "plus")]
    #[test]
    fn alert_spec_both_same() {
        use super::QueryAlert;

        let mut conn = setup_test_db();
        let s = setup_alert_spec_entities(&mut conn);

        let spec_a = create_spec(&mut conn, spec_a_args());
        set_testbed_spec(&mut conn, s.testbed, spec_a);

        let (alert_id, report_id) = create_alert_chain(
            &mut conn,
            s.project,
            s.head,
            s.version,
            s.testbed,
            s.branch,
            s.measure,
            &ALERT_SPEC_UUIDS,
        );
        set_report_spec(&mut conn, report_id, spec_a);

        let alert = QueryAlert::get(&mut conn, alert_id).unwrap();
        let json_alert = alert.into_json(&mut conn).unwrap();
        let spec = json_alert
            .threshold
            .testbed
            .spec
            .expect("spec should be present");
        assert_eq!(
            spec.uuid.to_string(),
            spec_a_args().uuid,
            "alert should use the shared spec"
        );
    }

    #[cfg(feature = "plus")]
    #[test]
    fn alert_spec_no_report_testbed_gains() {
        use super::QueryAlert;

        let mut conn = setup_test_db();
        let s = setup_alert_spec_entities(&mut conn);

        let (alert_id, _) = create_alert_chain(
            &mut conn,
            s.project,
            s.head,
            s.version,
            s.testbed,
            s.branch,
            s.measure,
            &ALERT_SPEC_UUIDS,
        );

        let spec_a = create_spec(&mut conn, spec_a_args());
        set_testbed_spec(&mut conn, s.testbed, spec_a);

        let alert = QueryAlert::get(&mut conn, alert_id).unwrap();
        let json_alert = alert.into_json(&mut conn).unwrap();
        assert!(
            json_alert.threshold.testbed.spec.is_none(),
            "alert should use report spec (None), not testbed's current spec"
        );
    }

    #[cfg(feature = "plus")]
    #[test]
    fn alert_spec_report_has_testbed_changes() {
        use super::QueryAlert;

        let mut conn = setup_test_db();
        let s = setup_alert_spec_entities(&mut conn);

        let spec_a = create_spec(&mut conn, spec_a_args());
        set_testbed_spec(&mut conn, s.testbed, spec_a);

        let (alert_id, report_id) = create_alert_chain(
            &mut conn,
            s.project,
            s.head,
            s.version,
            s.testbed,
            s.branch,
            s.measure,
            &ALERT_SPEC_UUIDS,
        );
        set_report_spec(&mut conn, report_id, spec_a);

        let spec_b = create_spec(&mut conn, spec_b_args());
        set_testbed_spec(&mut conn, s.testbed, spec_b);

        let alert = QueryAlert::get(&mut conn, alert_id).unwrap();
        let json_alert = alert.into_json(&mut conn).unwrap();
        let spec = json_alert
            .threshold
            .testbed
            .spec
            .expect("spec should be present");
        assert_eq!(
            spec.uuid.to_string(),
            spec_a_args().uuid,
            "alert should use report's spec_a, not testbed's current spec_b"
        );
    }

    #[cfg(feature = "plus")]
    #[test]
    fn alert_spec_report_has_testbed_cleared() {
        use super::QueryAlert;

        let mut conn = setup_test_db();
        let s = setup_alert_spec_entities(&mut conn);

        let spec_a = create_spec(&mut conn, spec_a_args());
        set_testbed_spec(&mut conn, s.testbed, spec_a);

        let (alert_id, report_id) = create_alert_chain(
            &mut conn,
            s.project,
            s.head,
            s.version,
            s.testbed,
            s.branch,
            s.measure,
            &ALERT_SPEC_UUIDS,
        );
        set_report_spec(&mut conn, report_id, spec_a);

        clear_testbed_spec(&mut conn, s.testbed);

        let alert = QueryAlert::get(&mut conn, alert_id).unwrap();
        let json_alert = alert.into_json(&mut conn).unwrap();
        let spec = json_alert
            .threshold
            .testbed
            .spec
            .expect("spec should be present");
        assert_eq!(
            spec.uuid.to_string(),
            spec_a_args().uuid,
            "alert should use report's spec_a, even though testbed's spec was cleared"
        );
    }
}
