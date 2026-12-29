//! A remote job's artifacts: each execution's message carries a token that may upload only that
//! execution's declared artifacts, to its job's report, under its iteration, until its timeout and
//! the grace period end.

use std::cell::Cell;
use std::time::{Duration, Instant};

use api_runners::{RunnerMessage, ServerMessage};
use bencher_api_tests::{
    TestClock, TestProject, TestServer, TestServerOptions, TestUser, helpers::set_visibility,
};
use bencher_json::{
    ArtifactUuid, DateTime, JobStatus, JobUuid, JsonArtifact, JsonArtifactUpload, JsonClaimedJob,
    JsonJob, JsonReport, PollTimeout, Priority, ReportUuid, Sha256, SpecUuid, Timeout,
    project::Visibility,
    runner::{JsonFailedArtifact, JsonIterationOutput, JsonReady, JsonRunnerMetadata},
};
use bencher_schema::{
    context::{ArtifactLimit, ArtifactLimits},
    schema,
};
use diesel::{
    ExpressionMethods as _, NullableExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
};
use http::StatusCode;

use super::common::{
    ReleaseHost, WsStream, associate_runner_spec, connect_channel_ws, create_runner,
    create_sibling_report, create_test_report, get_organization_id_from_project_id, get_project_id,
    get_runner_id, insert_test_spec, recv_server_msg, runner_metadata, send_runner_msg,
};

/// The timeout of every test job, in seconds.
const TIMEOUT: i64 = 3600;
/// Small enough that 2 executions of 6 bytes each pass it only together.
const LIMITS: ArtifactLimits = ArtifactLimits {
    free: ArtifactLimit {
        per_run: 10,
        total: 1000,
    },
    pro: ArtifactLimit {
        per_run: 10,
        total: 1000,
    },
};

struct Lab {
    server: TestServer,
    clock: TestClock,
    user: TestUser,
    project: TestProject,
    spec_id: i32,
    /// The project's first report, which each later one is made beside.
    first_report: Cell<Option<i32>>,
}

struct Runner {
    ws: WsStream,
}

/// A job of the lab's project that declares artifacts, and its report.
struct Job {
    uuid: JobUuid,
    report: ReportUuid,
}

fn options(clock: &TestClock, artifact_limits: Option<ArtifactLimits>) -> TestServerOptions {
    TestServerOptions {
        clock: Some(clock.clock()),
        heartbeat_timeout: Some(Duration::from_hours(2)),
        artifact_limits,
        ..TestServerOptions::default()
    }
}

/// A claimed organization with one project, and a runner of the spec its jobs run on.
async fn lab(label: &str, artifact_limits: Option<ArtifactLimits>) -> (Lab, Runner) {
    let clock = TestClock::new(DateTime::now());
    let server = TestServer::new_with_options(options(&clock, artifact_limits)).await;
    let user = server
        .signup(
            "Artifacts",
            &format!("runner-artifacts-{label}@example.com"),
        )
        .await;
    let org = server
        .create_org(&user, &format!("Runner Artifacts {label}"))
        .await;
    let project = server
        .create_project(&user, &org, &format!("Runner Artifacts {label}"))
        .await;
    let (_, spec_id) = insert_test_spec(&server);
    let runner_key = create_runner(&server, &user.token, &format!("Runner {label}")).await;
    associate_runner_spec(&server, get_runner_id(&server, runner_key.uuid), spec_id);
    let ws = connect_channel_ws(&server, runner_key.uuid, runner_key.key.as_ref()).await;
    (
        Lab {
            server,
            clock,
            user,
            project,
            spec_id,
            first_report: Cell::new(None),
        },
        Runner { ws },
    )
}

