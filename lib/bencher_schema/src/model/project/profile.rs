//! The profile that Bencher took of a report's job, and the one to compare it with.
//!
//! Its base is of the same image repository and command, as the job's counts name their benchmark,
//! on the same testbed and spec.

use bencher_json::{
    ArtifactPath, DateTime, JsonArtifact, JsonJobConfig, ParameterValue,
    project::profile::{JsonBaseProfile, JsonReportProfile, MissingBaseReason},
};
use diesel::{
    Connection as _, ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _,
    OptionalExtension as _, QueryDsl as _, QueryResult, RunQueryDsl, SelectableHelper as _,
    dsl::{exists, not},
    query_builder::{AstPass, Query, QueryFragment, QueryId},
    sql_types::{BigInt, Bool, Integer, Nullable, Text},
    sqlite::Sqlite,
};
use dropshot::HttpError;

use super::{
    QueryProject,
    artifact::{ArtifactId, QueryArtifact},
    branch::{QueryBranch, head::HeadId, version::VersionId},
    report::{QueryReport, ReportId, results::counters::command_parameter},
    testbed::TestbedId,
};
use crate::{
    context::DbConnection,
    error::resource_not_found_err,
    model::{runner::JobId, spec::SpecId},
    schema,
};

/// The most versions a search walks.
const MAX_VERSIONS: u16 = 256;
/// How many of them it reads the reports of at a time, since the next profile is mostly near.
const STEP: usize = 16;
/// The most profiles on them that it reads, of every image and command.
const MAX_PROFILES: i64 = 1024;

/// A report, as the search for the base of its profile needs it.
#[derive(Debug, Clone, Copy)]
pub struct ProfiledReport {
    pub id: ReportId,
    pub head_id: HeadId,
    pub version_id: VersionId,
    pub testbed_id: TestbedId,
    pub spec_id: Option<SpecId>,
    pub start_time: DateTime,
}

impl From<&QueryReport> for ProfiledReport {
    fn from(report: &QueryReport) -> Self {
        Self {
            id: report.id,
            head_id: report.head_id,
            version_id: report.version_id,
            testbed_id: report.testbed_id,
            spec_id: report.spec_id,
            start_time: report.start_time,
        }
    }
}

impl ProfiledReport {
    /// The report's artifacts, and the profile among them that Bencher took, with its base. A
    /// report with no profile searches for none.
    pub fn artifacts(
        self,
        conn: &mut DbConnection,
        query_project: &QueryProject,
    ) -> Result<(Vec<JsonArtifact>, Option<JsonReportProfile>), HttpError> {
        // One snapshot, or a base deleted once it is found would fail the report it is the base of.
        conn.transaction(|conn| QueryResult::Ok(self.read_artifacts(conn, query_project)))
            .map_err(resource_not_found_err!(Report, (query_project, self.id)))?
    }

    fn read_artifacts(
        self,
        conn: &mut DbConnection,
        query_project: &QueryProject,
    ) -> Result<(Vec<JsonArtifact>, Option<JsonReportProfile>), HttpError> {
        let artifacts = QueryArtifact::for_report(conn, self.id)
            .map_err(resource_not_found_err!(Report, (query_project, self.id)))?;
        let Some(artifact) = artifacts
            .iter()
            .rfind(|artifact| artifact.profile == Some(true))
            .cloned()
        else {
            return Ok((artifacts, None));
        };
        let base = self
            .base(conn)
            .map_err(resource_not_found_err!(Report, (query_project, self.id)))?;
        let (base, missing_base) = match base {
            Ok(base) => (Some(base_json(conn, query_project, base)?), None),
            Err(reason) => (None, Some(reason)),
        };
        let profile = JsonReportProfile {
            artifact,
            base: base.map(Box::new),
            missing_base,
        };
        Ok((artifacts, Some(profile)))
    }

    /// With a start point, the newest profile at or before it. With none, as on a base branch,
    /// the newest one on the branch before this report.
    fn base(self, conn: &mut DbConnection) -> QueryResult<Result<ArtifactId, MissingBaseReason>> {
        let start_point = schema::head::table
            .inner_join(
                schema::head_version::table
                    .on(schema::head::start_point_id.eq(schema::head_version::id.nullable())),
            )
            .filter(schema::head::id.eq(self.head_id))
            .select(schema::head_version::version_id)
            .first::<VersionId>(conn)
            .optional()?;
        let start_point = match start_point {
            Some(version_id) => Some(version_id),
            None => newest_copied(conn, self.head_id)?,
        };
        let (reports, versions, none) = if let Some(version_id) = start_point {
            (
                SearchedReports::Copied,
                SearchedVersions::UpTo(version_id),
                MissingBaseReason::NoneAtStartPoint,
            )
        } else {
            (
                SearchedReports::Own,
                SearchedVersions::Before(self),
                MissingBaseReason::NoneBefore,
            )
        };
        let config = schema::job::table
            .filter(schema::job::report_id.eq(self.id))
            .select(schema::job::config)
            .first::<JsonJobConfig>(conn)
            .optional()?;
        let Some(benchmark) = config.as_ref().and_then(ProfiledBenchmark::new) else {
            return Ok(Err(none));
        };
        let found = ProfileSearch {
            head_id: self.head_id,
            testbed_id: self.testbed_id,
            spec_id: self.spec_id,
            reports,
            versions,
        }
        .find(conn, &benchmark)?;
        Ok(match found {
            FoundProfile::Held(artifact_id) => Ok(artifact_id),
            FoundProfile::Evicted => Err(MissingBaseReason::Evicted),
            FoundProfile::None => Err(none),
            FoundProfile::Unknown => Err(MissingBaseReason::Other),
        })
    }
}

