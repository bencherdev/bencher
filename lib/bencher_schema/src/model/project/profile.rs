//! The profile that Bencher took of a report's job, and the one to compare it with.
//!
//! Its base is of the same image repository and command, as the job's counts name their benchmark,
//! on the same testbed and spec.

use bencher_json::{
    ArtifactPath, DateTime, ImageReference, JsonArtifact, ParameterValue,
    project::{
        profile::{JsonBaseProfile, JsonReportProfile, MissingBaseReason},
        report::Iteration,
    },
    runner::job::profile_iteration,
};
use diesel::{
    Connection as _, ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _,
    OptionalExtension as _, QueryDsl as _, QueryResult, RunQueryDsl, SelectableHelper as _,
    deserialize::{self, FromSql, FromSqlRow},
    dsl::{exists, not, sql},
    expression::SqlLiteral,
    query_builder::{AstPass, Query, QueryFragment, QueryId},
    sql_types::{BigInt, Bool, Integer, Nullable, Text},
    sqlite::{Sqlite, SqliteValue},
};
use dropshot::HttpError;
use serde::Deserialize;

use super::{
    QueryProject,
    artifact::{ArtifactId, QueryArtifact},
    branch::{QueryBranch, head::HeadId, version::VersionId},
    report::{QueryReport, ReportId, results::counters::command_parameter, whole_report},
    testbed::TestbedId,
    threshold::changepoint::ChangepointLine,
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
/// The most reports on them and the testbed that it reads, with a profile or not.
const MAX_REPORTS: usize = 1 << 16;
/// The most profiles on them that it reads, of every image and command.
const MAX_PROFILES: i64 = 1024;
/// The most bytes of the configs of the jobs of those profiles that it reads.
const MAX_CONFIG_BYTES: i64 = 1 << 24;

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
            .select(ComparedConfig::column())
            .first::<ComparedConfig>(conn)
            .optional()?;
        let Some(benchmark) = config.as_ref().and_then(ProfiledBenchmark::new) else {
            return Ok(Err(none));
        };
        let found = ProfileSearch {
            head_id: self.head_id,
            testbed_id: self.testbed_id,
            spec_id: self.spec_id,
            line: None,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfiledBenchmark {
    /// The image's repository, whatever its tag or digest.
    repository: String,
    command: ParameterValue,
}

impl ProfiledBenchmark {
    /// The benchmark of the job's counts, or `None` for a job whose image or command names none.
    fn new(config: &ComparedConfig) -> Option<Self> {
        Some(Self {
            repository: config.image.as_ref()?.repository_path().to_owned(),
            command: command_parameter(config.entrypoint.as_deref(), config.cmd.as_deref()).ok()?,
        })
    }
}

/// What a search compares of a job's config. SQLite reads it out, so no other part of the config is
/// held or checked.
#[derive(Debug, Deserialize, FromSqlRow)]
struct ComparedConfig {
    image: Option<ImageReference>,
    entrypoint: Option<Vec<String>>,
    cmd: Option<Vec<String>>,
    iter: Option<Iteration>,
    profile: Option<bool>,
}

impl ComparedConfig {
    /// A JSON array of the fields, in their order.
    fn column() -> SqlLiteral<Text> {
        sql("json_extract(job.config, '$.image', '$.entrypoint', '$.cmd', '$.iter', '$.profile')")
    }
}

impl FromSql<Text, Sqlite> for ComparedConfig {
    fn from_sql(bytes: SqliteValue<'_, '_, '_>) -> deserialize::Result<Self> {
        let json = <String as FromSql<Text, Sqlite>>::from_sql(bytes)?;
        Ok(serde_json::from_str(&json)?)
    }
}

/// Where to look for a profile of one benchmark: a head's versions, on one testbed and spec.
#[derive(Debug, Clone, Copy)]
pub struct ProfileSearch<'a> {
    pub head_id: HeadId,
    pub testbed_id: TestbedId,
    pub spec_id: Option<SpecId>,
    /// Only the reports that this line has a point of.
    pub line: Option<&'a ChangepointLine>,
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
    /// The newest profile before the first version of a step, and from the step before it on.
    BeforeStep {
        step: VersionId,
        previous: Option<VersionId>,
    },
    /// The oldest profile from the first version of a step on, and before the next step.
    FromStep {
        step: VersionId,
        next: Option<VersionId>,
    },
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

impl<'a> ProfileSearch<'a> {
    /// The first profile that Bencher took of `benchmark` and still holds, in the search's order.
    pub fn find(
        self,
        conn: &mut DbConnection,
        benchmark: &ProfiledBenchmark,
    ) -> QueryResult<FoundProfile> {
        let mut found = FoundProfile::None;
        let mut walk = self.walk(conn)?;
        while !walk.is_over() {
            for profile in walk.step(conn)? {
                if (profile.is_evicted && found == FoundProfile::Evicted)
                    || profile.benchmark(conn)?.as_ref() != Some(benchmark)
                {
                    continue;
                }
                if !profile.is_evicted {
                    return Ok(FoundProfile::Held(profile.artifact_id));
                }
                found = FoundProfile::Evicted;
            }
        }
        Ok(if walk.is_cut() && found == FoundProfile::None {
            FoundProfile::Unknown
        } else {
            found
        })
    }

    pub fn walk(self, conn: &mut DbConnection) -> QueryResult<ProfileWalk<'a>> {
        let (versions, has_more) = self.version_ids(conn)?;
        Ok(ProfileWalk {
            search: self,
            versions,
            has_more,
            walked: 0,
            reports_left: MAX_REPORTS,
            left: MAX_PROFILES,
            bytes_left: MAX_CONFIG_BYTES,
        })
    }

    /// The versions it walks, in its order, and whether there are more that it does not.
    fn version_ids(self, conn: &mut DbConnection) -> QueryResult<(Vec<VersionId>, bool)> {
        let version_id = schema::head_version::version_id;
        let mut held = schema::head_version::table
            .filter(schema::head_version::head_id.eq(self.head_id))
            .select(version_id)
            .limit(i64::from(MAX_VERSIONS) + 1)
            .into_boxed();
        let mut versions: Vec<_> = match self.versions {
            SearchedVersions::UpTo(last)
            | SearchedVersions::Before(ProfiledReport {
                version_id: last, ..
            }) => held.filter(version_id.le(last)).order(version_id.desc()),
            SearchedVersions::BeforeStep { step, previous } => {
                if let Some(previous) = previous {
                    held = held.filter(version_id.ge(previous));
                }
                held.filter(version_id.lt(step)).order(version_id.desc())
            },
            SearchedVersions::FromStep { step, next } => {
                if let Some(next) = next {
                    held = held.filter(version_id.lt(next));
                }
                held.filter(version_id.ge(step)).order(version_id.asc())
            },
        }
        .load(conn)?;
        let has_more = versions.len() > usize::from(MAX_VERSIONS);
        versions.truncate(usize::from(MAX_VERSIONS));
        Ok((versions, has_more))
    }
}

/// A search as it reads the profiles, those of a few versions at a time.
#[derive(Debug)]
pub struct ProfileWalk<'a> {
    search: ProfileSearch<'a>,
    /// Every version it walks, in its order.
    versions: Vec<VersionId>,
    /// Whether there are more versions than it walks.
    has_more: bool,
    walked: usize,
    /// How many more reports it may read.
    reports_left: usize,
    /// How many more profiles it may read, none once it reached any of its limits.
    left: i64,
    /// How many more bytes of configs it may read.
    bytes_left: i64,
}

