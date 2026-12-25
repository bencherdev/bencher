#![cfg(feature = "plus")]

//! The ledger of an organization's bare metal runner minutes, written as they are billed. A row
//! names no job, since a job goes with its report and its minutes stay billed.

use bencher_json::DateTime;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::HttpError;

use crate::{
    context::DbConnection,
    error::issue_error,
    model::organization::OrganizationId,
    schema::{self, runner_minute as runner_minute_table},
};

/// The runner minutes billed to the organization from `start_time` to before `end_time`.
pub fn count_runner_minutes(
    conn: &mut DbConnection,
    organization_id: OrganizationId,
    start_time: DateTime,
    end_time: DateTime,
) -> Result<u32, HttpError> {
    schema::runner_minute::table
        .filter(schema::runner_minute::organization_id.eq(organization_id))
        .filter(schema::runner_minute::created.ge(start_time))
        .filter(schema::runner_minute::created.lt(end_time))
        .select(diesel::dsl::sum(schema::runner_minute::minutes))
        .first::<Option<i64>>(conn)
        .map_err(|e| {
            issue_error(
                "Failed to query runner minutes usage",
                &format!("Failed to query runner minutes usage for organization ({organization_id}) between {start_time} and {end_time}."),
                e,
            )
        })?
        .unwrap_or_default()
        .try_into()
        .map_err(|e| {
            issue_error(
                "Failed to count runner minutes usage",
                &format!("Failed to count runner minutes usage for organization ({organization_id}) between {start_time} and {end_time}."),
                e,
            )
        })
}

/// New runner minutes of one job, billed to its organization at `created`.
#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = runner_minute_table)]
pub struct InsertRunnerMinutes {
    pub organization_id: OrganizationId,
    pub minutes: RunnerMinutes,
    pub created: DateTime,
}

impl InsertRunnerMinutes {
    pub fn insert(&self, conn: &mut DbConnection) -> diesel::QueryResult<()> {
        diesel::insert_into(schema::runner_minute::table)
            .values(self)
            .execute(conn)
            .map(|_| ())
    }
}

/// A count of runner minutes, stored as an integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, diesel::AsExpression)]
#[diesel(sql_type = diesel::sql_types::Integer)]
pub struct RunnerMinutes(u32);

impl From<u32> for RunnerMinutes {
    fn from(minutes: u32) -> Self {
        Self(minutes)
    }
}

impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for RunnerMinutes
where
    DB: diesel::backend::Backend,
    for<'a> i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>
        + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
{
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, DB>,
    ) -> diesel::serialize::Result {
        out.set_value(i32::try_from(self.0)?);
        Ok(diesel::serialize::IsNull::No)
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{DateTime, JobStatus};
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _,
    };
    use diesel_migrations::MigrationHarness as _;

    use crate::{
        schema,
        test_util::{create_job, create_job_fixture, setup_test_db},
    };

    // Kills a fill that dates a job by another of its times, such as the latest, or that records a
    // job with nothing billed.
    #[test]
    fn migration_fills_the_ledger_from_every_billed_job() {
        const MIGRATION: &str = "20261225120000";

        fn at(seconds: i64) -> DateTime {
            DateTime::try_from(seconds).unwrap()
        }

        let mut conn = setup_test_db();
        let fixture = create_job_fixture(&mut conn);
        // Foreign keys are off as in `run_migrations`, so a later migration that rebuilds a table reverts.
        conn.batch_execute("PRAGMA foreign_keys = OFF").unwrap();
        loop {
            let version = conn.revert_last_migration(crate::MIGRATIONS).unwrap();
            if version.to_string() == MIGRATION {
                break;
            }
        }
        for (billed, completed, last_heartbeat, started) in [
            (Some(1), Some(40), Some(45), Some(20)),
            (Some(2), None, Some(31), Some(35)),
            (Some(3), None, None, Some(22)),
            (Some(4), None, None, None),
            (Some(0), Some(41), Some(32), Some(23)),
            (None, Some(42), Some(33), Some(24)),
        ] {
            let job_id = create_job(&mut conn, fixture, JobStatus::Processed);
            diesel::update(schema::job::table.filter(schema::job::id.eq(job_id)))
                .set((
                    schema::job::last_billed_minute.eq(billed),
                    schema::job::completed.eq(completed.map(at)),
                    schema::job::last_heartbeat.eq(last_heartbeat.map(at)),
                    schema::job::started.eq(started.map(at)),
                    schema::job::created.eq(at(10)),
                ))
                .execute(&mut conn)
                .unwrap();
        }
        conn.run_pending_migrations(crate::MIGRATIONS).unwrap();
        conn.batch_execute("PRAGMA foreign_keys = ON").unwrap();

        let rows: Vec<(i32, i32, DateTime)> = schema::runner_minute::table
            .order(schema::runner_minute::minutes.asc())
            .select((
                schema::runner_minute::organization_id,
                schema::runner_minute::minutes,
                schema::runner_minute::created,
            ))
            .load(&mut conn)
            .unwrap();
        let organization_id = i32::from(fixture.organization_id);
        assert_eq!(
            rows,
            [(1, 40), (2, 31), (3, 22), (4, 10)].map(|(minutes, created)| (
                organization_id,
                minutes,
                at(created)
            ))
        );
    }
}