/// The newest version the head copied from its start point, which it still holds once the start
/// point itself is deleted.
///
/// A head copies versions as it is made, so an older head holds them too and they come before its
/// own. Nothing tells a head whose copied versions are all deleted from one with no start point.
fn newest_copied(conn: &mut DbConnection, head_id: HeadId) -> QueryResult<Option<VersionId>> {
    let older = diesel::alias!(schema::head_version as older);
    let own = schema::head_version::table
        .filter(schema::head_version::head_id.eq(head_id))
        .filter(not(exists(
            older
                .filter(
                    older
                        .field(schema::head_version::version_id)
                        .eq(schema::head_version::version_id),
                )
                .filter(older.field(schema::head_version::head_id).lt(head_id)),
        )))
        .order(schema::head_version::version_id.asc())
        .select(schema::head_version::version_id)
        .first::<VersionId>(conn)
        .optional()?;
    let Some(own) = own else {
        return Ok(None);
    };
    schema::head_version::table
        .filter(schema::head_version::head_id.eq(head_id))
        .filter(schema::head_version::version_id.lt(own))
        .order(schema::head_version::version_id.desc())
        .select(schema::head_version::version_id)
        .first(conn)
        .optional()
}

/// What a job's counts name their benchmark by, so its profiles are compared as its counts are.
#[derive(Debug, PartialEq, Eq)]
pub struct ProfiledBenchmark {
    /// The image's repository, whatever its tag or digest.
    repository: String,
    command: ParameterValue,
}

impl ProfiledBenchmark {
    /// The benchmark of the job's counts, or `None` for a job whose image or command names none.
    pub fn new(config: &JsonJobConfig) -> Option<Self> {
        Some(Self {
            repository: config.image.as_ref()?.repository_path().to_owned(),
            command: command_parameter(config).ok()?,
        })
    }
}

/// Where to look for a profile of one benchmark: a head's versions, on one testbed and spec.
#[derive(Debug, Clone, Copy)]
pub struct ProfileSearch {
    pub head_id: HeadId,
    pub testbed_id: TestbedId,
    pub spec_id: Option<SpecId>,
    pub reports: SearchedReports,
    pub versions: SearchedVersions,
}

/// Which reports on a version of the head a search reads. Heads share a version when one copied it
/// from its start point.
#[derive(Debug, Clone, Copy)]
pub enum SearchedReports {
    /// The head's own.
    Own,
    /// Those of the heads it shares the version with.
    Copied,
}

/// Which of the head's versions a search walks, and which profile on them it wants.
#[derive(Debug, Clone, Copy)]
pub enum SearchedVersions {
    /// The newest profile at or before the version.
    UpTo(VersionId),
    /// The newest profile before the report, whose version may hold earlier ones.
    Before(ProfiledReport),
    /// The oldest profile from the version on.
    From(VersionId),
}

/// What a search found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundProfile {
    Held(ArtifactId),
    /// Only profiles whose bytes are gone.
    Evicted,
    None,
    /// None where the search looked, which ended before it read every profile.
    Unknown,
}

impl ProfileSearch {
    /// The first profile that Bencher took of `benchmark` and still holds, in the search's order.
    pub fn find(
        self,
        conn: &mut DbConnection,
        benchmark: &ProfiledBenchmark,
    ) -> QueryResult<FoundProfile> {
        let mut found = FoundProfile::None;
        let mut left = MAX_PROFILES;
        let (versions, is_cut) = self.version_ids(conn)?;
        for step in versions.chunks(STEP) {
            let (Some(&oldest), Some(&newest)) = (step.iter().min(), step.iter().max()) else {
                continue;
            };
            let query = SearchQuery {
                search: self,
                path: ArtifactPath::profile(),
                oldest,
                newest,
                left,
            };
            for (artifact_id, job_id, iteration, is_evicted) in
                query.load::<(ArtifactId, JobId, i32, bool)>(conn)?
            {
                left -= 1;
                if is_evicted && found == FoundProfile::Evicted {
                    continue;
                }
                let config: JsonJobConfig = schema::job::table
                    .filter(schema::job::id.eq(job_id))
                    .select(schema::job::config)
                    .first(conn)?;
                // A job may leave a file of its own at the path of its profile.
                let took_profile = usize::try_from(iteration).ok() == config.profile_iteration();
                if !took_profile || ProfiledBenchmark::new(&config).as_ref() != Some(benchmark) {
                    continue;
                }
                if !is_evicted {
                    return Ok(FoundProfile::Held(artifact_id));
                }
                found = FoundProfile::Evicted;
            }
            if left == 0 && found == FoundProfile::None {
                return Ok(FoundProfile::Unknown);
            }
        }
        Ok(if is_cut && found == FoundProfile::None {
            FoundProfile::Unknown
        } else {
            found
        })
    }

