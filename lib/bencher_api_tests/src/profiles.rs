//! Profiles written as Bencher leaves them, since no runner takes one in a test.

use bencher_json::{ArtifactUuid, DateTime, JobStatus, JobUuid, Priority, ReportUuid};
use bencher_schema::{context::DbConnection, macros::sql::last_insert_rowid, schema};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

use crate::TestServer;

/// A value of each job's environment, which no answer may hold.
pub const JOB_SECRET: &str = "hunter2";

/// The spec and the runner of the jobs whose profiles a test writes.
pub struct Profiler {
    spec_id: i32,
    runner_id: i32,
}

impl Profiler {
    #[expect(clippy::expect_used, reason = "test helper writing to the database")]
    pub fn new(server: &TestServer) -> Self {
        let mut conn = server.db_conn();
        let now = DateTime::now();
        diesel::insert_into(schema::spec::table)
            .values((
                schema::spec::uuid.eq("00000000-0000-0000-0000-000000000050"),
                schema::spec::name.eq("spec"),
                schema::spec::slug.eq("spec"),
                schema::spec::os.eq("linux"),
                schema::spec::architecture.eq("x86_64"),
                schema::spec::cpu.eq(2),
                schema::spec::memory.eq(1i64),
                schema::spec::disk.eq(1i64),
                schema::spec::network.eq(false),
                schema::spec::created.eq(now),
                schema::spec::modified.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the spec");
        let spec_id = last_id(&mut conn);
        diesel::insert_into(schema::runner::table)
            .values((
                schema::runner::uuid.eq("00000000-0000-0000-0000-000000000060"),
                schema::runner::name.eq("runner"),
                schema::runner::slug.eq("runner"),
                schema::runner::key_hash.eq("0".repeat(64)),
                schema::runner::created.eq(now),
                schema::runner::modified.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the runner");
        Self {
            spec_id,
            runner_id: last_id(&mut conn),
        }
    }

    /// Give the report a job that ran 1 iteration and then took its profile.
    #[expect(clippy::expect_used, reason = "test helper writing to the database")]
    pub fn take(&self, server: &TestServer, report: ReportUuid) -> ArtifactUuid {
        let mut conn = server.db_conn();
        let (report_id, project_id): (i32, i32) = schema::report::table
            .filter(schema::report::uuid.eq(report))
            .select((schema::report::id, schema::report::project_id))
            .first(&mut conn)
            .expect("Failed to get the report");
        let (project, organization_id): (String, i32) = schema::project::table
            .filter(schema::project::id.eq(project_id))
            .select((schema::project::uuid, schema::project::organization_id))
            .first(&mut conn)
            .expect("Failed to get the project");
        diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
            .set(schema::report::spec_id.eq(self.spec_id))
            .execute(&mut conn)
            .expect("Failed to set the report's spec");
        let config = serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": project,
            "digest": format!("sha256:{}", "0".repeat(64)),
            "image": "shop/bench:v1",
            "env": { "TOKEN": JOB_SECRET },
            "timeout": 3600,
            "profile": true,
        });
        let now = DateTime::now();
        diesel::insert_into(schema::job::table)
            .values((
                schema::job::uuid.eq(JobUuid::new()),
                schema::job::report_id.eq(report_id),
                schema::job::project_id.eq(project_id),
                schema::job::organization_id.eq(organization_id),
                schema::job::source_ip.eq("127.0.0.1"),
                schema::job::status.eq(JobStatus::Processed),
                schema::job::spec_id.eq(self.spec_id),
                schema::job::config.eq(config.to_string()),
                schema::job::timeout.eq(3600),
                schema::job::priority.eq(Priority::Plus),
                schema::job::created.eq(now),
                schema::job::modified.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the job");
        let job_id = last_id(&mut conn);
        diesel::insert_into(schema::job_duration_by_report::table)
            .values((
                schema::job_duration_by_report::report_id.eq(report_id),
                schema::job_duration_by_report::job_duration.eq(1),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the job's duration");
        diesel::insert_into(schema::job_execution::table)
            .values((
                schema::job_execution::uuid.eq(JobUuid::new()),
                schema::job_execution::job_id.eq(job_id),
                schema::job_execution::report_id.eq(report_id),
                schema::job_execution::iteration.eq(1),
                schema::job_execution::runner_id.eq(self.runner_id),
                schema::job_execution::timeout.eq(3600),
                schema::job_execution::status.eq(2),
                schema::job_execution::sent.eq(now),
                schema::job_execution::last_heartbeat.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the execution");
        let execution_id = last_id(&mut conn);
        let artifact = ArtifactUuid::new();
        diesel::insert_into(schema::artifact::table)
            .values((
                schema::artifact::uuid.eq(artifact),
                schema::artifact::report_id.eq(report_id),
                schema::artifact::job_execution_id.eq(execution_id),
                schema::artifact::iteration.eq(1),
                schema::artifact::path.eq("profile.pprof"),
                schema::artifact::kind.eq("pprof"),
                schema::artifact::digest.eq(format!("sha256:{}", "0".repeat(64))),
                schema::artifact::size.eq(1i64),
                schema::artifact::created.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the artifact");
        artifact
    }

    /// The spec that the jobs ran on.
    pub fn spec_id(&self) -> i32 {
        self.spec_id
    }
}

#[expect(clippy::expect_used, reason = "test helper reading the database")]
fn last_id(conn: &mut DbConnection) -> i32 {
    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get the row's id")
}
