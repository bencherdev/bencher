//! Reports whose jobs took a profile, and changepoints among them. No runner takes one here, so each
//! file goes up through the API as a user's, and is then written into the API's database as the
//! profile of the report's job. Only the detector writes a changepoint, so each is written as it
//! leaves one, once the reports are in and the threshold holds its changepoint model.

use anyhow::Context as _;
use bencher_json::{
    ChangepointUuid, DateTime, JobUuid, JsonArtifact, JsonArtifactUpload, JsonOrganization,
    JsonProject, JsonReport, JsonThreshold, Sha256,
};
use camino::Utf8Path;
use diesel::{Connection as _, RunQueryDsl as _, SqliteConnection};
use serde::Serialize;

use super::{
    jobs::SPEC,
    seed::{Api, MAIN, Method, NOW, REPORT_DURATION, SeedProject, TESTBED},
};

const NAME: &str = "Loaded Skins";
/// The branch of the change, started from `main` at its second version.
const CHANGE: &str = "faster-hash";
/// A branch with no start point, whose first profile was evicted.
const RELEASE: &str = "release";
/// A branch with no start point, whose latency steps at its third version.
const NIGHTLY: &str = "nightly";
/// Its versions: a profile in each of the first 3, none in the next, and one evicted in the last.
const NIGHTLY_VERSIONS: std::ops::RangeInclusive<u8> = 6..=LAST;
const STEP: u8 = 8;
/// The newest version of every branch.
const LAST: u8 = 10;

/// About 10 seconds of a small benchmark, before and after a change to it.
const BEFORE: &[u8] = include_bytes!("profiles/before.pprof");
const AFTER: &[u8] = include_bytes!("profiles/after.pprof");

/// Where Bencher stores the profile it takes.
const PROFILE: &str = "profile.pprof";
/// What the change's job leaves in each of its 2 iterations.
const OWN: &str = "out/parser.pprof";
/// What it leaves in the first that no reader can draw.
const UNREADABLE: &str = "out/notes.pprof";

/// The benchmarks of the change's report, with 2 measures each: 200 lines.
const BENCHMARKS: usize = 100;

const HOUR: i64 = 60 * 60;

/// The reports with a profile, by what they compare it with.
#[derive(Debug, Serialize)]
pub(super) struct SeedProfiles {
    project: SeedProject,
    /// The first of `main`, with no earlier profile to compare with.
    first: String,
    /// A change against its start point on `main`, with 200 lines and files of the job's own.
    change: String,
    /// On `release`, with a profile that was evicted.
    evicted: String,
    /// The next on `release`, whose base is the evicted one.
    evicted_base: String,
    changepoints: SeedChangepoints,
}

/// Changepoints on lines of `nightly`, by the profiles around their steps.
#[derive(Debug, Serialize)]
struct SeedChangepoints {
    /// One on each side.
    both: ChangepointUuid,
    /// The same, dismissed.
    dismissed: ChangepointUuid,
    /// One before, and none from the step to the next one, a version after.
    before: ChangepointUuid,
    /// None before, at the branch's first version.
    after: ChangepointUuid,
    /// One before, and an evicted one after.
    evicted: ChangepointUuid,
}