    /// The versions it walks, in its order, and whether there are more that it does not.
    fn version_ids(self, conn: &mut DbConnection) -> QueryResult<(Vec<VersionId>, bool)> {
        let held = schema::head_version::table
            .filter(schema::head_version::head_id.eq(self.head_id))
            .select(schema::head_version::version_id)
            .limit(i64::from(MAX_VERSIONS) + 1)
            .into_boxed();
        let mut versions: Vec<_> = match self.versions {
            SearchedVersions::UpTo(version_id)
            | SearchedVersions::Before(ProfiledReport { version_id, .. }) => held
                .filter(schema::head_version::version_id.le(version_id))
                .order(schema::head_version::version_id.desc()),
            SearchedVersions::From(version_id) => held
                .filter(schema::head_version::version_id.ge(version_id))
                .order(schema::head_version::version_id.asc()),
        }
        .load(conn)?;
        let is_cut = versions.len() > usize::from(MAX_VERSIONS);
        versions.truncate(usize::from(MAX_VERSIONS));
        Ok((versions, is_cut))
    }
}

/// The profiles on some of its versions that the search may want, in its order, each with its job,
/// its execution's number, and whether it was evicted.
struct SearchQuery {
    search: ProfileSearch,
    path: ArtifactPath,
    oldest: VersionId,
    newest: VersionId,
    /// How many more profiles the search may read.
    left: i64,
}

impl Query for SearchQuery {
    type SqlType = (Integer, Integer, Integer, Bool);
}

impl QueryId for SearchQuery {
    type QueryId = ();
    // What it looks for changes the SQL, so the prepared statement cache has to key
    // on the text it builds rather than on this type.
    const HAS_STATIC_QUERY_ID: bool = false;
}

impl<Conn> RunQueryDsl<Conn> for SearchQuery {}

impl QueryFragment<Sqlite> for SearchQuery {
    fn walk_ast<'b>(&'b self, mut pass: AstPass<'_, 'b, Sqlite>) -> QueryResult<()> {
        let Self {
            search:
                ProfileSearch {
                    head_id,
                    testbed_id,
                    spec_id,
                    reports,
                    versions,
                },
            path,
            oldest,
            newest,
            left,
        } = self;
        let order = match versions {
            SearchedVersions::UpTo(_) | SearchedVersions::Before(_) => "DESC",
            SearchedVersions::From(_) => "ASC",
        };
        // Read from the versions down, or SQLite may start from every report of the spec.
        pass.push_sql(
            "SELECT artifact.id, job_execution.job_id, job_execution.iteration, \
             artifact.evicted IS NOT NULL \
             FROM head_version AS searched \
             CROSS JOIN report INDEXED BY index_report_version_testbed \
             CROSS JOIN job_execution \
             CROSS JOIN artifact \
             WHERE searched.head_id = ",
        );
        pass.push_bind_param::<Integer, _>(head_id)?;
        pass.push_sql(" AND searched.version_id BETWEEN ");
        pass.push_bind_param::<Integer, _>(oldest)?;
        pass.push_sql(" AND ");
        pass.push_bind_param::<Integer, _>(newest)?;
        pass.push_sql(" AND report.version_id = searched.version_id AND report.testbed_id = ");
        pass.push_bind_param::<Integer, _>(testbed_id)?;
        pass.push_sql(" AND report.spec_id IS ");
        pass.push_bind_param::<Nullable<Integer>, _>(spec_id)?;
        pass.push_sql(match reports {
            SearchedReports::Own => " AND report.head_id = ",
            SearchedReports::Copied => " AND report.head_id <> ",
        });
        pass.push_bind_param::<Integer, _>(head_id)?;
        if let SearchedVersions::Before(report) = versions {
            pass.push_sql(" AND (report.version_id, report.start_time, report.id) < (");
            pass.push_bind_param::<Integer, _>(&report.version_id)?;
            pass.push_sql(", ");
            pass.push_bind_param::<BigInt, _>(&report.start_time)?;
            pass.push_sql(", ");
            pass.push_bind_param::<Integer, _>(&report.id)?;
            pass.push_sql(")");
        }
        // The execution that takes a profile is its job's last, so the files of the others, which
        // may be many, are not read.
        pass.push_sql(
            " AND job_execution.report_id = report.id \
             AND job_execution.iteration = (SELECT max(each.iteration) FROM job_execution AS each \
             WHERE each.job_id = job_execution.job_id) \
             AND artifact.job_execution_id = job_execution.id AND artifact.path = ",
        );
        pass.push_bind_param::<Text, _>(path)?;
        pass.push_sql(" ORDER BY ");
        for (index, column) in [
            "report.version_id",
            "report.start_time",
            "report.id",
            "artifact.id",
        ]
        .into_iter()
        .enumerate()
        {
            if index > 0 {
                pass.push_sql(", ");
            }
            pass.push_sql(column);
            pass.push_sql(" ");
            pass.push_sql(order);
        }
        pass.push_sql(" LIMIT ");
        pass.push_bind_param::<BigInt, _>(left)?;
        Ok(())
    }
}