impl Lab {
    /// A new report of the project with a pending job of `iter` iterations that declares `paths`.
    fn job(&self, paths: &[&str], iter: u32) -> Job {
        self.job_allowing_failure(paths, iter, false)
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn job_allowing_failure(&self, paths: &[&str], iter: u32, allow_failure: bool) -> Job {
        let project_id = get_project_id(&self.server, self.project.slug.as_ref());
        let report_id = if let Some(first) = self.first_report.get() {
            create_sibling_report(&self.server, first)
        } else {
            let first = create_test_report(&self.server, project_id);
            self.first_report.set(Some(first));
            first
        };
        let organization_id = get_organization_id_from_project_id(&self.server, project_id);
        let mut conn = self.server.db_conn();
        let now = self.clock.now();
        let uuid = JobUuid::new();
        let config = serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": self.project.uuid,
            "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            "timeout": TIMEOUT,
            "iter": iter,
            "artifact_paths": paths,
            "allow_failure": allow_failure,
        });
        diesel::insert_into(schema::job::table)
            .values((
                schema::job::uuid.eq(&uuid),
                schema::job::report_id.eq(report_id),
                schema::job::project_id.eq(project_id),
                schema::job::organization_id.eq(organization_id),
                schema::job::source_ip.eq("127.0.0.1"),
                schema::job::status.eq(JobStatus::Pending),
                schema::job::spec_id.eq(self.spec_id),
                schema::job::config.eq(config.to_string()),
                schema::job::timeout.eq(i32::try_from(TIMEOUT).expect("Timeout")),
                schema::job::priority.eq(Priority::Free),
                schema::job::created.eq(&now),
                schema::job::modified.eq(&now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the job");
        diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
            .set(schema::report::spec_id.eq(Some(self.spec_id)))
            .execute(&mut conn)
            .expect("Failed to set the report's spec");
        let report = schema::report::table
            .filter(schema::report::id.eq(report_id))
            .select(schema::report::uuid)
            .first(&mut conn)
            .expect("Failed to read the report");
        Job { uuid, report }
    }

    fn uploads_url(&self, report: ReportUuid) -> String {
        self.server.api_url(&format!(
            "/v0/projects/{}/reports/{report}/uploads",
            self.project.slug
        ))
    }

    fn upload_url(&self, report: ReportUuid, upload: ArtifactUuid) -> String {
        format!("{}/{upload}", self.uploads_url(report))
    }

    async fn start(
        &self,
        token: &str,
        report: ReportUuid,
        iteration: u32,
        path: &str,
        size: usize,
    ) -> (StatusCode, String) {
        send(
            token,
            self.server
                .client
                .post(self.uploads_url(report))
                .json(&serde_json::json!({ "iteration": iteration, "path": path, "size": size })),
        )
        .await
    }

    async fn patch(
        &self,
        token: &str,
        report: ReportUuid,
        upload: ArtifactUuid,
        offset: usize,
        data: &[u8],
    ) -> (StatusCode, String) {
        send(
            token,
            self.server
                .client
                .patch(self.upload_url(report, upload))
                .query(&[("offset", offset)])
                .header(http::header::CONTENT_TYPE, "application/octet-stream")
                .body(data.to_vec()),
        )
        .await
    }

    async fn finish(
        &self,
        token: &str,
        report: ReportUuid,
        upload: ArtifactUuid,
        data: &[u8],
    ) -> (StatusCode, String) {
        send(
            token,
            self.server
                .client
                .put(self.upload_url(report, upload))
                .json(&serde_json::json!({ "digest": digest(data) })),
        )
        .await
    }

    async fn offset(&self, token: &str, report: ReportUuid, upload: ArtifactUuid) -> u64 {
        let (status, body) = send(
            token,
            self.server.client.get(self.upload_url(report, upload)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        parse::<JsonArtifactUpload>(&body).offset
    }

    /// Upload `data` in one chunk under the execution's token, and return the finish's answer.
    async fn upload(
        &self,
        claimed: &JsonClaimedJob,
        path: &str,
        data: &[u8],
    ) -> (StatusCode, String) {
        let artifacts = claimed_artifacts(claimed);
        let token = artifacts.token.as_ref();
        let (status, body) = self
            .start(
                token,
                artifacts.report,
                artifacts.iteration.0,
                path,
                data.len(),
            )
            .await;
        if status != StatusCode::CREATED {
            return (status, body);
        }
        let upload = parse::<JsonArtifactUpload>(&body).upload;
        let (status, body) = self.patch(token, artifacts.report, upload, 0, data).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        self.finish(token, artifacts.report, upload, data).await
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn download(&self, report: ReportUuid, artifact: ArtifactUuid) -> Vec<u8> {
        let response = self
            .server
            .client
            .get(self.server.api_url(&format!(
                "/v0/projects/{}/reports/{report}/artifacts/{artifact}",
                self.project.slug
            )))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "the download");
        response.bytes().await.expect("Body").to_vec()
    }

    async fn get_job(&self, job: JobUuid) -> JsonJob {
        let (status, body) = send(
            &self.user.token,
            self.server.client.get(
                self.server
                    .api_url(&format!("/v0/projects/{}/jobs/{job}", self.project.slug)),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        parse(&body)
    }

    async fn report(&self, report: ReportUuid) -> JsonReport {
        let (status, body) = send(
            &self.user.token,
            self.server.client.get(self.server.api_url(&format!(
                "/v0/projects/{}/reports/{report}",
                self.project.slug
            ))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        parse(&body)
    }

    /// Each row of the report: its execution's UUID, its iteration, and its path.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn rows(&self, report: ReportUuid) -> Vec<(Option<JobUuid>, i32, String)> {
        schema::artifact::table
            .inner_join(schema::report::table)
            .left_join(schema::job_execution::table)
            .filter(schema::report::uuid.eq(report))
            .order((schema::artifact::iteration, schema::artifact::path))
            .select((
                schema::job_execution::uuid.nullable(),
                schema::artifact::iteration,
                schema::artifact::path,
            ))
            .load(&mut self.server.db_conn())
            .expect("Failed to read the rows")
    }
}

impl Runner {
    /// Send `Ready` as a runner of `metadata`, and return the server's answer.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn ready(&mut self, metadata: JsonRunnerMetadata) -> ServerMessage {
        let ready = RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(1).expect("Invalid poll timeout")),
            Some(metadata),
        ));
        send_runner_msg(&mut self.ws, &ready).await;
        recv_server_msg(&mut self.ws).await
    }

    #[expect(clippy::panic, reason = "test helper")]
    async fn claim(&mut self) -> JsonClaimedJob {
        match self.ready(runner_metadata()).await {
            ServerMessage::Job(job) => *job,
            other @ (ServerMessage::Ack { .. }
            | ServerMessage::NoJob
            | ServerMessage::Cancel
            | ServerMessage::Update { .. }) => panic!("Expected a job, got: {other:?}"),
        }
    }

    async fn send(&mut self, msg: RunnerMessage) {
        send_runner_msg(&mut self.ws, &msg).await;
        let ack = recv_server_msg(&mut self.ws).await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    }

    async fn running(&mut self) {
        self.send(RunnerMessage::Running).await;
    }

    /// Claim the next job, and end it with 1 clean run.
    async fn run(&mut self) -> JsonClaimedJob {
        let claimed = self.claim().await;
        self.running().await;
        self.complete(claimed.uuid, None).await;
        claimed
    }

    /// Complete the execution with 1 clean run, which lists `failed` artifacts.
    async fn complete(&mut self, execution: JobUuid, failed: Option<Vec<JsonFailedArtifact>>) {
        self.complete_with(execution, 0, failed).await;
    }

    /// Complete the execution with 1 run that exited with `exit_code`, which a runner reports
    /// as completed under `allow_failure`, and which lists `failed` artifacts.
    async fn complete_with(
        &mut self,
        execution: JobUuid,
        exit_code: i32,
        failed: Option<Vec<JsonFailedArtifact>>,
    ) {
        self.send(RunnerMessage::Completed {
            job: execution,
            results: vec![JsonIterationOutput {
                exit_code,
                stdout: Some(
                    serde_json::json!({ "bench": { "latency": { "value": 1.0 } } }).to_string(),
                ),
                stderr: None,
                output: None,
                failed_artifacts: failed,
                counters: None,
            }],
        })
        .await;
    }
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn send(token: &str, request: reqwest::RequestBuilder) -> (StatusCode, String) {
    let response = request
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed");
    let status = response.status();
    (status, response.text().await.expect("Failed to read"))
}

#[expect(clippy::expect_used, reason = "test helper")]
fn parse<T: serde::de::DeserializeOwned>(body: &str) -> T {
    serde_json::from_str(body).expect("Failed to parse")
}

fn digest(data: &[u8]) -> String {
    format!("sha256:{}", Sha256::compute(data))
}

#[expect(clippy::expect_used, reason = "test helper")]
fn claimed_artifacts(claimed: &JsonClaimedJob) -> &bencher_json::JsonClaimedArtifacts {
    claimed
        .artifacts
        .as_ref()
        .expect("A job that declares artifacts sends a token")
}

// Fails if an execution's upload is refused, its row lacks the execution or its iteration, the
// next execution's token uploads under the first's iteration, or the download differs.
#[tokio::test(flavor = "multi_thread")]
async fn each_execution_stores_its_declared_artifacts_with_its_id_and_iteration() {
    let (lab, mut runner) = lab("rows", None).await;
    let job = lab.job(&["out/a.bin", "b.hlog"], 2);

    let mut uploaded = Vec::new();
    for iteration in 0..2u8 {
        let claimed = runner.claim().await;
        assert_eq!(claimed_artifacts(&claimed).report, job.report);
        assert_eq!(
            claimed_artifacts(&claimed).iteration.0,
            u32::from(iteration)
        );
        runner.running().await;
        for (path, data) in [
            ("out/a.bin", [b'a', iteration]),
            ("b.hlog", [b'b', iteration]),
        ] {
            let (status, body) = lab.upload(&claimed, path, &data).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            uploaded.push((parse::<JsonArtifact>(&body), data));
        }
        runner.complete(claimed.uuid, None).await;
        let executions = lab.rows(job.report);
        assert!(
            executions
                .iter()
                .filter(|(_, row_iteration, _)| *row_iteration == i32::from(iteration))
                .all(|(execution, _, _)| *execution == Some(claimed.uuid)),
            "{executions:?}"
        );
    }

    let rows = lab.rows(job.report);
    assert_eq!(
        rows.iter()
            .map(|(_, iteration, path)| (*iteration, path.as_str()))
            .collect::<Vec<_>>(),
        [
            (0, "b.hlog"),
            (0, "out/a.bin"),
            (1, "b.hlog"),
            (1, "out/a.bin")
        ]
    );
    for (artifact, data) in uploaded {
        assert_eq!(lab.download(job.report, artifact.uuid).await, data);
    }
    assert_eq!(
        lab.report(job.report).await.artifacts.map(|a| a.len()),
        Some(4)
    );
}

// Fails if a job of an unclaimed project, also one submitted with a project key, sends its runner
// the paths it declared or a token to upload them, if the project key's job gets a claimed
// project's timeout, or if the run that claims the project, or a project key's run after it, sends
// neither the paths nor the token.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_sends_its_artifact_paths_only_if_its_run_is_claimed() {
    let (lab, mut runner) = lab("unclaimed", None).await;
    let slug = "runner-artifacts-on-the-fly";
    let spec: SpecUuid = schema::spec::table
        .filter(schema::spec::id.eq(lab.spec_id))
        .select(schema::spec::uuid)
        .first(&mut lab.server.db_conn())
        .expect("Failed to read the spec");
    let run = || {
        lab.server
            .client
            .post(lab.server.api_url("/v0/run"))
            .json(&serde_json::json!({
                "project": slug,
                "branch": "main",
                "testbed": "localhost",
                "start_time": lab.clock.now(),
                "end_time": lab.clock.now(),
                "results": [],
                "context": { "bencher.dev/v0/repo/name": slug },
                "job": {
                    "image": format!("localhost/{slug}@sha256:{}", "a".repeat(64)),
                    "spec": spec,
                    "artifact_paths": ["a.bin"],
                },
            }))
    };

    let response = run().send().await.expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let report: JsonReport = response.json().await.expect("Failed to parse");
    assert_eq!(report.project.claimed, None);
    let unclaimed = runner.run().await;
    assert_eq!(unclaimed.config.artifact_paths, None);
    assert!(unclaimed.artifacts.is_none(), "{:?}", unclaimed.artifacts);

    let project = TestProject {
        uuid: report.project.uuid,
        name: report.project.name,
        slug: report.project.slug,
    };
    let key = lab
        .server
        .create_project_key(&lab.user, &project, "ci")
        .await;
    let (status, body) = send(key.key.as_ref(), run()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = parse(&body);
    assert_eq!(report.project.claimed, None);
    let unclaimed = runner.run().await;
    assert_eq!(unclaimed.config.artifact_paths, None);
    assert!(unclaimed.artifacts.is_none(), "{:?}", unclaimed.artifacts);
    assert_eq!(unclaimed.config.timeout, Timeout::UNCLAIMED_MAX);

    for token in [lab.user.token.as_str(), key.key.as_ref()] {
        let (status, body) = send(token, run()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let report: JsonReport = parse(&body);
        assert!(report.project.claimed.is_some(), "{body}");
        let claimed = runner.run().await;
        assert_eq!(
            claimed.config.artifact_paths,
            Some(vec!["a.bin".parse().expect("Path")])
        );
        assert_eq!(claimed_artifacts(&claimed).report, report.uuid);
    }
}

// Fails if a token uploads to another job's report, under another iteration, a path its job did
// not declare, after its time runs out, or anywhere but the upload routes.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_refused_outside_its_execution() {
    let (lab, mut runner) = lab("refusals", None).await;
    let job = lab.job(&["a.bin"], 2);
    let other = lab.job(&["a.bin"], 1);
    let claimed = runner.claim().await;
    assert_eq!(claimed_artifacts(&claimed).report, job.report);
    runner.running().await;
    let token = claimed_artifacts(&claimed).token.as_ref().to_owned();

    let (status, body) = lab.start(&token, other.report, 0, "a.bin", 1).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "another job's report: {body}"
    );
    let (status, body) = lab.start(&token, job.report, 1, "a.bin", 1).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "another iteration: {body}");
    let (status, body) = lab.start(&token, job.report, 0, "b.bin", 1).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an undeclared path: {body}");

    // A user's upload under the same report holds another path, so the token cannot touch it.
    let (status, body) = lab
        .start(&lab.user.token, job.report, 0, "user.bin", 1)
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let user_upload = parse::<JsonArtifactUpload>(&body).upload;
    let (status, body) = lab.patch(&token, job.report, user_upload, 0, b"u").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a session it did not start: {body}"
    );

    // Anywhere but the upload routes, the token is no credential.
    let (status, body) = send(
        &token,
        lab.server.client.get(lab.server.api_url(&format!(
            "/v0/projects/{}/reports/{}",
            lab.project.slug, job.report
        ))),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the report: {body}");

    let (status, body) = lab.start(&token, job.report, 0, "a.bin", 1).await;
    assert_eq!(status, StatusCode::CREATED, "its own: {body}");
    let grace = i64::try_from(lab.server.context().job_timeout_grace_period.as_secs())
        .expect("Grace period");
    lab.clock.advance(TIMEOUT + grace - 2);
    let (status, body) = lab.start(&token, job.report, 0, "a.bin", 1).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "just before it expires: {body}"
    );
    lab.clock.advance(3);
    let (status, body) = lab.start(&token, job.report, 0, "a.bin", 1).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "after it expires: {body}");
    assert_eq!(lab.rows(job.report), Vec::new(), "no row was written");
}