/// A profile that a walk read.
#[derive(Debug, Clone, Copy)]
pub struct WalkedProfile {
    pub artifact_id: ArtifactId,
    pub job_id: JobId,
    /// The number of its execution.
    pub iteration: i32,
    pub is_evicted: bool,
    /// How many versions the search walks before the profile's.
    pub distance: usize,
}

impl ProfileWalk<'_> {
    /// The profiles on its next versions, in its order.
    pub fn step(&mut self, conn: &mut DbConnection) -> QueryResult<Vec<WalkedProfile>> {
        let start = self.walked;
        let versions = self.versions.get(start..).unwrap_or_default();
        let versions = versions.get(..STEP).unwrap_or(versions);
        self.walked += versions.len();
        let (Some(&oldest), Some(&newest)) = (versions.iter().min(), versions.iter().max()) else {
            return Ok(Vec::new());
        };
        // Read from the index alone, since the query below reads each of them whole.
        let reports = schema::report::table
            .filter(schema::report::version_id.eq_any(versions))
            .filter(schema::report::testbed_id.eq(self.search.testbed_id))
            .select(schema::report::id)
            .limit(i64::try_from(self.reports_left + 1).unwrap_or(i64::MAX))
            .load::<ReportId>(conn)?;
        let Some(reports_left) = self.reports_left.checked_sub(reports.len()) else {
            self.left = 0;
            return Ok(Vec::new());
        };
        self.reports_left = reports_left;
        let query = SearchQuery {
            search: self.search,
            path: ArtifactPath::profile(),
            oldest,
            newest,
            left: self.left,
        };
        let rows = query.load::<(ArtifactId, JobId, i32, bool, VersionId, i64)>(conn)?;
        let mut profiles = Vec::with_capacity(rows.len());
        for (artifact_id, job_id, iteration, is_evicted, version_id, config_bytes) in rows {
            if config_bytes > self.bytes_left {
                self.left = 0;
                break;
            }
            self.bytes_left -= config_bytes;
            self.left -= 1;
            let before = versions.iter().take_while(|&&each| each != version_id);
            profiles.push(WalkedProfile {
                artifact_id,
                job_id,
                iteration,
                is_evicted,
                distance: start + before.count(),
            });
        }
        Ok(profiles)
    }

    /// How many versions it has walked.
    pub fn walked(&self) -> usize {
        self.walked
    }

    pub fn is_over(&self) -> bool {
        self.left == 0 || self.walked == self.versions.len()
    }

    /// Whether it ends before it read every profile, on one of its limits.
    pub fn is_cut(&self) -> bool {
        self.left == 0 || self.has_more
    }
}

