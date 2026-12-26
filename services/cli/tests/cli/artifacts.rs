#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test of the `bencher` binary"
)]
//! `bencher run --artifact` against the API served in this process.

use std::{process::Output, time::Duration};

use bencher_api_tests::{
    ArtifactLimit, ArtifactLimits, TestProject, TestServer, TestServerOptions, TestUser,
};
use bencher_json::{
    JobUuid, JsonArtifact, JsonProject, JsonReport, JsonReports, OrganizationUuid, ReportUuid,
    runner::{
        CounterEvent, CounterRing, CounterValue, JsonCounter, JsonFailedArtifact,
        JsonIterationOutput, JsonJobOutput, JsonMissingProfile, MissingProfileReason,
    },
};
use diesel::RunQueryDsl as _;
use sha2::Digest as _;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::watch,
};

pub const BIN: &str = env!("CARGO_BIN_EXE_bencher");
pub const WAIT: Duration = Duration::from_secs(120);
pub const BMF: &str = r#"echo '{"bench": {"latency": {"value": 1.0}}}'"#;
const LIMITS: ArtifactLimits = ArtifactLimits {
    free: ArtifactLimit {
        per_run: 64 * 1024 * 1024,
        total: 256 * 1024 * 1024,
    },
    pro: ArtifactLimit {
        per_run: 64 * 1024 * 1024,
        total: 256 * 1024 * 1024,
    },
};
const ATTACH_REFUSED: &str = "a job attached with `--job` stores those it was submitted with";

pub struct Fixture {
    pub server: TestServer,
    pub user: TestUser,
    pub project: TestProject,
    pub dir: tempfile::TempDir,
}

pub async fn fixture(label: &str) -> Fixture {
    fixture_with(label, LIMITS).await
}

pub async fn fixture_with(label: &str, limits: ArtifactLimits) -> Fixture {
    let server = TestServer::new_with_options(TestServerOptions {
        artifact_limits: Some(limits),
        ..TestServerOptions::default()
    })
    .await;
    let user = server
        .signup("Test User", &format!("cli-artifacts-{label}@example.com"))
        .await;
    let org = server
        .create_org(&user, &format!("CLI Artifacts {label} Org"))
        .await;
    let project = server
        .create_v0_project(&user, &org, &format!("CLI Artifacts {label} Project"))
        .await;
    Fixture {
        server,
        user,
        project,
        dir: tempfile::tempdir().expect("Failed to make a directory"),
    }
}

/// A fixture whose project is unclaimed: its organization has no member.
async fn unclaimed_fixture(label: &str) -> Fixture {
    let fixture = fixture(label).await;
    diesel::sql_query(
        "DELETE FROM organization_role WHERE organization_id =
            (SELECT organization_id FROM project WHERE uuid = ?)",
    )
    .bind::<diesel::sql_types::Text, _>(fixture.project.uuid.to_string())
    .execute(&mut fixture.db_writer())
    .expect("Failed to unclaim the project");
    fixture
}

impl Fixture {
    fn write(&self, name: &str, data: &[u8]) {
        std::fs::write(self.dir.path().join(name), data).expect("Failed to write a file");
    }

    pub async fn run(&self, host: &str, args: &[&str]) -> Output {
        tokio::time::timeout(WAIT, self.command(host, args).output())
            .await
            .expect("The CLI never finished")
            .expect("The CLI failed to run")
    }

    /// `bencher run` as the project's user, with its output piped.
    fn command(&self, host: &str, args: &[&str]) -> Command {
        let mut command = self.anonymous_command(host, args);
        command.env("BENCHER_API_KEY", &self.user.token);
        command
    }

    async fn anonymous_run(&self, args: &[&str]) -> Output {
        tokio::time::timeout(
            WAIT,
            self.anonymous_command(&self.server.url, args).output(),
        )
        .await
        .expect("The CLI never finished")
        .expect("The CLI failed to run")
    }

    /// `bencher run` with no credential, with its output piped.
    fn anonymous_command(&self, host: &str, args: &[&str]) -> Command {
        let slug: &str = self.project.slug.as_ref();
        let mut command = Command::new(BIN);
        command
            .current_dir(self.dir.path())
            .env_remove("BENCHER_API_KEY")
            .env_remove("BENCHER_API_TOKEN")
            .env_remove("BENCHER_PROJECT")
            .env("HOME", self.dir.path())
            .envs([crate::ROOT_CERTS])
            .args([
                "run",
                "--host",
                host,
                "--project",
                slug,
                "--branch",
                "main",
                "--testbed",
                "localhost",
                "--adapter",
                "json",
            ])
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        command
    }