// Fails if a token tells a private project that is not its job's from one that does not exist.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_finds_no_private_project_but_its_own() {
    let (lab, mut runner) = lab("strangers", None).await;
    let job = lab.job(&["a.bin"], 1);
    let claimed = runner.claim().await;
    runner.running().await;
    let token = claimed_artifacts(&claimed).token.as_ref();
    let org = lab.server.create_org(&lab.user, "Stranger Org").await;
    let stranger = lab
        .server
        .create_project(&lab.user, &org, "Stranger Project")
        .await;
    let start = async |project: &str| {
        let url = format!("/v0/projects/{project}/reports/{}/uploads", job.report);
        let request = lab.server.client.post(lab.server.api_url(&url));
        let new = serde_json::json!({ "iteration": 0, "path": "a.bin", "size": 1 });
        let (status, body) = send(token, request.json(&new)).await;
        let mut body = parse::<serde_json::Value>(&body.replace(project, "project"));
        body["request_id"].take();
        (status, body)
    };
    let slug: &str = stranger.slug.as_ref();

    let (status, body) = start(slug).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a public project: {body}");

    set_visibility(&lab.server, &stranger, Visibility::Private);
    let missing = start("missing-project").await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND, "{}", missing.1);
    assert_eq!(start(slug).await, missing);
}