impl WalkedProfile {
    /// What the profile is of, or `None` for a file that its job left at the path of a profile.
    pub fn benchmark(self, conn: &mut DbConnection) -> QueryResult<Option<ProfiledBenchmark>> {
        let config: ComparedConfig = schema::job::table
            .filter(schema::job::id.eq(self.job_id))
            .select(ComparedConfig::column())
            .first(conn)?;
        let took_profile =
            usize::try_from(self.iteration).ok() == profile_iteration(config.profile, config.iter);
        Ok(took_profile
            .then(|| ProfiledBenchmark::new(&config))
            .flatten())
    }
}

/// The profiles on some of its versions that the search may want, in its order, each with its job,
/// its execution's number, whether it was evicted, its version, and the bytes of its job's config.
struct SearchQuery<'a> {
    search: ProfileSearch<'a>,
    path: ArtifactPath,
    oldest: VersionId,
    newest: VersionId,
    /// How many more profiles the search may read.
    left: i64,
}

impl Query for SearchQuery<'_> {
    type SqlType = (Integer, Integer, Integer, Bool, Integer, BigInt);
}

impl QueryId for SearchQuery<'_> {
    type QueryId = ();
    // What it looks for changes the SQL, so the prepared statement cache has to key
    // on the text it builds rather than on this type.
    const HAS_STATIC_QUERY_ID: bool = false;
}

impl<Conn> RunQueryDsl<Conn> for SearchQuery<'_> {}

