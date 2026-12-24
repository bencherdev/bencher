//! Reports whose jobs took a profile. No runner takes one here, so each file goes up through the
//! API as a user's, and is then written into the API's database as the profile of the report's job.

use anyhow::Context as _;
use bencher_json::{
    DateTime, JobUuid, JsonArtifact, JsonArtifactUpload, JsonOrganization, JsonProject, JsonReport,
    Sha256,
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
    drop(lab);

    Ok(SeedProfiles {
        project: project.into(),
        first,
        change,
        evicted,
        evicted_base,
    })
}

impl SeedProfiles {
    /// The project, and its report whose profile has a base.
    pub(super) fn change(&self) -> (&SeedProject, &str) {
        (&self.project, &self.change)
    }
}

struct Lab<'a> {
    api: &'a Api,
    token: &'a str,
    project: &'a JsonProject,
    db: SqliteConnection,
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

    /// A report of 2 iterations on `branch`, `6 - version` hours ago, started from `main` at the
    /// version `start_point`, with 2 lines for each of `benchmarks`.
    async fn report(
        &self,
        branch: &str,
        version: u8,
        start_point: Option<u8>,
        benchmarks: usize,
    ) -> anyhow::Result<String> {
        let start = NOW - (6 - i64::from(version)) * HOUR;
        let results: serde_json::Map<String, serde_json::Value> = (0..benchmarks)
            .map(|benchmark| {
                let entry = serde_json::json!([{
                    "measures": {
                        "latency": { "value": 1_000 + 10 * benchmark },
                        "throughput": { "value": 500 + benchmark },
                    },
                }]);
                (format!("report::parse_{benchmark:03}"), entry)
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
        let config = serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": self.project.uuid,
            "digest": format!("sha256:{}", "0".repeat(64)),
            "image": format!("{}:{report}", self.project.slug),
            "timeout": 3600,
            "iter": 2,
            "profile": true,
        });
        let evicted = if evicted {
            NOW.to_string()
        } else {
            "NULL".to_owned()
        };
        let (job, execution) = (JobUuid::new(), JobUuid::new());
        self.db
            .transaction(|conn| {
                for statement in [
                    format!(
                        "UPDATE report SET spec_id = (SELECT id FROM spec WHERE slug = '{SPEC}') \
                         WHERE uuid = '{report}'"
                    ),
                    // Processed, as a job with its results in.
                    format!(
                        "INSERT INTO job (uuid, organization_id, project_id, report_id, source_ip, \
                         spec_id, config, timeout, priority, status, started, completed, created, modified) \
                         SELECT '{job}', project.organization_id, project.id, report.id, '127.0.0.1', \
                         report.spec_id, '{config}', 3600, 0, 4, {NOW}, {NOW}, {NOW}, {NOW} \
                         FROM report JOIN project ON project.id = report.project_id \
                         WHERE report.uuid = '{report}'"
                    ),
                    format!(
                        "INSERT INTO job_execution (uuid, job_id, report_id, iteration, runner_id, \
                         timeout, status, sent, last_heartbeat) \
                         SELECT '{execution}', id, report_id, 2, (SELECT id FROM runner WHERE slug = 'fryer'), \
                         3600, 2, {NOW}, {NOW} FROM job WHERE uuid = '{job}'"
                    ),
                    format!(
                        "UPDATE artifact SET evicted = {evicted}, job_execution_id = \
                         (SELECT id FROM job_execution WHERE uuid = '{execution}') \
                         WHERE uuid = '{artifact}'"
                    ),
                ] {
                    diesel::sql_query(statement).execute(conn)?;
                }
                Ok::<_, diesel::result::Error>(())
            })
            .with_context(|| format!("Failed to write the job of report {report}"))
    }
}