// Fails if the token outlives its execution's end.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_refused_once_its_execution_has_its_result() {
    let (lab, mut runner) = lab("ended", None).await;
    let job = lab.job(&["a.bin"], 1);
    let claimed = runner.claim().await;
    runner.running().await;
    runner.complete(claimed.uuid, None).await;
    let artifacts = claimed_artifacts(&claimed);

    let (status, body) = lab
        .start(artifacts.token.as_ref(), job.report, 0, "a.bin", 1)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

// Fails if the limit per run counts only one execution, a refused upload fails the job or drops
// its results, or the job's JSON does not show each failed artifact.
#[tokio::test(flavor = "multi_thread")]
async fn the_limit_per_run_counts_every_execution_and_a_failed_upload_keeps_the_results() {
    let (lab, mut runner) = lab("limit", Some(LIMITS)).await;
    let job = lab.job(&["a.bin"], 2);

    let first = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&first, "a.bin", b"first!").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner.complete(first.uuid, None).await;

    let second = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&second, "a.bin", b"second").await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    let failed = JsonFailedArtifact {
        path: "a.bin".parse().expect("Path"),
        error: body,
        reason: None,
    };
    runner
        .complete(second.uuid, Some(vec![failed.clone()]))
        .await;

    let json_job = lab.get_job(job.uuid).await;
    assert_eq!(json_job.status, JobStatus::Processed);
    let results = json_job
        .output
        .expect("A completed job has its output")
        .results;
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0].failed_artifacts, None);
    assert_eq!(results[1].failed_artifacts, Some(vec![failed]));
    assert_eq!(lab.rows(job.report).len(), 1);
}