pub(super) async fn seed(
    api: &Api,
    db: &Utf8Path,
    organization: &JsonOrganization,
    token: &str,
) -> anyhow::Result<SeedProfiles> {
    let project = api.project(organization, NAME, "public", token).await?;
    let mut lab = Lab {
        api,
        token,
        project: &project,
        db: SqliteConnection::establish(db.as_str())?,
    };
    diesel::sql_query("PRAGMA busy_timeout = 10000").execute(&mut lab.db)?;
    lab.runner()?;

    let first = lab.report(MAIN, 1, None, 1).await?;
    lab.profile(&first, BEFORE, false).await?;
    let start = lab.report(MAIN, 2, None, 1).await?;
    lab.profile(&start, BEFORE, false).await?;
    let change = lab.report(CHANGE, 3, Some(2), BENCHMARKS).await?;
    lab.upload(&change, 0, OWN, AFTER).await?;
    lab.upload(&change, 0, UNREADABLE, b"no profile").await?;
    lab.upload(&change, 1, OWN, BEFORE).await?;
    lab.profile(&change, AFTER, false).await?;
    let evicted = lab.report(RELEASE, 4, None, 1).await?;
    lab.profile(&evicted, BEFORE, true).await?;
    let evicted_base = lab.report(RELEASE, 5, None, 1).await?;
    lab.profile(&evicted_base, AFTER, false).await?;
    let changepoints = lab.nightly().await?;
    drop(lab);

    Ok(SeedProfiles {
        project: project.into(),
        first,
        change,
        evicted,
        evicted_base,
        changepoints,
    })
}

impl SeedProfiles {
    /// The project, and its report whose profile has a base.
    pub(super) fn change(&self) -> (&SeedProject, &str) {
        (&self.project, &self.change)
    }

    /// The project's changepoint with a profile on each side.
    pub(super) fn changepoint(&self) -> ChangepointUuid {
        self.changepoints.both
    }
}

struct Lab<'a> {
    api: &'a Api,
    token: &'a str,
    project: &'a JsonProject,
    db: SqliteConnection,
}

const ACTIVE: i32 = 0;
const DISMISSED: i32 = 1;

fn benchmark_name(benchmark: usize) -> String {
    format!("report::parse_{benchmark:03}")
}

/// Nanoseconds, a fifth more from the step of `nightly` on.
fn latency(benchmark: usize, version: u8) -> usize {
    if version < STEP {
        1_000 + 10 * benchmark
    } else {
        1_200 + 12 * benchmark
    }
}

fn hash(version: u8) -> String {
    format!("{version:x}").repeat(40)
}