fn base_json(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    artifact_id: ArtifactId,
) -> Result<JsonBaseProfile, HttpError> {
    let (artifact, report, head_id, version_id) = schema::artifact::table
        .inner_join(schema::report::table)
        .filter(schema::artifact::id.eq(artifact_id))
        .select((
            QueryArtifact::as_select(),
            schema::report::uuid,
            schema::report::head_id,
            schema::report::version_id,
        ))
        .first::<(QueryArtifact, _, HeadId, VersionId)>(conn)
        .map_err(resource_not_found_err!(Artifact, artifact_id))?;
    let branch = QueryBranch::get_json_for_report(conn, query_project, head_id, version_id)?;
    Ok(JsonBaseProfile {
        artifact: artifact.into_profile_json(),
        report,
        branch,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use bencher_json::{
        ArtifactUuid, DateTime, JobStatus, JobUuid, project::profile::MissingBaseReason,
    };
    use diesel::{
        Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
        SelectableHelper as _,
        connection::{InstrumentationEvent, SimpleConnection as _},
    };
    use pretty_assertions::assert_eq;

    use super::{
        FoundProfile, MAX_PROFILES, MAX_VERSIONS, ProfileSearch, ProfiledBenchmark, ProfiledReport,
        SearchedReports, SearchedVersions,
    };
    use crate::{
        context::DbConnection,
        macros::sql::last_insert_rowid,
        model::{
            organization::OrganizationId,
            project::{
                ProjectId, QueryProject,
                artifact::ArtifactId,
                branch::{head::HeadId, head_version::HeadVersionId, version::VersionId},
                report::QueryReport,
                testbed::TestbedId,
            },
            spec::SpecId,
        },
        schema, test_db,
        test_util::{
            BaseEntityIds, CreateSpecArgs, JobFixture, create_base_entities,
            create_branch_with_head, create_head_version, create_job, create_report, create_spec,
            create_testbed, create_version, set_report_spec, setup_test_db,
        },
    };

    const IMAGE: &str = "shop/bench:v1";
    const COMMAND: &[&str] = &["bench", "--all"];

    /// The branches of the lab: `Main` has no start point and versions 1 to 5. `Feature` and
    /// `Sibling` started from it at version 3, so they hold versions 1 to 3 and their own 6.
    /// `Stacked` started from `Feature` at 6, so it holds what that does and its own 7.
    #[derive(Debug, Clone, Copy)]
    enum On {
        Main,
        Feature,
        Sibling,
        Stacked,
    }

    /// A report whose job stored a file, at the path of its profile unless it says otherwise.
    #[derive(Debug, Clone, Copy)]
    struct Stored {
        on: On,
        version: usize,
        start: i64,
        testbed: usize,
        spec: usize,
        image: &'static str,
        command: &'static [&'static str],
        path: &'static str,
        evicted: bool,
        /// Whether an iteration of the job left it, and not Bencher.
        by_the_job: bool,
    }

    const fn stored(on: On, version: usize) -> Stored {
        Stored {
            on,
            version,
            start: 0,
            testbed: 0,
            spec: 0,
            image: IMAGE,
            command: COMMAND,
            path: "profile.pprof",
            evicted: false,
            by_the_job: false,
        }
    }

    struct Lab {
        conn: DbConnection,
        project_id: ProjectId,
        organization_id: OrganizationId,
        heads: [HeadId; 4],
        versions: Vec<VersionId>,
        testbeds: [TestbedId; 2],
        specs: [SpecId; 2],
        runner_id: i32,
        next: u32,
    }

    fn uuid(n: u32) -> String {
        format!("00000000-0000-0000-0000-{n:012}")
    }

    impl Lab {
        fn new() -> Self {
            Self::on(setup_test_db())
        }

        fn on(mut conn: DbConnection) -> Self {
            let BaseEntityIds {
                organization_id,
                project_id,
            } = create_base_entities(&mut conn);
            let versions: Vec<_> = (0..8)
                .map(|number| create_version(&mut conn, project_id, &uuid(100 + number), 0, None))
                .collect();
            let heads = ["main", "feature", "sibling", "top"].map(|name| {
                let n = u32::from(name.as_bytes()[0]);
                create_branch_with_head(
                    &mut conn,
                    project_id,
                    &uuid(200 + n),
                    name,
                    name,
                    &uuid(400 + n),
                )
                .head_id
            });
            let [main, feature, sibling, stacked] = heads;
            for (head, held) in [
                (main, &[1, 2, 3, 4, 5][..]),
                (feature, &[1, 2, 3, 6]),
                (sibling, &[1, 2, 3, 6]),
                (stacked, &[1, 2, 3, 6, 7]),
            ] {
                for &version in held {
                    create_head_version(&mut conn, head, versions[version]);
                }
            }
            for (head, from, version) in [
                (feature, main, 3),
                (sibling, main, 3),
                (stacked, feature, 6),
            ] {
                let start_point: HeadVersionId = schema::head_version::table
                    .filter(schema::head_version::head_id.eq(from))
                    .filter(schema::head_version::version_id.eq(versions[version]))
                    .select(schema::head_version::id)
                    .first(&mut conn)
                    .unwrap();
                diesel::update(schema::head::table.filter(schema::head::id.eq(head)))
                    .set(schema::head::start_point_id.eq(start_point))
                    .execute(&mut conn)
                    .unwrap();
            }
            let testbeds = ["one", "two"].map(|name| {
                let n = u32::from(name.as_bytes()[0]);
                create_testbed(&mut conn, project_id, &uuid(600 + n), name, name)
            });
            let specs = ["small", "large"].map(|name| {
                let n = u32::from(name.as_bytes()[0]);
                create_spec(
                    &mut conn,
                    CreateSpecArgs {
                        uuid: &uuid(800 + n),
                        name,
                        slug: name,
                        os: "linux",
                        architecture: "x86_64",
                        cpu: 1,
                        memory: 1,
                        disk: 1,
                        network: false,
                    },
                )
            });
            diesel::insert_into(schema::runner::table)
                .values((
                    schema::runner::uuid.eq(uuid(1)),
                    schema::runner::name.eq("runner"),
                    schema::runner::slug.eq("runner"),
                    schema::runner::key_hash.eq("0".repeat(64)),
                    schema::runner::created.eq(DateTime::TEST),
                    schema::runner::modified.eq(DateTime::TEST),
                ))
                .execute(&mut conn)
                .unwrap();
            let runner_id = diesel::select(last_insert_rowid())
                .get_result(&mut conn)
                .unwrap();
            Self {
                conn,
                project_id,
                organization_id,
                heads,
                versions,
                testbeds,
                specs,
                runner_id,
                next: 1000,
            }
        }

        fn head(&self, on: On) -> HeadId {
            let [main, feature, sibling, stacked] = self.heads;
            match on {
                On::Main => main,
                On::Feature => feature,
                On::Sibling => sibling,
                On::Stacked => stacked,
            }
        }

        /// Delete a version, as deleting its last report does.
        fn delete(&mut self, version: usize) {
            let version = schema::version::id.eq(self.versions[version]);
            diesel::delete(schema::version::table.filter(version))
                .execute(&mut self.conn)
                .unwrap();
        }

        fn store(&mut self, stored: Stored) -> (ProfiledReport, ArtifactId) {
            self.next += 1;
            let head_id = self.head(stored.on);
            let (testbed_id, spec_id) = (self.testbeds[stored.testbed], self.specs[stored.spec]);
            let conn = &mut self.conn;
            let report_id = create_report(
                conn,
                &uuid(self.next),
                self.project_id,
                head_id,
                self.versions[stored.version],
                testbed_id,
            );
            set_report_spec(conn, report_id, spec_id);
            diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
                .set(schema::report::start_time.eq(DateTime::TEST.timestamp() + stored.start))
                .execute(conn)
                .unwrap();
            let fixture = JobFixture {
                project_id: self.project_id,
                organization_id: self.organization_id,
                report_id,
                spec_id,
            };
            let job_id = create_job(conn, fixture, JobStatus::Processed);
            let config = serde_json::json!({
                "registry": "https://registry.bencher.dev",
                "project": "00000000-0000-0000-0000-000000000002",
                "digest": format!("sha256:{}", "0".repeat(64)),
                "image": stored.image,
                "cmd": stored.command,
                "timeout": 3600,
                "iter": 2,
                "profile": true,
            });
            diesel::update(schema::job::table.filter(schema::job::id.eq(job_id)))
                .set(schema::job::config.eq(config.to_string()))
                .execute(conn)
                .unwrap();
            diesel::insert_into(schema::job_execution::table)
                .values((
                    schema::job_execution::uuid.eq(JobUuid::new()),
                    schema::job_execution::job_id.eq(job_id),
                    schema::job_execution::report_id.eq(report_id),
                    schema::job_execution::iteration.eq(if stored.by_the_job { 1 } else { 2 }),
                    schema::job_execution::runner_id.eq(self.runner_id),
                    schema::job_execution::timeout.eq(3600),
                    schema::job_execution::status.eq(2),
                    schema::job_execution::sent.eq(DateTime::TEST),
                    schema::job_execution::last_heartbeat.eq(DateTime::TEST),
                ))
                .execute(conn)
                .unwrap();
            let execution_id: i32 = diesel::select(last_insert_rowid())
                .get_result(conn)
                .unwrap();
            diesel::insert_into(schema::artifact::table)
                .values((
                    schema::artifact::uuid.eq(ArtifactUuid::new()),
                    schema::artifact::report_id.eq(report_id),
                    schema::artifact::job_execution_id.eq(execution_id),
                    schema::artifact::iteration.eq(0),
                    schema::artifact::path.eq(stored.path),
                    schema::artifact::kind.eq("pprof"),
                    schema::artifact::digest.eq(format!("sha256:{}", "0".repeat(64))),
                    schema::artifact::size.eq(1i64),
                    schema::artifact::created.eq(DateTime::TEST),
                    schema::artifact::evicted.eq(stored.evicted.then_some(DateTime::TEST)),
                ))
                .execute(conn)
                .unwrap();
            let artifact_id = diesel::select(last_insert_rowid())
                .get_result(conn)
                .unwrap();
            let report = schema::report::table
                .filter(schema::report::id.eq(report_id))
                .select(QueryReport::as_select())
                .first(conn)
                .unwrap();
            (ProfiledReport::from(&report), artifact_id)
        }
    }

    struct Case {
        name: &'static str,
        report: Stored,
        /// The profiles stored before it.
        others: &'static [Stored],
        /// The one of them that is its base.
        base: Result<usize, MissingBaseReason>,
    }

    const fn case(
        name: &'static str,
        report: Stored,
        others: &'static [Stored],
        base: Result<usize, MissingBaseReason>,
    ) -> Case {
        Case {
            name,
            report,
            others,
            base,
        }
    }

    const UNDER: Stored = Stored {
        start: 10,
        ..stored(On::Feature, 6)
    };
    const ON_MAIN: Stored = Stored {
        start: 10,
        ..stored(On::Main, 4)
    };
    const OLDER: Stored = stored(On::Main, 1);
    const START: Stored = stored(On::Main, 3);
    const NONE: Result<usize, MissingBaseReason> = Err(MissingBaseReason::NoneAtStartPoint);

    const CASES: &[Case] = &[
        case(
            "the start point's",
            UNDER,
            &[OLDER, START, stored(On::Main, 4)],
            Ok(1),
        ),
        case(
            "before the start point",
            UNDER,
            &[OLDER, stored(On::Main, 2)],
            Ok(1),
        ),
        case(
            "only after the start point",
            UNDER,
            &[stored(On::Main, 4)],
            NONE,
        ),
        case(
            "an earlier run of the change",
            UNDER,
            &[stored(On::Feature, 6)],
            NONE,
        ),
        case(
            "a run of the start point on the branch itself",
            UNDER,
            &[OLDER, stored(On::Feature, 3)],
            Ok(0),
        ),
        case(
            "a run of the start point on another branch",
            UNDER,
            &[OLDER, stored(On::Sibling, 3)],
            Ok(1),
        ),
        case(
            "the later of 2 runs of a version",
            UNDER,
            &[Stored { start: 5, ..START }, START],
            Ok(0),
        ),
        case("the last of 2 runs at once", UNDER, &[START, START], Ok(1)),
        case(
            "another tag",
            UNDER,
            &[Stored {
                image: "shop/bench:v2",
                ..START
            }],
            Ok(0),
        ),
        case(
            "a digest",
            UNDER,
            &[Stored {
                image: "registry.bencher.dev/shop/bench@sha256:0000000000000000000000000000000000000000000000000000000000000000",
                ..START
            }],
            Ok(0),
        ),
        case(
            "another repository",
            UNDER,
            &[
                OLDER,
                Stored {
                    image: "shop/other:v1",
                    ..START
                },
            ],
            Ok(0),
        ),
        case(
            "another command",
            UNDER,
            &[
                OLDER,
                Stored {
                    command: &["bench"],
                    ..START
                },
            ],
            Ok(0),
        ),
        case(
            "another testbed",
            UNDER,
            &[
                OLDER,
                Stored {
                    testbed: 1,
                    ..START
                },
            ],
            Ok(0),
        ),
        case(
            "another spec",
            UNDER,
            &[OLDER, Stored { spec: 1, ..START }],
            Ok(0),
        ),
        case(
            "a file of the job at its path",
            UNDER,
            &[
                OLDER,
                Stored {
                    by_the_job: true,
                    ..START
                },
            ],
            Ok(0),
        ),
        case(
            "another file of the execution that takes it",
            UNDER,
            &[
                OLDER,
                Stored {
                    path: "out/cpu.pprof",
                    ..START
                },
            ],
            Ok(0),
        ),
        case(
            "an evicted one over one that is held",
            UNDER,
            &[
                OLDER,
                Stored {
                    evicted: true,
                    ..START
                },
            ],
            Ok(0),
        ),
        case(
            "only an evicted one",
            UNDER,
            &[Stored {
                evicted: true,
                ..START
            }],
            Err(MissingBaseReason::Evicted),
        ),
        case(
            "an evicted one of another command",
            UNDER,
            &[Stored {
                evicted: true,
                command: &["bench"],
                ..START
            }],
            NONE,
        ),
        case("none", UNDER, &[], NONE),
        case(
            "between the versions it holds",
            Stored {
                start: 10,
                ..stored(On::Stacked, 7)
            },
            &[OLDER, stored(On::Main, 4)],
            Ok(0),
        ),
        case(
            "the one before on a branch with no start point",
            ON_MAIN,
            &[START, OLDER, stored(On::Main, 5)],
            Ok(0),
        ),
        case(
            "an earlier run of the version",
            ON_MAIN,
            &[START, stored(On::Main, 4)],
            Ok(1),
        ),
        case(
            "a later run of the version",
            ON_MAIN,
            &[
                START,
                Stored {
                    start: 11,
                    ..ON_MAIN
                },
            ],
            Ok(0),
        ),
        case(
            "another branch's run of a version it copied",
            ON_MAIN,
            &[OLDER, stored(On::Feature, 3)],
            Ok(0),
        ),
        case(
            "none before on a branch with no start point",
            ON_MAIN,
            &[stored(On::Main, 5)],
            Err(MissingBaseReason::NoneBefore),
        ),
    ];

    /// Kills: a base past the start point, one of the report's own branch where it has a start
    /// point or of another where it has none, one of another testbed, spec, image, or command, one
    /// whose bytes are gone or that the job left, the wrong one of 2, and the wrong reason.
    #[test]
    fn base_is_the_newest_profile_before_the_change() {
        for Case {
            name,
            report,
            others,
            base,
        } in CASES
        {
            let mut lab = Lab::new();
            let others: Vec<_> = others.iter().map(|other| lab.store(*other).1).collect();
            let (report, _) = lab.store(*report);
            let found = report.base(&mut lab.conn).unwrap();
            let found = found.map(|found| others.iter().position(|other| *other == found).unwrap());
            assert_eq!(found, *base, "{name}");
        }
    }

    /// Kills: a deleted start point that turns a branch into one with none, whose base is then its
    /// own earlier run, and a base branch that takes a branch started from it for its start point.
    #[test]
    fn a_deleted_start_point_leaves_the_versions_copied_with_it() {
        const STACKED: Stored = Stored {
            start: 10,
            ..stored(On::Stacked, 7)
        };
        const EARLIER: Stored = stored(On::Stacked, 7);
        for (name, report, others, deleted, base) in [
            (
                "the newest that is left",
                STACKED,
                &[OLDER, START, EARLIER][..],
                &[6][..],
                Ok(1),
            ),
            (
                "none on those that are left",
                STACKED,
                &[EARLIER],
                &[6],
                NONE,
            ),
            (
                "one left",
                UNDER,
                &[OLDER, stored(On::Feature, 6)],
                &[2, 3],
                Ok(0),
            ),
            (
                "nothing left of it, as on a branch with none",
                UNDER,
                &[stored(On::Feature, 6)],
                &[1, 2, 3],
                Ok(0),
            ),
            (
                "the base branch, whose first is gone",
                ON_MAIN,
                &[stored(On::Main, 2), stored(On::Feature, 3)],
                &[1],
                Ok(0),
            ),
        ] {
            let mut lab = Lab::new();
            let others: Vec<_> = others.iter().map(|other| lab.store(*other).1).collect();
            let (report, _) = lab.store(report);
            for &version in deleted {
                lab.delete(version);
            }
            let found = report.base(&mut lab.conn).unwrap();
            let found = found.map(|found| others.iter().position(|other| *other == found).unwrap());
            assert_eq!(found, base, "{name}");
        }
    }

    /// Kills: a base deleted between the search and the read of it that fails the whole report.
    #[test]
    fn a_base_deleted_at_any_moment_never_fails_the_report() {
        let dir = tempfile::tempdir().unwrap();
        for moment in 0.. {
            let path = dir.path().join(format!("{moment}.db"));
            test_db::copy_template_to(&path).unwrap();
            let open = || {
                let mut conn = DbConnection::establish(path.to_str().unwrap()).unwrap();
                conn.batch_execute(
                    "PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA synchronous = OFF",
                )
                .unwrap();
                conn
            };
            let mut lab = Lab::on(open());
            lab.store(START);
            let (report, _) = lab.store(UNDER);
            let project = QueryProject::get(&mut lab.conn, lab.project_id).unwrap();
            let version = i32::from(lab.versions[START.version]);
            let mut other = open();
            let started = Arc::new(AtomicUsize::new(0));
            let statements = Arc::clone(&started);
            lab.conn
                .set_instrumentation(move |event: InstrumentationEvent<'_>| {
                    if matches!(event, InstrumentationEvent::StartQuery { .. })
                        && statements.fetch_add(1, Ordering::SeqCst) == moment
                    {
                        other
                            .batch_execute(&format!(
                                "DELETE FROM report WHERE version_id = {version}; \
                                 DELETE FROM version WHERE id = {version}"
                            ))
                            .unwrap();
                    }
                });
            let (_, profile) = report
                .artifacts(&mut lab.conn, &project)
                .unwrap_or_else(|error| panic!("deleted at statement {moment}: {error}"));
            let profile = profile.unwrap();
            assert_ne!(
                profile.base.is_some(),
                profile.missing_base.is_some(),
                "{moment}"
            );
            if started.load(Ordering::SeqCst) <= moment {
                assert!(profile.base.is_some(), "never deleted");
                break;
            }
        }
    }

    fn benchmark() -> ProfiledBenchmark {
        ProfiledBenchmark {
            repository: "shop/bench".to_owned(),
            command: "bench --all".parse().unwrap(),
        }
    }

    /// Kills: a search from a version that takes the newest, or one before the version.
    #[test]
    fn a_search_from_a_version_finds_the_oldest_on_it_or_after() {
        let mut lab = Lab::new();
        let found: Vec<_> = [1, 4, 3, 3]
            .map(|version| lab.store(stored(On::Main, version)).1)
            .to_vec();
        let mut from = |version: usize| {
            ProfileSearch {
                head_id: lab.heads[0],
                testbed_id: lab.testbeds[0],
                spec_id: Some(lab.specs[0]),
                reports: SearchedReports::Own,
                versions: SearchedVersions::From(lab.versions[version]),
            }
            .find(&mut lab.conn, &benchmark())
            .unwrap()
        };
        assert_eq!(from(2), FoundProfile::Held(found[2]));
        assert_eq!(from(3), FoundProfile::Held(found[2]));
        assert_eq!(from(4), FoundProfile::Held(found[1]));
        assert_eq!(from(5), FoundProfile::None);
    }

    /// Kills: a search with no bound of its own, which a branch that copied a long history would
    /// walk whole, and one that says there is none on the versions it did not walk.
    #[test]
    fn a_search_walks_a_bounded_number_of_versions() {
        let mut lab = Lab::new();
        let (_, first) = lab.store(stored(On::Main, 1));
        let bound = u32::from(MAX_VERSIONS);
        // The head holds 5, and the search ends on the last.
        let last: Vec<_> = (0..bound - 4)
            .map(|n| {
                let version =
                    create_version(&mut lab.conn, lab.project_id, &uuid(5000 + n), 9, None);
                create_head_version(&mut lab.conn, lab.heads[0], version);
                version
            })
            .collect();
        let mut up_to = |version, benchmark: &ProfiledBenchmark| {
            ProfileSearch {
                head_id: lab.heads[0],
                testbed_id: lab.testbeds[0],
                spec_id: Some(lab.specs[0]),
                reports: SearchedReports::Own,
                versions: SearchedVersions::UpTo(version),
            }
            .find(&mut lab.conn, benchmark)
            .unwrap()
        };
        let [.., before, end] = last.as_slice() else {
            panic!("the versions");
        };
        let another = ProfiledBenchmark {
            command: "bench".parse().unwrap(),
            ..benchmark()
        };
        assert_eq!(up_to(*before, &benchmark()), FoundProfile::Held(first));
        assert_eq!(up_to(*before, &another), FoundProfile::None);
        assert_eq!(up_to(*end, &benchmark()), FoundProfile::Unknown);
    }

    /// Kills: a search that ends before it read anything where there are more versions than it
    /// walks, and one that hides what it found there because there are.
    #[test]
    fn a_search_of_more_versions_than_it_walks_still_finds_the_near_one() {
        for (is_evicted, found) in [(false, None), (true, Some(FoundProfile::Evicted))] {
            let mut lab = Lab::new();
            for n in 0..u32::from(MAX_VERSIONS) {
                let version =
                    create_version(&mut lab.conn, lab.project_id, &uuid(5000 + n), 9, None);
                create_head_version(&mut lab.conn, lab.heads[0], version);
            }
            let last = lab.versions.len();
            let version = create_version(&mut lab.conn, lab.project_id, &uuid(4999), 9, None);
            create_head_version(&mut lab.conn, lab.heads[0], version);
            lab.versions.push(version);
            let (_, near) = lab.store(Stored {
                evicted: is_evicted,
                ..stored(On::Main, last)
            });
            let search = ProfileSearch {
                head_id: lab.heads[0],
                testbed_id: lab.testbeds[0],
                spec_id: Some(lab.specs[0]),
                reports: SearchedReports::Own,
                versions: SearchedVersions::UpTo(version),
            };
            assert_eq!(
                search.find(&mut lab.conn, &benchmark()).unwrap(),
                found.unwrap_or(FoundProfile::Held(near)),
                "evicted: {is_evicted}"
            );
        }
    }

    /// Kills: a search that reads every profile of a branch that takes many, and one that says
    /// there is none when it ended before it read them all.
    #[test]
    fn a_search_that_ends_before_it_read_every_profile_does_not_know() {
        const LATEST: Stored = Stored {
            start: 10,
            ..stored(On::Main, 5)
        };
        const ANOTHER: Stored = Stored {
            command: &["bench"],
            ..stored(On::Main, 4)
        };
        let mut lab = Lab::new();
        let (_, held) = lab.store(OLDER);
        for _ in 1..MAX_PROFILES {
            lab.store(ANOTHER);
        }
        let (report, _) = lab.store(LATEST);
        assert_eq!(report.base(&mut lab.conn).unwrap(), Ok(held));
        lab.store(ANOTHER);
        assert_eq!(
            report.base(&mut lab.conn).unwrap(),
            Err(MissingBaseReason::Other)
        );
    }
}