// Fails if an iteration that failed under `allow_failure`, which holds its place as a gap, loses
// the artifacts its runner could not store.
#[tokio::test(flavor = "multi_thread")]
async fn a_gap_keeps_its_failed_artifacts() {
    let (lab, mut runner) = lab("gap", None).await;
    let job = lab.job_allowing_failure(&["a.bin"], 2, true);
    let failed = JsonFailedArtifact {
        path: "a.bin".parse().expect("Path"),
        error: "The guest left no copy of the file".to_owned(),
        reason: None,
    };

    let first = runner.claim().await;
    runner.running().await;
    runner
        .complete_with(first.uuid, 1, Some(vec![failed.clone()]))
        .await;
    let second = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&second, "a.bin", b"second").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner.complete(second.uuid, None).await;

    let results = lab
        .get_job(job.uuid)
        .await
        .output
        .expect("A processed job has its output")
        .results;
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0].failed_artifacts, Some(vec![failed]));
    assert_eq!(results[1].failed_artifacts, None);
}

// Fails if an execution with no run, which under `allow_failure` holds its place as a gap, leaves
// its declared artifacts unnamed.
#[tokio::test(flavor = "multi_thread")]
async fn an_execution_with_no_run_names_its_artifacts_in_its_gap() {
    let (lab, mut runner) = lab("no-run", None).await;
    let job = lab.job_allowing_failure(&["a.bin"], 2, true);

    let first = runner.claim().await;
    runner.running().await;
    runner
        .send(RunnerMessage::Completed {
            job: first.uuid,
            results: Vec::new(),
        })
        .await;
    let second = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&second, "a.bin", b"second").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner.complete(second.uuid, None).await;

    let results = lab
        .get_job(job.uuid)
        .await
        .output
        .expect("A processed job has its output")
        .results;
    assert_eq!(results.len(), 2, "{results:?}");
    let failed: Vec<String> = results[0]
        .failed_artifacts
        .iter()
        .flatten()
        .map(|failed| failed.path.to_string())
        .collect();
    assert_eq!(failed, ["a.bin"]);
    assert_eq!(results[1].failed_artifacts, None);
}