impl Lab<'_> {
    /// The runner that every execution here ran on.
    fn runner(&mut self) -> anyhow::Result<()> {
        diesel::sql_query(format!(
            "INSERT INTO runner (uuid, name, slug, key_hash, created, modified) \
             VALUES ('{uuid}', 'Fryer', 'fryer', '{key_hash}', {NOW}, {NOW})",
            uuid = JobUuid::new(),
            key_hash = "0".repeat(64),
        ))
        .execute(&mut self.db)?;
        Ok(())
    }

    /// The reports of `nightly`, the profiles of their jobs, and the changepoints on their lines.
    async fn nightly(&mut self) -> anyhow::Result<SeedChangepoints> {
        for version in NIGHTLY_VERSIONS {
            let report = self.report(NIGHTLY, version, None, 5).await?;
            match version {
                ..STEP => self.profile(&report, BEFORE, false).await?,
                STEP => self.profile(&report, AFTER, false).await?,
                LAST => self.profile(&report, AFTER, true).await?,
                _ => self.job(&report)?,
            }
        }
        let thresholds = format!("/v0/projects/{}/thresholds", self.project.slug);
        let threshold: JsonThreshold = self
            .api
            .send(
                Method::Post,
                &thresholds,
                self.token,
                &serde_json::json!({
                    "branch": NIGHTLY,
                    "testbed": TESTBED,
                    "measure": "latency",
                    "test": "t_test",
                    "upper_boundary": 0.99,
                    "changepoint_model": {
                        "test": "changepoint",
                        "max_sample_size": 64,
                        "upper_boundary": 0.05,
                        "significance": 0.001,
                    },
                }),
            )
            .await?;
        let mut write = |benchmark: usize, version: u8, status: i32| {
            self.changepoint(&threshold, benchmark, version, status)
        };
        let both = write(0, STEP, ACTIVE)?;
        let before = write(1, STEP + 1, ACTIVE)?;
        write(1, LAST, ACTIVE)?;
        Ok(SeedChangepoints {
            both,
            dismissed: write(4, STEP, DISMISSED)?,
            before,
            after: write(3, 6, ACTIVE)?,
            evicted: write(2, STEP + 1, ACTIVE)?,
        })
    }

    /// A changepoint on the latency of a benchmark at the version, found and confirmed by 1 scan.
    fn changepoint(
        &mut self,
        threshold: &JsonThreshold,
        benchmark: usize,
        version: u8,
        status: i32,
    ) -> anyhow::Result<ChangepointUuid> {
        let uuid = ChangepointUuid::new();
        let (before, after) = (latency(benchmark, STEP - 1), latency(benchmark, STEP));
        let written = diesel::sql_query(format!(
            "INSERT INTO changepoint (uuid, project_id, head_id, testbed_id, spec_id, benchmark_id, \
             variant_id, measure_id, metric, version_id, threshold_id, model_id, mean_before, \
             mean_after, stddev_before, stddev_after, pvalue, tstatistic, degrees_of_freedom, status, \
             created, modified) \
             SELECT '{uuid}', report.project_id, report.head_id, report.testbed_id, report.spec_id, \
             benchmark.id, report_benchmark.variant_id, threshold.measure_id, 'value', \
             report.version_id, threshold.id, threshold.changepoint_model_id, {before}, {after}, 4, 5, \
             0.00002, -12.5, 3, {status}, {NOW}, {NOW} \
             FROM threshold \
             JOIN branch ON branch.id = threshold.branch_id \
             JOIN report ON report.head_id = branch.head_id \
             JOIN version ON version.id = report.version_id AND version.hash = '{hash}' \
             JOIN report_benchmark ON report_benchmark.report_id = report.id \
             AND report_benchmark.iteration = 0 \
             JOIN benchmark ON benchmark.id = report_benchmark.benchmark_id \
             AND benchmark.name = '{name}' \
             WHERE threshold.uuid = '{threshold}'",
            hash = hash(version),
            name = benchmark_name(benchmark),
            threshold = threshold.uuid,
        ))
        .execute(&mut self.db)?;
        anyhow::ensure!(written == 1, "No line to write changepoint {uuid} on");
        diesel::sql_query(format!(
            "INSERT INTO changepoint_scan (changepoint_id, mean_before, mean_after, stddev_before, \
             stddev_after, pvalue, tstatistic, degrees_of_freedom, points_hash, created) \
             SELECT id, mean_before, mean_after, stddev_before, stddev_after, pvalue, tstatistic, \
             degrees_of_freedom, 0, created FROM changepoint WHERE uuid = '{uuid}'"
        ))
        .execute(&mut self.db)?;
        Ok(uuid)
    }

    /// A report of 2 iterations on `branch`, `11 - version` hours ago, started from `main` at the
    /// version `start_point`, with 2 lines for each of `benchmarks`.
    async fn report(
        &self,
        branch: &str,
        version: u8,
        start_point: Option<u8>,
        benchmarks: usize,
    ) -> anyhow::Result<String> {
        let start = NOW - (1 + i64::from(LAST - version)) * HOUR;
        let results: serde_json::Map<String, serde_json::Value> = (0..benchmarks)
            .map(|benchmark| {
                let entry = serde_json::json!([{
                    "measures": {
                        "latency": { "value": latency(benchmark, version) },
                        "throughput": { "value": 500 + benchmark },
                    },
                }]);
                (benchmark_name(benchmark), entry)
            })
            .collect();
        let results = serde_json::Value::Object(results).to_string();
        let path = format!("/v0/projects/{}/reports", self.project.slug);
        let body = serde_json::json!({
            "branch": branch,
            "hash": hash(version),
            "start_point": start_point.map(|version| serde_json::json!({
                "branch": MAIN,
                "hash": hash(version),
            })),
            "testbed": TESTBED,
            "start_time": DateTime::try_from(start)?,
            "end_time": DateTime::try_from(start + REPORT_DURATION)?,
            "results": [results, results],
            "settings": { "adapter": "json" },
        });
        let report: JsonReport = self
            .api
            .send(Method::Post, &path, self.token, &body)
            .await?;
        Ok(report.uuid.to_string())
    }

    /// Store `bytes` as a file of the report's iteration.
    async fn upload(
        &self,
        report: &str,
        iteration: u32,
        path: &str,
        bytes: &[u8],
    ) -> anyhow::Result<JsonArtifact> {
        let uploads = format!(
            "/v0/projects/{}/reports/{report}/uploads",
            self.project.slug
        );
        let new = serde_json::json!({
            "iteration": iteration,
            "path": path,
            "size": bytes.len(),
        });
        let upload: JsonArtifactUpload = self
            .api
            .send(Method::Post, &uploads, self.token, &new)
            .await?;
        let upload = format!("{uploads}/{}", upload.upload);
        self.api
            .send_chunk(&format!("{upload}?offset=0"), self.token, bytes)
            .await?;
        let digest = format!("sha256:{}", Sha256::compute(bytes));
        self.api
            .send(
                Method::Put,
                &upload,
                self.token,
                &serde_json::json!({ "digest": digest }),
            )
            .await
    }

    /// Store `bytes` as the profile that Bencher took of the report's job, after 2 iterations.
    async fn profile(&mut self, report: &str, bytes: &[u8], evicted: bool) -> anyhow::Result<()> {
        let artifact = self.upload(report, 2, PROFILE, bytes).await?.uuid;
        self.job(report)?;
        let evicted = if evicted {
            NOW.to_string()
        } else {
            "NULL".to_owned()
        };
        let execution = JobUuid::new();
        self.write(
            report,
            &[
                format!(
                    "INSERT INTO job_execution (uuid, job_id, report_id, iteration, runner_id, \
                     timeout, status, sent, last_heartbeat) \
                     SELECT '{execution}', job.id, job.report_id, 2, \
                     (SELECT id FROM runner WHERE slug = 'fryer'), 3600, 2, {NOW}, {NOW} \
                     FROM job JOIN report ON report.id = job.report_id WHERE report.uuid = '{report}'"
                ),
                format!(
                    "UPDATE artifact SET evicted = {evicted}, job_execution_id = \
                     (SELECT id FROM job_execution WHERE uuid = '{execution}') \
                     WHERE uuid = '{artifact}'"
                ),
            ],
        )
    }

    /// The report's job, processed, as one with its results in.
    fn job(&mut self, report: &str) -> anyhow::Result<()> {
        let config = serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": self.project.uuid,
            "digest": format!("sha256:{}", "0".repeat(64)),
            "image": format!("{}:{report}", self.project.slug),
            "timeout": 3600,
            "iter": 2,
            "profile": true,
        });
        let job = JobUuid::new();
        self.write(
            report,
            &[
                format!(
                    "UPDATE report SET spec_id = (SELECT id FROM spec WHERE slug = '{SPEC}') \
                     WHERE uuid = '{report}'"
                ),
                format!(
                    "INSERT INTO job (uuid, organization_id, project_id, report_id, source_ip, \
                     spec_id, config, timeout, priority, status, started, completed, created, modified) \
                     SELECT '{job}', project.organization_id, project.id, report.id, '127.0.0.1', \
                     report.spec_id, '{config}', 3600, 0, 4, {NOW}, {NOW}, {NOW}, {NOW} \
                     FROM report JOIN project ON project.id = report.project_id \
                     WHERE report.uuid = '{report}'"
                ),
                format!(
                    "INSERT INTO job_duration_by_report (report_id, job_duration) \
                     SELECT id, {REPORT_DURATION} FROM report WHERE uuid = '{report}'"
                ),
            ],
        )
    }

    fn write(&mut self, report: &str, statements: &[String]) -> anyhow::Result<()> {
        self.db
            .transaction(|conn| {
                for statement in statements {
                    diesel::sql_query(statement).execute(conn)?;
                }
                Ok::<_, diesel::result::Error>(())
            })
            .with_context(|| format!("Failed to write the job of report {report}"))
    }
}