impl QueryFragment<Sqlite> for SearchQuery<'_> {
    fn walk_ast<'b>(&'b self, mut pass: AstPass<'_, 'b, Sqlite>) -> QueryResult<()> {
        let Self {
            search:
                ProfileSearch {
                    head_id,
                    testbed_id,
                    spec_id,
                    line,
                    reports,
                    versions,
                },
            path,
            oldest,
            newest,
            left,
        } = self;
        let order = match versions {
            SearchedVersions::UpTo(_)
            | SearchedVersions::Before(_)
            | SearchedVersions::BeforeStep { .. } => "DESC",
            SearchedVersions::FromStep { .. } => "ASC",
        };
        // Read from the versions down, or SQLite may start from every report of the spec. It reads
        // the bytes of a config from the row's header, and not the config.
        pass.push_sql(
            "SELECT artifact.id, job_execution.job_id, job_execution.iteration, \
             artifact.evicted IS NOT NULL, report.version_id, octet_length(job.config) \
             FROM head_version AS searched \
             CROSS JOIN report INDEXED BY index_report_version_testbed \
             CROSS JOIN job_execution \
             CROSS JOIN artifact \
             CROSS JOIN job \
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
        if let Some(line) = line {
            reports_line(line, &mut pass)?;
        }
        // The execution that takes a profile is its job's last, so the files of the others, which
        // may be many, are not read.
        pass.push_sql(
            " AND job_execution.report_id = report.id \
             AND job_execution.iteration = (SELECT max(each.iteration) FROM job_execution AS each \
             WHERE each.job_id = job_execution.job_id) \
             AND job.id = job_execution.job_id \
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

/// Holds for a report that the line has a point of.
fn reports_line<'b>(
    line: &'b ChangepointLine,
    pass: &mut AstPass<'_, 'b, Sqlite>,
) -> QueryResult<()> {
    pass.push_sql(
        " AND EXISTS (SELECT 1 \
         FROM report_benchmark INDEXED BY index_report_benchmark_variant_report \
         CROSS JOIN metric WHERE report_benchmark.report_id = report.id \
         AND report_benchmark.variant_id = ",
    );
    pass.push_bind_param::<Integer, _>(&line.variant_id)?;
    pass.push_sql(" AND report_benchmark.benchmark_id = ");
    pass.push_bind_param::<Integer, _>(&line.benchmark_id)?;
    pass.push_sql(" AND metric.report_benchmark_id = report_benchmark.id AND metric.measure_id = ");
    pass.push_bind_param::<Integer, _>(&line.measure_id)?;
    pass.push_sql(" AND metric.name = ");
    pass.push_bind_param::<Text, _>(&line.metric)?;
    pass.push_sql(") AND ");
    pass.push_sql(&whole_report("report.id"));
    Ok(())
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
    use std::{
        iter,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use bencher_json::{DateTime, project::profile::MissingBaseReason};
    use diesel::{
        Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
        SelectableHelper as _,
        connection::{InstrumentationEvent, SimpleConnection as _},
    };
    use pretty_assertions::assert_eq;

    use super::{
        FoundProfile, MAX_PROFILES, MAX_REPORTS, MAX_VERSIONS, ProfileSearch, ProfiledBenchmark,
        ProfiledReport, STEP, SearchedReports, SearchedVersions,
    };
    use crate::{
        context::DbConnection,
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
            BaseEntityIds, CreateSpecArgs, JobFixture, ProfileFixture, create_base_entities,
            create_branch_with_head, create_head_version, create_profile, create_report,
            create_runner, create_spec, create_testbed, create_version, set_report_spec,
            setup_test_db,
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
            let runner_id = create_runner(&mut conn);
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

        /// Set a field of the config of the report's job.
        fn set_config(&mut self, report: ProfiledReport, field: &str, value: &serde_json::Value) {
            let config: String = schema::job::table
                .filter(schema::job::report_id.eq(report.id))
                .select(schema::job::config)
                .first(&mut self.conn)
                .unwrap();
            let mut config: serde_json::Value = serde_json::from_str(&config).unwrap();
            config[field] = value.clone();
            diesel::update(schema::job::table.filter(schema::job::report_id.eq(report.id)))
                .set(schema::job::config.eq(config.to_string()))
                .execute(&mut self.conn)
                .unwrap();
        }

        /// Give `Main` so many new versions that a search from the newest one, which it returns,
        /// reads them and none before them in its first step.
        fn pass_a_step(&mut self) -> usize {
            for n in 0..STEP {
                let n = u32::try_from(n).unwrap();
                let version =
                    create_version(&mut self.conn, self.project_id, &uuid(5000 + n), 9, None);
                create_head_version(&mut self.conn, self.heads[0], version);
                self.versions.push(version);
            }
            self.versions.len() - 1
        }

        /// Store so many more reports of the report's branch, version, and testbed, with no job.
        fn repeat(&mut self, report: ProfiledReport, count: i32) {
            self.next += 1;
            let (id, prefix) = (i32::from(report.id), self.next);
            self.conn
                .batch_execute(&format!(
                    "WITH RECURSIVE count(n) AS \
                     (SELECT 1 UNION ALL SELECT n + 1 FROM count WHERE n < {count}) \
                     INSERT INTO report (uuid, project_id, head_id, version_id, testbed_id, \
                     adapter, start_time, end_time, created) \
                     SELECT printf('%08d-0000-0000-0000-%012d', {prefix}, n), project_id, head_id, \
                     version_id, testbed_id, adapter, start_time, end_time, created \
                     FROM count, report WHERE report.id = {id}"
                ))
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
            let artifact_id = create_profile(
                conn,
                JobFixture {
                    project_id: self.project_id,
                    organization_id: self.organization_id,
                    report_id,
                    spec_id,
                },
                ProfileFixture {
                    runner_id: self.runner_id,
                    image: stored.image,
                    command: stored.command,
                    path: stored.path,
                    evicted: stored.evicted,
                    by_the_job: stored.by_the_job,
                },
            );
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
    /// At the same version, of another command.
    const ANOTHER: Stored = Stored {
        command: &["bench"],
        ..OLDER
    };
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
                line: None,
                reports: SearchedReports::Own,
                versions: SearchedVersions::FromStep {
                    step: lab.versions[version],
                    next: None,
                },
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
                line: None,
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
                line: None,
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

    /// Kills: a search that reads every profile of a branch that takes many, one that starts the
    /// count again at each of its steps, and one that says there is none when it ended before it
    /// read them all.
    #[test]
    fn a_search_that_ends_before_it_read_every_profile_does_not_know() {
        let half = usize::try_from(MAX_PROFILES >> 1).unwrap();
        let mut lab = Lab::new();
        let (_, held) = lab.store(OLDER);
        let version = lab.pass_a_step();
        let newer = Stored { version, ..ANOTHER };
        for stored in iter::repeat_n(newer, half).chain(iter::repeat_n(ANOTHER, half - 1)) {
            lab.store(stored);
        }
        let (report, _) = lab.store(Stored {
            start: 10,
            ..stored(On::Main, version)
        });
        assert_eq!(report.base(&mut lab.conn).unwrap(), Ok(held));
        lab.store(ANOTHER);
        assert_eq!(
            report.base(&mut lab.conn).unwrap(),
            Err(MissingBaseReason::Other)
        );
    }

    /// Kills: a search that reads the configs of jobs of any size, one that starts the count of
    /// their bytes again at each of its steps, and one that says there is no profile when it ended
    /// before it read them all.
    #[test]
    fn a_search_reads_a_bounded_number_of_bytes_of_configs() {
        let env = serde_json::json!({ "PAD": "x".repeat(1 << 20) });
        let mut lab = Lab::new();
        let (_, held) = lab.store(OLDER);
        let version = lab.pass_a_step();
        let newer = Stored { version, ..ANOTHER };
        for stored in iter::repeat_n(newer, 8).chain(iter::repeat_n(ANOTHER, 7)) {
            let (report, _) = lab.store(stored);
            lab.set_config(report, "env", &env);
        }
        let (report, _) = lab.store(Stored {
            start: 10,
            ..stored(On::Main, version)
        });
        assert_eq!(report.base(&mut lab.conn).unwrap(), Ok(held));
        let (another, _) = lab.store(ANOTHER);
        lab.set_config(another, "env", &env);
        assert_eq!(
            report.base(&mut lab.conn).unwrap(),
            Err(MissingBaseReason::Other)
        );
    }

    /// Kills: a search that parses more of a job's config than it compares, which fails on a part
    /// that a new job may not have.
    #[test]
    fn a_search_parses_only_what_it_compares_of_a_config() {
        let mut lab = Lab::new();
        let (near, held) = lab.store(START);
        let env: serde_json::Map<_, _> = (0..=bencher_json::MAX_ENV_LEN)
            .map(|n| (n.to_string(), serde_json::Value::from("")))
            .collect();
        let env = serde_json::Value::from(env);
        lab.set_config(near, "env", &env);
        let (report, _) = lab.store(UNDER);
        lab.set_config(report, "env", &env);
        assert_eq!(report.base(&mut lab.conn).unwrap(), Ok(held));
    }

    /// Kills: a search that takes 2 jobs of the same arguments and of other entrypoints for 1
    /// command.
    #[test]
    fn a_search_compares_the_entrypoint_of_a_job() {
        let mut lab = Lab::new();
        let (older, held) = lab.store(OLDER);
        let (near, _) = lab.store(START);
        let (report, _) = lab.store(UNDER);
        for (report, entrypoint) in [(older, "bench"), (near, "other"), (report, "bench")] {
            lab.set_config(report, "entrypoint", &serde_json::json!([entrypoint]));
        }
        assert_eq!(report.base(&mut lab.conn).unwrap(), Ok(held));
    }

    /// Kills: a search that reads every report of the versions that many share, with no profile on
    /// them to count, one that starts the count again at each of its steps, one that counts the
    /// reports of another testbed, and one that says there is no profile past them.
    #[test]
    fn a_search_reads_a_bounded_number_of_reports() {
        let half = i32::try_from(MAX_REPORTS >> 1).unwrap();
        let mut lab = Lab::new();
        let (older, held) = lab.store(OLDER);
        let (elsewhere, _) = lab.store(Stored {
            testbed: 1,
            ..OLDER
        });
        let version = lab.pass_a_step();
        let (report, _) = lab.store(Stored {
            start: 10,
            ..stored(On::Main, version)
        });
        for report in [report, older] {
            lab.repeat(report, half - 1);
        }
        lab.repeat(elsewhere, 2 * half);
        assert_eq!(report.base(&mut lab.conn).unwrap(), Ok(held));
        lab.repeat(older, 1);
        assert_eq!(
            report.base(&mut lab.conn).unwrap(),
            Err(MissingBaseReason::Other)
        );
    }
}