// Fails if the job's JSON keeps a failure its runner listed for a path the job never declared, for
// a file it stored, more than once for 1 path, or with a reason of any length.
#[tokio::test(flavor = "multi_thread")]
async fn a_runners_failure_list_keeps_each_declared_unstored_path_once() {
    let (lab, mut runner) = lab("list", None).await;
    let job = lab.job(&["a.bin", "b.bin"], 1);
    let claimed = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&claimed, "a.bin", b"a").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let failed = |path: &str, error: String| JsonFailedArtifact {
        path: path.parse().expect("Path"),
        error,
        reason: None,
    };
    runner
        .complete(
            claimed.uuid,
            Some(vec![
                failed("a.bin", "stored after all".to_owned()),
                failed("b.bin", "é".repeat(4000)),
                failed("b.bin", "twice".to_owned()),
                failed("c.bin", "never declared".to_owned()),
            ]),
        )
        .await;

    let results = lab
        .get_job(job.uuid)
        .await
        .output
        .expect("A processed job has its output")
        .results;
    let kept: Vec<(String, usize)> = results[0]
        .failed_artifacts
        .iter()
        .flatten()
        .map(|failed| (failed.path.to_string(), failed.error.len()))
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].0, "b.bin");
    assert!(
        (1000..=1024).contains(&kept[0].1),
        "a reason of {} bytes",
        kept[0].1
    );
}

// Fails if a declared artifact that a runner neither uploads nor lists, as a runner older than the
// server never does, goes unnamed in the job's JSON.
#[tokio::test(flavor = "multi_thread")]
async fn an_artifact_the_runner_never_mentions_is_listed_as_failed() {
    let (lab, mut runner) = lab("silent", None).await;
    let job = lab.job(&["a.bin", "b.bin"], 1);
    let claimed = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&claimed, "a.bin", b"a").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner.complete(claimed.uuid, None).await;

    let results = lab
        .get_job(job.uuid)
        .await
        .output
        .expect("A completed job has its output")
        .results;
    let failed: Vec<String> = results[0]
        .failed_artifacts
        .iter()
        .flatten()
        .map(|failed| failed.path.to_string())
        .collect();
    assert_eq!(failed, ["b.bin"]);
}

// Fails if a finish that the completion overtakes leaves its file both stored and listed as
// failed: the stored row wins whenever the job is read.
#[tokio::test(flavor = "multi_thread")]
async fn a_finish_racing_the_completion_is_stored_or_failed_never_both() {
    let (lab, mut runner) = lab("race", None).await;
    let data: Vec<u8> = (0..1024 * 1024u32)
        .map(|i| u8::try_from(i % 251).expect("Byte"))
        .collect();
    let mut stored = 0;
    for delay in [0u64, 0, 2, 5, 10, 20, 50] {
        let job = lab.job(&["a.bin"], 1);
        let claimed = runner.claim().await;
        runner.running().await;
        let artifacts = claimed_artifacts(&claimed);
        let token = artifacts.token.as_ref().to_owned();
        let (status, body) = lab
            .start(&token, artifacts.report, 0, "a.bin", data.len())
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let upload = parse::<JsonArtifactUpload>(&body).upload;
        let (status, body) = lab.patch(&token, artifacts.report, upload, 0, &data).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let execution = claimed.uuid;
        let ((finish, _), ()) =
            tokio::join!(lab.finish(&token, artifacts.report, upload, &data), async {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                runner
                    .complete(
                        execution,
                        Some(vec![JsonFailedArtifact {
                            path: "a.bin".parse().expect("Path"),
                            error: "The execution's time ran out before the file was stored"
                                .to_owned(),
                            reason: None,
                        }]),
                    )
                    .await;
            });
        // A finish that was not answered may still commit.
        if finish != StatusCode::CREATED {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        let results = lab
            .get_job(job.uuid)
            .await
            .output
            .expect("A processed job has its output")
            .results;
        let failed = failed_paths(&results, 0);
        let rows = lab.rows(job.report);
        assert_ne!(
            failed.is_empty(),
            rows.is_empty(),
            "a delay of {delay} ms, a finish of {finish}: failed {failed:?}, rows {rows:?}"
        );
        if !rows.is_empty() {
            stored += 1;
        }
    }
    assert!(stored > 0, "no finish beat the completion");
}

// Fails if a file an execution stored before it ended with no run is listed as failed in its gap.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_stored_before_an_execution_with_no_run_is_not_listed_as_failed() {
    let (lab, mut runner) = lab("stored-gap", None).await;
    let job = lab.job_allowing_failure(&["a.bin", "b.bin"], 1, true);
    let claimed = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&claimed, "a.bin", b"a").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner
        .send(RunnerMessage::Completed {
            job: claimed.uuid,
            results: Vec::new(),
        })
        .await;

    let results = lab
        .get_job(job.uuid)
        .await
        .output
        .expect("A processed job has its output")
        .results;
    assert_eq!(failed_paths(&results, 0), ["b.bin"]);
    assert_eq!(lab.rows(job.report).len(), 1);
}

/// The paths the job's JSON lists as failed for the run at `index`.
fn failed_paths(results: &[JsonIterationOutput], index: usize) -> Vec<String> {
    results
        .get(index)
        .and_then(|run| run.failed_artifacts.as_ref())
        .into_iter()
        .flatten()
        .map(|failed| failed.path.to_string())
        .collect()
}