    pub async fn reports(&self) -> Vec<JsonReport> {
        let slug: &str = self.project.slug.as_ref();
        let reports: JsonReports = self
            .server
            .client
            .get(self.server.api_url(&format!("/v0/projects/{slug}/reports")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .send()
            .await
            .expect("Request failed")
            .json()
            .await
            .expect("Failed to parse the reports");
        reports.0
    }

    async fn only_report(&self) -> ReportUuid {
        let [report] = self.reports().await.try_into().expect("Not 1 report");
        report.uuid
    }

    async fn artifacts(&self, report: ReportUuid) -> Vec<JsonArtifact> {
        let slug: &str = self.project.slug.as_ref();
        let report: JsonReport = self
            .server
            .client
            .get(
                self.server
                    .api_url(&format!("/v0/projects/{slug}/reports/{report}")),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .send()
            .await
            .expect("Request failed")
            .json()
            .await
            .expect("Failed to parse the report");
        let mut artifacts = report.artifacts.expect("No artifacts in the report");
        artifacts.sort_by_key(|artifact| (artifact.iteration.0, artifact.path.to_string()));
        artifacts
    }

    async fn download(&self, report: ReportUuid, artifact: &JsonArtifact) -> Vec<u8> {
        let slug: &str = self.project.slug.as_ref();
        let resp = self
            .server
            .client
            .get(self.server.api_url(&format!(
                "/v0/projects/{slug}/reports/{report}/artifacts/{}",
                artifact.uuid
            )))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert!(resp.status().is_success(), "{}", resp.status());
        resp.bytes().await.expect("Failed to read").to_vec()
    }

    /// A spec of the server's, whose UUID a job submits with.
    fn spec(&self) -> String {
        self.spec_in(Some("firecracker"))
    }

    fn spec_in(&self, sandbox: Option<&str>) -> String {
        let spec = bencher_json::SpecUuid::new().to_string();
        diesel::sql_query(
            "INSERT INTO spec (uuid, name, slug, os, architecture, sandbox, cpu, memory, disk, network, created, modified)
                VALUES (?, ?, ?, 'linux', 'x86_64', ?, 1, 1073741824, 1073741824, 0, 0, 0)",
        )
        .bind::<diesel::sql_types::Text, _>(&spec)
        .bind::<diesel::sql_types::Text, _>(format!("spec-{spec}"))
        .bind::<diesel::sql_types::Text, _>(format!("spec-{spec}"))
        .bind::<diesel::sql_types::Nullable<diesel::sql_types::Text>, _>(sandbox)
        .execute(&mut self.db_writer())
        .expect("Failed to insert the spec");
        spec
    }

    /// A connection that waits for the server's writes, which a test's own write runs beside.
    fn db_writer(&self) -> bencher_schema::context::DbConnection {
        let mut conn = self.server.db_conn();
        diesel::sql_query("PRAGMA busy_timeout = 10000")
            .execute(&mut conn)
            .expect("Failed to set the busy timeout");
        conn
    }

    /// An image of the project by digest, which a job submits with and the server never pulls.
    fn image(&self) -> String {
        format!("localhost/{}@sha256:{}", self.project.slug, "a".repeat(64))
    }

    /// `bencher run` with no credential but one in `args`, which submits a job of 2 iterations that
    /// declares `a.bin`, and that job.
    async fn anonymous_job(
        &self,
        host: &str,
        args: &[&str],
    ) -> (tokio::process::Child, bencher_json::JsonJob) {
        let (image, spec) = (self.image(), self.spec());
        let mut job_args = vec![
            "--image",
            &image,
            "--spec",
            &spec,
            "--iter",
            "2",
            "--artifact",
            "a.bin",
        ];
        job_args.extend(args);
        let child = self
            .anonymous_command(host, &job_args)
            .spawn()
            .expect("The CLI failed to start");
        (child, self.pending_job().await)
    }

    /// The project's newest job, once the CLI has submitted it.
    async fn pending_job(&self) -> bencher_json::JsonJob {
        let slug: &str = self.project.slug.as_ref();
        let started = std::time::Instant::now();
        loop {
            let jobs: bencher_json::JsonJobs = self
                .server
                .client
                .get(self.server.api_url(&format!("/v0/projects/{slug}/jobs")))
                .header(
                    bencher_json::AUTHORIZATION,
                    bencher_json::bearer_header(&self.user.token),
                )
                .send()
                .await
                .expect("Request failed")
                .json()
                .await
                .expect("Failed to parse the jobs");
            if let Some(job) = jobs
                .0
                .into_iter()
                .find(|job| job.status == bencher_json::JobStatus::Pending)
            {
                return job;
            }
            assert!(started.elapsed() < WAIT, "The CLI never submitted its job");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Ends the job as if its 2 iterations had run: the first stored `a.bin`, and the second
    /// could not, as its runner reported.
    async fn process(&self, job: &bencher_json::JsonJob) {
        self.process_with(
            job,
            Some(vec![JsonFailedArtifact {
                path: "a.bin".parse().expect("Path"),
                error: "over the limit".to_owned(),
                reason: None,
            }]),
        )
        .await;
    }

    /// Ends the job as if its 2 iterations had run: the first stored `a.bin`, and the second's
    /// runner listed `failed`.
    async fn process_with(
        &self,
        job: &bencher_json::JsonJob,
        failed: Option<Vec<JsonFailedArtifact>>,
    ) {
        self.end_job(job, vec![None, failed]).await;
    }

    /// Ends the job as if the first iteration stored `a.bin`, with 1 clean run for each list of
    /// `failed` artifacts its runner sent.
    async fn end_job(
        &self,
        job: &bencher_json::JsonJob,
        failed: Vec<Option<Vec<JsonFailedArtifact>>>,
    ) {
        self.upload(job.report, "a.bin", b"first!").await;
        self.store_output(job, failed).await;
    }

    /// Ends the job with 1 clean run for each list of `failed` artifacts its runner sent.
    async fn store_output(
        &self,
        job: &bencher_json::JsonJob,
        failed: Vec<Option<Vec<JsonFailedArtifact>>>,
    ) {
        self.end_job_with(job, failed, None, None).await;
    }

    /// Ends the job with 1 clean run for each list of `failed` artifacts its runner sent, and with
    /// why it has no profile, or how the command of its profile failed, if it says.
    async fn end_job_with(
        &self,
        job: &bencher_json::JsonJob,
        failed: Vec<Option<Vec<JsonFailedArtifact>>>,
        missing_profile: Option<JsonMissingProfile>,
        profile_exit_code: Option<i32>,
    ) {
        let run = |failed: Option<Vec<JsonFailedArtifact>>| JsonIterationOutput {
            exit_code: 0,
            stdout: Some("{\"bench\": {\"latency\": {\"value\": 1.0}}}".to_owned()),
            stderr: None,
            output: None,
            failed_artifacts: failed,
            counters: None,
        };
        let output = JsonJobOutput {
            results: failed.into_iter().map(run).collect(),
            error: None,
            missing_profile,
            profile_exit_code,
        };
        self.end_job_as(job, &output).await;
    }

    /// Ends the job with `output`.
    async fn end_job_as(&self, job: &bencher_json::JsonJob, output: &JsonJobOutput) {
        self.server
            .context()
            .oci_storage()
            .job_output()
            .put(self.project.uuid, job.uuid, output)
            .await
            .expect("Failed to store the job's output");
        diesel::sql_query("UPDATE job SET status = 4 WHERE uuid = ?")
            .bind::<diesel::sql_types::Text, _>(job.uuid.to_string())
            .execute(&mut self.db_writer())
            .expect("Failed to end the job");
    }

    /// The outputs of a `--quiet` run that submits a job with `key` and waits for it, and of one of the
    /// user's that then attaches to it.
    /// The job ends with 2 clean iterations, of which only the second has counts.
    async fn half_counted_job(
        &self,
        key: &str,
        spec: &str,
        profile: bool,
        is_stored: bool,
        missing: Option<MissingProfileReason>,
    ) -> [Output; 2] {
        let image = self.image();
        let mut args = vec![
            "--key",
            key,
            "--image",
            &image,
            "--spec",
            spec,
            "--job-poll-interval",
            "1",
            "--quiet",
        ];
        if profile {
            args.push("--profile");
        }
        let waiting = self
            .anonymous_command(&self.server.url, &args)
            .spawn()
            .expect("The CLI failed to start");
        let job = self.pending_job().await;
        if is_stored {
            self.take_profile(&job).await;
        }
        let run = |counters| JsonIterationOutput {
            exit_code: 0,
            stdout: Some("{\"bench\": {\"latency\": {\"value\": 1.0}}}".to_owned()),
            stderr: None,
            output: None,
            failed_artifacts: None,
            counters,
        };
        let counter = JsonCounter {
            event: CounterEvent::Instructions,
            ring: CounterRing::User,
            value: CounterValue(1),
            raw: 2u64.into(),
            baseline: 1u64.into(),
        };
        let output = JsonJobOutput {
            results: vec![run(None), run(Some(vec![counter]))],
            error: None,
            missing_profile: missing.map(JsonMissingProfile::from),
            profile_exit_code: None,
        };
        self.end_job_as(&job, &output).await;
        [finish(waiting).await, self.attach(job.uuid).await]
    }

    /// Claims the project's organization as the user.
    async fn claim(&self) {
        let organization = self.organization().await;
        let resp = self
            .server
            .client
            .post(
                self.server
                    .api_url(&format!("/v0/organizations/{organization}/claim")),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .json(&serde_json::json!({}))
            .send()
            .await
            .expect("Request failed");
        assert!(resp.status().is_success(), "{}", resp.status());
    }

    async fn organization(&self) -> OrganizationUuid {
        let slug: &str = self.project.slug.as_ref();
        let project: JsonProject = self
            .server
            .client
            .get(self.server.api_url(&format!("/v0/projects/{slug}")))
            .send()
            .await
            .expect("Request failed")
            .json()
            .await
            .expect("Failed to parse the project");
        project.organization
    }

    /// Fails unless the output says that the unclaimed project stores no artifacts, with the link
    /// that claims it, and names no artifact as failed.
    async fn assert_skipped(&self, output: &Output) {
        let text = all(output);
        let slug = &self.project.slug;
        assert!(
            text.contains(&format!(
                "Skipping artifacts: Project ({slug}) is not claimed, so it cannot store artifacts. Claim the project: "
            )),
            "{text}"
        );
        let organization = self.organization().await;
        assert!(
            text.contains(&format!("/auth/signup?claim={organization}")),
            "{text}"
        );
        assert!(!text.contains("Failed to store artifact"), "{text}");
    }

    /// Leaves what the execution that takes the job's profile leaves: its row, and the profile's.
    async fn take_profile(&self, job: &bencher_json::JsonJob) {
        self.upload(job.report, "profile.pprof", b"samples").await;
        let mut conn = self.db_writer();
        for sql in [
            "UPDATE job SET config = json_set(config, '$.profile', json('true')) WHERE uuid = ?",
            "INSERT INTO runner (uuid, name, slug, key_hash, created, modified)
                SELECT uuid, uuid, uuid, uuid, 0, 0 FROM job WHERE uuid = ?",
            "INSERT INTO job_execution (uuid, job_id, report_id, iteration, runner_id, timeout, status, sent, last_heartbeat)
                SELECT lower(hex(randomblob(16))), job.id, job.report_id, 1, runner.id, 60, 2, 0, 0
                FROM job INNER JOIN runner ON runner.uuid = job.uuid WHERE job.uuid = ?",
            "UPDATE artifact SET iteration = 1, job_execution_id =
                (SELECT job_execution.id FROM job_execution WHERE job_execution.report_id = artifact.report_id)
                WHERE report_id = (SELECT report_id FROM job WHERE uuid = ?)",
        ] {
            diesel::sql_query(sql)
                .bind::<diesel::sql_types::Text, _>(job.uuid.to_string())
                .execute(&mut conn)
                .expect("Failed to leave the profile's execution");
        }
    }

    pub async fn upload(&self, report: ReportUuid, path: &str, data: &[u8]) -> JsonArtifact {
        let slug: &str = self.project.slug.as_ref();
        let uploads = self
            .server
            .api_url(&format!("/v0/projects/{slug}/reports/{report}/uploads"));
        let bearer = bencher_json::bearer_header(&self.user.token);
        let upload: bencher_json::JsonArtifactUpload = self
            .server
            .client
            .post(&uploads)
            .header(bencher_json::AUTHORIZATION, &bearer)
            .json(&serde_json::json!({ "iteration": 0, "path": path, "size": data.len() }))
            .send()
            .await
            .expect("Request failed")
            .json()
            .await
            .expect("Failed to parse the upload");
        let upload = format!("{uploads}/{}", upload.upload);
        let resp = self
            .server
            .client
            .patch(format!("{upload}?offset=0"))
            .header(bencher_json::AUTHORIZATION, &bearer)
            .body(data.to_vec())
            .send()
            .await
            .expect("Request failed");
        assert!(resp.status().is_success(), "{}", resp.status());
        let resp = self
            .server
            .client
            .put(&upload)
            .header(bencher_json::AUTHORIZATION, &bearer)
            .json(&serde_json::json!({ "digest": digest(data) }))
            .send()
            .await
            .expect("Request failed");
        assert!(resp.status().is_success(), "{}", resp.status());
        resp.json().await.expect("Failed to parse the artifact")
    }

    /// `bencher run --job`, which waits for the job and reports its results.
    async fn attach(&self, job: JobUuid) -> Output {
        let slug: &str = self.project.slug.as_ref();
        let mut command = Command::new(BIN);
        command
            .current_dir(self.dir.path())
            .env_remove("BENCHER_API_KEY")
            .env_remove("BENCHER_API_TOKEN")
            .env_remove("BENCHER_PROJECT")
            .env("HOME", self.dir.path())
            .envs([crate::ROOT_CERTS])
            .args([
                "run",
                "--host",
                &self.server.url,
                "--key",
                &self.user.token,
                "--project",
                slug,
                "--job",
                &job.to_string(),
                "--job-poll-interval",
                "1",
            ]);
        tokio::time::timeout(WAIT, command.output())
            .await
            .expect("The CLI never finished")
            .expect("The CLI failed to run")
    }
}

async fn finish(child: tokio::process::Child) -> Output {
    tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .expect("The CLI never finished")
        .expect("The CLI failed to run")
}

fn digest(data: &[u8]) -> String {
    let hex: String = sha2::Sha256::digest(data)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    format!("sha256:{hex}")
}

pub fn all(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

pub fn assert_success(output: &Output) {
    assert!(output.status.success(), "{}", all(output));
}

pub fn assert_failure(output: &Output) {
    assert!(!output.status.success(), "{}", all(output));
}

// Fails if a declared file is not stored with its report, under the wrong kind, size, or
// digest, if the download returns other bytes, or if the output does not list it.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_run_stores_each_declared_file_with_its_report() {
    let fixture = fixture("local").await;
    let a = b"binary bytes".as_slice();
    let b = b"#[histogram]".as_slice();
    fixture.write("a.bin", a);
    fixture.write("b.hlog", b);

    let output = fixture
        .run(
            &fixture.server.url,
            &["--artifact", "a.bin", "--artifact", "b.hlog", BMF],
        )
        .await;
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("a.bin (12 bytes)"), "{stdout}");
    assert!(stdout.contains("b.hlog (12 bytes)"), "{stdout}");

    let report = fixture.only_report().await;
    let artifacts = fixture.artifacts(report).await;
    let found: Vec<(&str, &str, u64, &str)> = artifacts
        .iter()
        .map(|artifact| {
            (
                artifact.path.as_ref(),
                artifact.kind.as_ref(),
                u64::from(artifact.size),
                artifact.digest.as_ref(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("a.bin", "bin", 12, digest(a).as_str()),
            ("b.hlog", "hlog", 12, digest(b).as_str()),
        ]
    );
    for (artifact, data) in artifacts.iter().zip([a, b]) {
        assert_eq!(fixture.download(report, artifact).await, data);
    }
}

// Fails if a run of 3 iterations does not store each iteration's own copy of the file.
#[tokio::test(flavor = "multi_thread")]
async fn each_iteration_stores_its_own_copy() {
    let fixture = fixture("iter").await;
    let output = fixture
        .run(
            &fixture.server.url,
            &[
                "--iter",
                "3",
                "--artifact",
                "count.txt",
                &format!("echo x >> count.txt && {BMF}"),
            ],
        )
        .await;
    assert_success(&output);

    let report = fixture.only_report().await;
    let artifacts = fixture.artifacts(report).await;
    let found: Vec<(u32, &str, u64)> = artifacts
        .iter()
        .map(|artifact| {
            (
                artifact.iteration.0,
                artifact.path.as_ref(),
                u64::from(artifact.size),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (0, "count.txt", 2),
            (1, "count.txt", 4),
            (2, "count.txt", 6)
        ]
    );
}

// Fails if a file larger than a chunk does not arrive whole, or if the run does not resume a
// chunk whose connection drops part way.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_goes_up_in_chunks_and_resumes_a_dropped_one() {
    let fixture = fixture("large").await;
    let chunk = fixture.server.context().oci_storage.chunk_size();
    let data: Vec<u8> = (0..chunk * 2 + 4096)
        .map(|i| u8::try_from(i % 241).expect("Invalid byte"))
        .collect();
    fixture.write("large.bin", &data);

    let proxy = DroppingProxy::start(&fixture.server.url, "PATCH ", 1024 * 1024).await;
    let output = fixture
        .run(&proxy.url, &["--artifact", "large.bin", BMF])
        .await;
    assert_success(&output);
    assert!(proxy.dropped(), "no chunk was dropped");

    let report = fixture.only_report().await;
    let [artifact] = fixture
        .artifacts(report)
        .await
        .try_into()
        .expect("Not 1 artifact");
    assert_eq!(artifact.digest.as_ref(), digest(&data));
    assert!(
        fixture.download(report, &artifact).await == data,
        "the download differs"
    );
}

// Fails if a missing file or a refused upload leaves the exit status at zero, if
// `--allow-failure` does not keep it at zero, or if the report is not stored in each case.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_upload_fails_the_command_after_the_report_is_stored() {
    let fixture = fixture("failed").await;
    fixture.write("kept.bin", b"kept");
    let over = usize::try_from(LIMITS.free.per_run).expect("Invalid limit") + 1;
    fixture.write("over.bin", &vec![0; over]);

    let output = fixture
        .run(
            &fixture.server.url,
            &["--artifact", "kept.bin", "--artifact", "missing.bin", BMF],
        )
        .await;
    assert_failure(&output);
    assert!(all(&output).contains("missing.bin"), "{}", all(&output));
    let output = fixture
        .run(&fixture.server.url, &["--artifact", "over.bin", BMF])
        .await;
    assert_failure(&output);
    assert!(all(&output).contains("over.bin"), "{}", all(&output));
    assert!(all(&output).contains("per run"), "{}", all(&output));
    let output = fixture
        .run(
            &fixture.server.url,
            &["--allow-failure", "--artifact", "missing.bin", BMF],
        )
        .await;
    assert_success(&output);
    assert!(all(&output).contains("missing.bin"), "{}", all(&output));

    let reports = fixture.reports().await;
    assert_eq!(reports.len(), 3);
    let mut stored = Vec::new();
    for report in reports {
        for artifact in fixture.artifacts(report.uuid).await {
            stored.push(artifact.path.to_string());
        }
    }
    assert_eq!(stored, ["kept.bin"]);
}

// Fails if a job submitted with `--image` refuses `--artifact`, or its JSON leaves out the paths
// or declares a repeated path more than once.
#[tokio::test(flavor = "multi_thread")]
async fn a_submitted_job_declares_its_artifacts() {
    let fixture = fixture("declares").await;
    let image = fixture.image();
    let output = fixture
        .run(
            &fixture.server.url,
            &[
                "--image",
                &image,
                "--artifact",
                "out/latency.hlog",
                "--artifact",
                "/tmp/b.bin",
                "--artifact",
                "out/latency.hlog",
                "--dry-run",
            ],
        )
        .await;
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json = stdout
        .split_once('{')
        .map(|(_, rest)| format!("{{{rest}"))
        .expect("No report in the output");
    let report: serde_json::Value = serde_json::from_str(&json).expect("Failed to parse");
    assert_eq!(
        report["job"]["artifact_paths"],
        serde_json::json!(["out/latency.hlog", "/tmp/b.bin"])
    );
}

// Fails if a job attached with `--job` takes `--artifact`, which it declared when it was
// submitted, or refuses it without saying why.
#[tokio::test]
async fn an_attached_job_refuses_artifacts() {
    let dir = tempfile::tempdir().expect("Failed to make a directory");
    let mut command = Command::new(BIN);
    command
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .envs([crate::ROOT_CERTS])
        .args([
            "run",
            "--host",
            "http://localhost:1",
            "--project",
            "project",
            "--job",
            "8d2b6c4e-5f3a-4b1c-9e7d-0a1b2c3d4e5f",
            "--artifact",
            "a.bin",
            "--attempts",
            "1",
        ]);
    let output = tokio::time::timeout(WAIT, command.output())
        .await
        .expect("The CLI never finished")
        .expect("The CLI failed to run");
    assert_failure(&output);
    assert!(all(&output).contains(ATTACH_REFUSED), "{}", all(&output));
}

// Fails if a remote job's failed upload is not named with its iteration and why, does not fail
// the command, or fails it under `--allow-failure`, or if its stored artifact is not listed.
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_jobs_failed_upload_fails_the_command_unless_allow_failure() {
    let fixture = fixture("remote").await;
    let spec = fixture.spec();
    let image = fixture.image();
    for allow_failure in [false, true] {
        let mut args = vec![
            "--image",
            image.as_str(),
            "--spec",
            spec.as_str(),
            "--iter",
            "2",
            "--artifact",
            "a.bin",
            "--job-poll-interval",
            "1",
        ];
        if allow_failure {
            args.push("--allow-failure");
        }
        let child = fixture
            .command(&fixture.server.url, &args)
            .spawn()
            .expect("The CLI failed to start");
        let job = fixture.pending_job().await;
        fixture.process(&job).await;
        let output = tokio::time::timeout(WAIT, child.wait_with_output())
            .await
            .expect("The CLI never finished")
            .expect("The CLI failed to run");

        let text = all(&output);
        assert!(
            text.contains("Failed to store artifact a.bin of iteration 2: over the limit"),
            "{text}"
        );
        assert!(text.contains("a.bin (6 bytes, iteration 1)"), "{text}");
        if allow_failure {
            assert_success(&output);
        } else {
            assert_failure(&output);
        }
    }
}

// Fails if a server that ignores `artifact_paths`, as one older than remote artifacts does, passes
// in silence: each declared file of each iteration it neither stored nor named must fail the
// command, unless `--allow-failure`.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_servers_silence_fails_the_command_unless_allow_failure() {
    let fixture = fixture("older").await;
    let spec = fixture.spec();
    let image = fixture.image();
    for allow_failure in [false, true] {
        let mut args = vec![
            "--image",
            image.as_str(),
            "--spec",
            spec.as_str(),
            "--iter",
            "2",
            "--artifact",
            "a.bin",
            "--job-poll-interval",
            "1",
        ];
        if allow_failure {
            args.push("--allow-failure");
        }
        let child = fixture
            .command(&fixture.server.url, &args)
            .spawn()
            .expect("The CLI failed to start");
        let job = fixture.pending_job().await;
        fixture.process_with(&job, None).await;
        let output = tokio::time::timeout(WAIT, child.wait_with_output())
            .await
            .expect("The CLI never finished")
            .expect("The CLI failed to run");

        let text = all(&output);
        assert!(
            text.contains(
                "Failed to store artifact a.bin of iteration 2: The server neither stored"
            ),
            "{text}"
        );
        if allow_failure {
            assert_success(&output);
        } else {
            assert_failure(&output);
        }
    }
}

// Fails if a file the job stored, which its output also lists as failed, as a runner whose finish
// the completion overtook lists it, fails the command: the stored file wins.
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_file_wins_over_its_listed_failure() {
    let fixture = fixture("stored-wins").await;
    let spec = fixture.spec();
    let image = fixture.image();
    let child = fixture
        .command(
            &fixture.server.url,
            &[
                "--image",
                &image,
                "--spec",
                &spec,
                "--artifact",
                "a.bin",
                "--job-poll-interval",
                "1",
            ],
        )
        .spawn()
        .expect("The CLI failed to start");
    let job = fixture.pending_job().await;
    fixture
        .end_job(
            &job,
            vec![Some(vec![JsonFailedArtifact {
                path: "a.bin".parse().expect("Path"),
                error: "The execution's time ran out before the file was stored".to_owned(),
                reason: None,
            }])],
        )
        .await;
    let output = tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .expect("The CLI never finished")
        .expect("The CLI failed to run");

    let text = all(&output);
    assert!(!text.contains("Failed to store artifact"), "{text}");
    assert!(text.contains("a.bin (6 bytes)"), "{text}");
    assert_success(&output);
}

// Fails if a job attached with `--job` passes over a failed upload.
#[tokio::test(flavor = "multi_thread")]
async fn an_attached_jobs_failed_upload_fails_the_command() {
    let fixture = fixture("attached").await;
    let spec = fixture.spec();
    let image = fixture.image();
    let child = fixture
        .command(
            &fixture.server.url,
            &[
                "--image",
                &image,
                "--spec",
                &spec,
                "--artifact",
                "a.bin",
                "--detach",
            ],
        )
        .spawn()
        .expect("The CLI failed to start");
    let job = fixture.pending_job().await;
    let output = tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .expect("The CLI never finished")
        .expect("The CLI failed to run");
    assert_success(&output);
    fixture.process(&job).await;

    let output = fixture.attach(job.uuid).await;
    assert_failure(&output);
    let text = all(&output);
    assert!(
        text.contains("Failed to store artifact a.bin of iteration 2: over the limit"),
        "{text}"
    );
}

// Fails if a local run of an unclaimed project fails over its artifacts, one of them a file its
// benchmark never wrote, stores no report, or does not say that they were skipped and how to claim
// the project, or if the run that claims the project stores no artifact.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_run_skips_its_artifacts_unless_its_project_is_claimed() {
    let fixture = unclaimed_fixture("local-unclaimed").await;
    fixture.write("a.bin", b"bytes");
    let output = fixture
        .anonymous_run(&["--artifact", "a.bin", "--artifact", "missing.bin", BMF])
        .await;
    assert_success(&output);
    fixture.assert_skipped(&output).await;
    let report = fixture.only_report().await;
    assert_eq!(fixture.artifacts(report).await, []);

    let output = fixture
        .run(&fixture.server.url, &["--artifact", "a.bin", BMF])
        .await;
    assert_success(&output);
    let text = all(&output);
    assert!(text.contains("a.bin (5 bytes)"), "{text}");
    assert!(!text.contains("is not claimed"), "{text}");
}

// Fails if a remote job submitted to an unclaimed project fails the command over its artifacts, or
// does not say that they were skipped and how to claim the project, also if an older server had
// its runner try the upload, or if the project is claimed while the job runs. A project key reads
// the job's output, which lists what its runner failed to store.
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_job_skips_its_artifacts_if_its_project_was_unclaimed_at_submission() {
    let fixture = unclaimed_fixture("remote-unclaimed").await;
    let key = fixture
        .server
        .create_project_key(&fixture.user, &fixture.project, "ci")
        .await;
    let args = ["--key", key.key.as_ref(), "--job-poll-interval", "1"];
    let (child, job) = fixture.anonymous_job(&fixture.server.url, &args).await;
    let refused = JsonFailedArtifact {
        path: "a.bin".parse().expect("Path"),
        error: "refused".to_owned(),
        reason: None,
    };
    fixture
        .store_output(&job, vec![None, Some(vec![refused])])
        .await;
    let output = finish(child).await;
    assert_success(&output);
    fixture.assert_skipped(&output).await;

    let (child, job) = fixture.anonymous_job(&fixture.server.url, &args).await;
    fixture.claim().await;
    fixture.store_output(&job, vec![None, None]).await;
    let output = finish(child).await;
    assert_success(&output);
    fixture.assert_skipped(&output).await;
}

// Fails if a remote run does not wait for its job, or does not say that its artifacts were skipped,
// since the console's URL, which the link to claim the project needs, could not be read.
#[tokio::test(flavor = "multi_thread")]
async fn a_skip_without_the_consoles_url_goes_on_without_the_link() {
    let fixture = unclaimed_fixture("no-console").await;
    let proxy = DroppingProxy::start(&fixture.server.url, "/v0/server/config/console ", 0).await;
    let (child, job) = fixture
        .anonymous_job(&proxy.url, &["--job-poll-interval", "1", "--attempts", "1"])
        .await;
    fixture.store_output(&job, vec![None, None]).await;
    let output = finish(child).await;
    assert!(proxy.dropped(), "the console's URL was read");
    assert_success(&output);
    let text = all(&output);
    assert!(
        text.contains(&format!(
            "Skipping artifacts: Project ({}) is not claimed, so it cannot store artifacts. Claim the project to store them.",
            fixture.project.slug
        )),
        "{text}"
    );
}

// Fails if a detached run of an unclaimed project does not say that its artifacts were skipped,
// also under `--quiet`.
#[tokio::test(flavor = "multi_thread")]
async fn a_detached_run_says_its_artifacts_were_skipped() {
    let fixture = unclaimed_fixture("detached-unclaimed").await;
    let (child, _job) = fixture
        .anonymous_job(&fixture.server.url, &["--detach", "--quiet"])
        .await;
    let output = finish(child).await;
    assert_success(&output);
    fixture.assert_skipped(&output).await;
}

// Fails if a missing profile, or a stored one whose command failed, fails a run that waits for its
// job or one that attaches to it, goes unsaid, or is said more than once, if anything is said of a
// profile whose command ended with 0, or if one that is stored is listed as an iteration's file.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_profile_lacks_is_said_once_and_never_fails_the_command() {
    let fixture = fixture("profile").await;
    let spec = fixture.spec();
    let image = fixture.image();
    let missing = JsonMissingProfile {
        reason: MissingProfileReason::ExecutionFailed,
        error: Some("exited with 1".to_owned()),
    };
    for (missing, exit_code, expected) in [
        (
            Some(missing),
            None,
            Some("No profile: the run that takes it failed: exited with 1"),
        ),
        (None, None, None),
        (
            None,
            Some(3),
            Some("The command failed while it was profiled: exit code 3"),
        ),
        (
            None,
            Some(139),
            Some("The command failed while it was profiled: exit code 139 (signal 11)"),
        ),
    ] {
        let is_stored = missing.is_none();
        let waiting = fixture
            .command(
                &fixture.server.url,
                &[
                    "--image",
                    &image,
                    "--spec",
                    &spec,
                    "--job-poll-interval",
                    "1",
                ],
            )
            .spawn()
            .expect("The CLI failed to start");
        let job = fixture.pending_job().await;
        if is_stored {
            fixture.take_profile(&job).await;
        }
        fixture
            .end_job_with(&job, vec![None], missing, exit_code)
            .await;

        for output in [finish(waiting).await, fixture.attach(job.uuid).await] {
            assert_success(&output);
            let text = all(&output);
            let said: Vec<_> = text
                .lines()
                .filter(|line| line.starts_with("No profile") || line.contains("failed while"))
                .collect();
            assert_eq!(said, Vec::from_iter(expected), "{text}");
            assert_eq!(
                text.contains("profile.pprof (7 bytes, the job's profile)"),
                is_stored,
                "{text}"
            );
        }
    }
}

// Fails if an iteration with no counts fails a run that waits for its job or one that attaches to it,
// goes unsaid, whether or not the job has a profile or the run is `--quiet`, or is said more than once
// or on stdout, or if anything is said of the counts of a job that asked for none, or of one that no
// sandbox can count.
#[tokio::test(flavor = "multi_thread")]
async fn missing_counts_are_said_once_and_never_fail_the_command() {
    const SAID: &str = "No instruction count for 1 of 2 iterations with results: the runner may not \
        have measured an empty sandbox of this size yet, so run it again. A runner that you manage may \
        have no CPU counters.";
    let fixture = fixture("counts").await;
    let sandboxed = fixture.spec();
    let unsandboxed = fixture.spec_in(None);
    let failed = Some(MissingProfileReason::ExecutionFailed);
    for (spec, profile, is_stored, missing, waiting, attached) in [
        (&sandboxed, true, true, None, Some(SAID), Some(SAID)),
        (&sandboxed, true, false, failed, Some(SAID), Some(SAID)),
        // Only the run that submitted the job knows what it asked for, if the server says nothing.
        (&sandboxed, true, false, None, Some(SAID), None),
        (&sandboxed, false, false, None, None, None),
        (&unsandboxed, true, false, failed, None, None),
    ] {
        let outputs = fixture
            .half_counted_job(&fixture.user.token, spec, profile, is_stored, missing)
            .await;
        for (output, expected) in outputs.iter().zip([waiting, attached]) {
            assert_success(output);
            let text = all(output);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let said: Vec<_> = stderr
                .lines()
                .filter(|line| line.contains("instruction count"))
                .collect();
            assert_eq!(said, Vec::from_iter(expected), "{text}");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(!stdout.contains("instruction count"), "{text}");
        }
    }
}

// Fails if anything is said of the counts of a job whose unclaimed project skips the profile, whether
// or not the server says so too. A run with a user's key would claim the project.
#[tokio::test(flavor = "multi_thread")]
async fn an_unclaimed_projects_missing_counts_go_unsaid() {
    let fixture = unclaimed_fixture("counts-unclaimed").await;
    let key = fixture
        .server
        .create_project_key(&fixture.user, &fixture.project, "ci")
        .await;
    let spec = fixture.spec();
    for missing in [Some(MissingProfileReason::Unclaimed), None] {
        for output in fixture
            .half_counted_job(key.key.as_ref(), &spec, true, false, missing)
            .await
        {
            assert_success(&output);
            let text = all(&output);
            assert!(!text.contains("instruction count"), "{text}");
        }
    }
}

/// A proxy to the API that drops the connection of the first request that holds `request`,
/// `cut_after` bytes into it.
struct DroppingProxy {
    url: String,
    dropped: watch::Receiver<bool>,
    _tasks: tokio::task::JoinSet<()>,
}

impl DroppingProxy {
    async fn start(upstream: &str, request: &'static str, cut_after: usize) -> Self {
        let upstream = upstream.trim_start_matches("http://").to_owned();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Failed to bind");
        let url = format!("http://{}", listener.local_addr().expect("No address"));
        let (sender, dropped) = watch::channel(false);
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((client, _)) = listener.accept().await {
                let upstream = upstream.clone();
                let sender = sender.clone();
                connections.spawn(async move {
                    let server = TcpStream::connect(&upstream)
                        .await
                        .expect("Failed to connect");
                    relay(client, server, sender, request, cut_after).await;
                });
            }
        });
        Self {
            url,
            dropped,
            _tasks: tasks,
        }
    }

    fn dropped(&self) -> bool {
        *self.dropped.borrow()
    }
}

/// Relays both ways, and once, at the first `request`, stops `cut_after` bytes on and drops both
/// sides.
async fn relay(
    client: TcpStream,
    server: TcpStream,
    dropped: watch::Sender<bool>,
    request: &str,
    cut_after: usize,
) {
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = server.into_split();
    let mut back = tokio::task::JoinSet::new();
    back.spawn(async move {
        let _copied = tokio::io::copy(&mut server_read, &mut client_write).await;
    });
    let mut buffer = vec![0; 64 * 1024];
    let mut left: Option<usize> = None;
    while let Ok(read) = client_read.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        let mut chunk = buffer.get(..read).expect("Short read");
        if left.is_none()
            && !*dropped.borrow()
            && chunk
                .windows(request.len())
                .any(|window| window == request.as_bytes())
        {
            left = Some(cut_after);
        }
        if let Some(left) = left.as_mut() {
            if chunk.len() >= *left {
                chunk = chunk.get(..*left).expect("Short chunk");
                let _sent = server_write.write_all(chunk).await;
                dropped.send_replace(true);
                break;
            }
            *left -= chunk.len();
        }
        if server_write.write_all(chunk).await.is_err() {
            break;
        }
    }
    back.abort_all();
}

// Fails if an empty declared file is refused, or is not stored and downloaded as an empty file.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_file_is_stored() {
    let fixture = fixture("empty").await;
    fixture.write("empty.log", b"");
    let output = fixture
        .run(&fixture.server.url, &["--artifact", "empty.log", BMF])
        .await;
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("empty.log (0 bytes)"), "{stdout}");

    let report = fixture.only_report().await;
    let [artifact] = fixture
        .artifacts(report)
        .await
        .try_into()
        .expect("Not 1 artifact");
    assert_eq!(u64::from(artifact.size), 0);
    assert_eq!(artifact.digest.as_ref(), digest(b""));
    assert_eq!(fixture.download(report, &artifact).await, Vec::<u8>::new());
}
