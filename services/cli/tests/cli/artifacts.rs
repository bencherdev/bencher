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
    JobUuid, JsonArtifact, JsonReport, JsonReports, ReportUuid,
    runner::{JsonFailedArtifact, JsonIterationOutput, JsonJobOutput},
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
        let slug: &str = self.project.slug.as_ref();
        let mut command = Command::new(BIN);
        command
            .current_dir(self.dir.path())
            .env_remove("BENCHER_API_KEY")
            .env_remove("BENCHER_API_TOKEN")
            .env_remove("BENCHER_PROJECT")
            .env("HOME", self.dir.path())
            .args([
                "run",
                "--host",
                host,
                "--key",
                &self.user.token,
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
        let spec = bencher_json::SpecUuid::new().to_string();
        diesel::sql_query(
            "INSERT INTO spec (uuid, name, slug, os, architecture, cpu, memory, disk, network, created, modified)
                VALUES (?, ?, ?, 'linux', 'x86_64', 1, 1073741824, 1073741824, 0, 0, 0)",
        )
        .bind::<diesel::sql_types::Text, _>(&spec)
        .bind::<diesel::sql_types::Text, _>(format!("spec-{spec}"))
        .bind::<diesel::sql_types::Text, _>(format!("spec-{spec}"))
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
        let run = |failed: Option<Vec<JsonFailedArtifact>>| JsonIterationOutput {
            exit_code: 0,
            stdout: Some("{\"bench\": {\"latency\": {\"value\": 1.0}}}".to_owned()),
            stderr: None,
            output: None,
            failed_artifacts: failed,
        };
        let output = JsonJobOutput {
            results: failed.into_iter().map(run).collect(),
            error: None,
        };
        self.server
            .context()
            .oci_storage()
            .job_output()
            .put(self.project.uuid, job.uuid, &output)
            .await
            .expect("Failed to store the job's output");
        diesel::sql_query("UPDATE job SET status = 4 WHERE uuid = ?")
            .bind::<diesel::sql_types::Text, _>(job.uuid.to_string())
            .execute(&mut self.db_writer())
            .expect("Failed to end the job");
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

    let proxy = DroppingProxy::start(&fixture.server.url).await;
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

/// A proxy to the API that drops the connection part way through the first chunk upload.
struct DroppingProxy {
    url: String,
    dropped: watch::Receiver<bool>,
    _tasks: tokio::task::JoinSet<()>,
}

impl DroppingProxy {
    async fn start(upstream: &str) -> Self {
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
                    relay(client, server, sender).await;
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

/// Relays both ways, and once, at the first `PATCH`, stops part way through its body and drops
/// both sides.
async fn relay(client: TcpStream, server: TcpStream, dropped: watch::Sender<bool>) {
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = server.into_split();
    let mut back = tokio::task::JoinSet::new();
    back.spawn(async move {
        let _copied = tokio::io::copy(&mut server_read, &mut client_write).await;
    });
    let mut buffer = vec![0; 64 * 1024];
    let mut cut_after: Option<usize> = None;
    while let Ok(read) = client_read.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        let mut chunk = buffer.get(..read).expect("Short read");
        if cut_after.is_none()
            && !*dropped.borrow()
            && chunk.windows(6).any(|window| window == b"PATCH ")
        {
            cut_after = Some(1024 * 1024);
        }
        if let Some(left) = cut_after.as_mut() {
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