/// A job of 3 iterations under `allow_failure` whose first execution stored `a.bin` and then
/// ended with no run, a gap, and whose second execution is running.
async fn after_a_gap(lab: &Lab, runner: &mut Runner) -> (Job, JsonClaimedJob) {
    let job = lab.job_allowing_failure(&["a.bin"], 3, true);
    let first = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&first, "a.bin", b"first").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner
        .send(RunnerMessage::Completed {
            job: first.uuid,
            results: Vec::new(),
        })
        .await;
    let second = runner.claim().await;
    runner.running().await;
    (job, second)
}

/// `a.bin` as a runner lists it when it failed to store it.
#[expect(clippy::expect_used, reason = "test helper")]
fn listed_a_bin() -> Vec<JsonFailedArtifact> {
    vec![JsonFailedArtifact {
        path: "a.bin".parse().expect("Path"),
        error: "The execution's time ran out before the file was stored".to_owned(),
        reason: None,
    }]
}

/// Checks that the failed job's output holds the gap in the place of the first iteration, which
/// stored `a.bin`, and lists `a.bin` as failed for the second.
#[expect(clippy::expect_used, reason = "test helper")]
async fn assert_the_gap_keeps_its_place(lab: &Lab, job: &Job) {
    let json = lab.get_job(job.uuid).await;
    assert_eq!(json.status, JobStatus::Failed, "the job failed");
    let results = json.output.expect("A failed job has its output").results;
    assert!(results.len() >= 2, "{results:?}");
    assert_eq!(
        failed_paths(&results, 0),
        Vec::<String>::new(),
        "the gap stored a.bin"
    );
    assert_eq!(
        failed_paths(&results, 1),
        ["a.bin"],
        "the second iteration did not"
    );
}

// Fails if a failed job's output leaves out the place of an iteration with no run, so the read
// matches the next iteration's failure to the gap's stored file and hides it.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_jobs_output_keeps_the_place_of_a_gap() {
    let (lab, mut runner) = lab("failed-gap", None).await;
    let (job, second) = after_a_gap(&lab, &mut runner).await;
    runner.complete(second.uuid, Some(listed_a_bin())).await;
    let third = runner.claim().await;
    runner.running().await;
    runner
        .send(RunnerMessage::Failed {
            job: third.uuid,
            results: Vec::new(),
            error: "The run failed".to_owned(),
            error_code: None,
        })
        .await;

    assert_the_gap_keeps_its_place(&lab, &job).await;
}

// Fails if a job that runs out of time after a gap leaves out the gap's place in its output.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_out_of_time_after_a_gap_keeps_its_place() {
    let (lab, mut runner) = lab("late-gap", None).await;
    let (job, second) = after_a_gap(&lab, &mut runner).await;
    lab.clock.advance(TIMEOUT);
    runner.complete(second.uuid, Some(listed_a_bin())).await;

    assert_the_gap_keeps_its_place(&lab, &job).await;
}

// Fails if a job whose output cannot be read after a gap leaves out the gap's place in its output.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_with_unreadable_output_after_a_gap_keeps_its_place() {
    let (lab, mut runner) = lab("unreadable-gap", None).await;
    let (job, second) = after_a_gap(&lab, &mut runner).await;
    runner
        .send(RunnerMessage::Completed {
            job: second.uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: Some("not a benchmark result".to_owned()),
                stderr: None,
                output: None,
                failed_artifacts: Some(listed_a_bin()),
                counters: None,
            }],
        })
        .await;

    assert_the_gap_keeps_its_place(&lab, &job).await;
}

// Fails if a file another job stored drops a failure of this job for the same path and iteration.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_of_another_job_never_drops_a_failure() {
    let (lab, mut runner) = lab("other-job", None).await;
    let first = lab.job(&["a.bin"], 1);
    let claimed = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&claimed, "a.bin", b"first").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner.complete(claimed.uuid, None).await;
    let second = lab.job(&["a.bin"], 1);
    let claimed = runner.claim().await;
    runner.running().await;
    runner.complete(claimed.uuid, Some(listed_a_bin())).await;

    let results = lab
        .get_job(second.uuid)
        .await
        .output
        .expect("A processed job has its output")
        .results;
    assert_eq!(failed_paths(&results, 0), ["a.bin"]);
    assert_eq!(lab.rows(first.report).len(), 1);
}

// Fails if a server restart during an upload loses it, or a finish sent again writes a second row.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_restart_mid_upload_writes_the_row_once() {
    let (lab, mut runner) = lab("restart", None).await;
    let job = lab.job(&["r.bin"], 1);
    let claimed = runner.claim().await;
    runner.running().await;
    let token = claimed_artifacts(&claimed).token.as_ref().to_owned();
    let data = b"before after";
    let (status, body) = lab.start(&token, job.report, 0, "r.bin", data.len()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = parse::<JsonArtifactUpload>(&body).upload;
    let (first, rest) = data.split_at(7);
    let (status, body) = lab.patch(&token, job.report, upload, 0, first).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    drop(runner);
    let Lab {
        server,
        clock,
        user,
        project,
        spec_id,
        ..
    } = lab;
    let server = server.restart(options(&clock, None)).await;
    let lab = Lab {
        server,
        clock,
        user,
        project,
        spec_id,
        first_report: Cell::new(None),
    };

    assert_eq!(lab.offset(&token, job.report, upload).await, 7);
    let (status, body) = lab.patch(&token, job.report, upload, 7, rest).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = lab.finish(&token, job.report, upload, data).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let artifact: JsonArtifact = parse(&body);
    let (status, body) = lab.finish(&token, job.report, upload, data).await;
    assert_eq!(status, StatusCode::CREATED, "the finish sent again: {body}");
    assert_eq!(parse::<JsonArtifact>(&body), artifact);
    assert_eq!(
        lab.rows(job.report),
        [(Some(claimed.uuid), 0, "r.bin".to_owned())]
    );
    assert_eq!(lab.download(job.report, artifact.uuid).await, data);
}

// Fails if a runner older than the server gets an execution, and with it a token it would ignore,
// before its `Update`.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_runner_gets_an_update_before_any_execution_with_a_token() {
    let host = ReleaseHost::bind().await;
    let clock = TestClock::new(DateTime::now());
    let server = TestServer::new_with_options(TestServerOptions {
        runner_update_base_url: Some(host.base_url()),
        ..options(&clock, None)
    })
    .await;
    let user = server
        .signup("Old", "runner-artifacts-old@example.com")
        .await;
    let org = server.create_org(&user, "Runner Artifacts Old").await;
    let project = server
        .create_project(&user, &org, "Runner Artifacts Old")
        .await;
    let (_, spec_id) = insert_test_spec(&server);
    let runner_key = create_runner(&server, &user.token, "Old Runner").await;
    associate_runner_spec(&server, get_runner_id(&server, runner_key.uuid), spec_id);
    let ws = connect_channel_ws(&server, runner_key.uuid, runner_key.key.as_ref()).await;
    let mut runner = Runner { ws };
    let lab = Lab {
        server,
        clock,
        user,
        project,
        spec_id,
        first_report: Cell::new(None),
    };
    let job = lab.job(&["a.bin"], 1);

    let checksum: Sha256 = "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3"
        .parse()
        .expect("Invalid checksum");
    let old = JsonRunnerMetadata {
        version: "0.0.0".to_owned(),
        ..runner_metadata()
    };
    let answer = host
        .answer_fetch(&ReleaseHost::found(&checksum), runner.ready(old))
        .await;
    assert!(
        matches!(answer, ServerMessage::Update { .. }),
        "Expected Update, got: {answer:?}"
    );
    let executions: i64 = schema::job_execution::table
        .inner_join(schema::job::table)
        .filter(schema::job::uuid.eq(job.uuid))
        .count()
        .get_result(&mut lab.server.db_conn())
        .expect("Failed to count");
    assert_eq!(executions, 0, "no execution went to the old runner");
}

/// How many finishes of one execution the measurement sends at once.
const AT_ONCE: usize = 16;

// Measures the lock on holds under several finishes at once, and fails if any of them loses its
// row or its bytes.
#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::print_stderr,
    clippy::use_debug,
    reason = "the measurement is the test's output"
)]
async fn several_finishes_at_once() {
    let (lab, mut runner) = lab("at-once", None).await;
    let paths: Vec<String> = (0..AT_ONCE).map(|i| format!("f{i}.bin")).collect();
    let path_refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let job = lab.job(&path_refs, 1);
    let claimed = runner.claim().await;
    runner.running().await;
    let token = claimed_artifacts(&claimed).token.as_ref().to_owned();

    let mut uploads = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let data = vec![u8::try_from(i).expect("Index"); 1024];
        let (status, body) = lab.start(&token, job.report, 0, path, data.len()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let upload = parse::<JsonArtifactUpload>(&body).upload;
        let (status, body) = lab.patch(&token, job.report, upload, 0, &data).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        uploads.push((upload, data));
    }

    let (one, rest) = uploads.split_first().expect("Uploads");
    let alone = Instant::now();
    let (status, body) = lab.finish(&token, job.report, one.0, &one.1).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let alone = alone.elapsed();

    let together = Instant::now();
    let finishes = futures::future::join_all(
        rest.iter()
            .map(|(upload, data)| lab.finish(&token, job.report, *upload, data)),
    )
    .await;
    let together = together.elapsed();
    for (status, body) in &finishes {
        assert_eq!(*status, StatusCode::CREATED, "{body}");
    }
    eprintln!(
        "holds lock: 1 finish alone took {alone:?}; {} finishes at once took {together:?}, {:?} each",
        rest.len(),
        together / u32::try_from(rest.len()).expect("Count"),
    );

    assert_eq!(lab.rows(job.report).len(), AT_ONCE);
    for (artifact, (_, data)) in finishes.iter().zip(rest) {
        let artifact: JsonArtifact = parse(&artifact.1);
        assert_eq!(&lab.download(job.report, artifact.uuid).await, data);
    }
}
