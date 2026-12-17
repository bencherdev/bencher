//! A remote job's artifacts end to end: the API in this process, `runner up` running each
//! execution in a real VM, and the rows and bytes the runner's uploads leave.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use bencher_api_tests::{LogCapture, TestServer, TestUser};
use bencher_json::{
    JobStatus, JobUuid, JsonJob, JsonReport, JsonRunnerKey, ReportUuid, SpecUuid,
    runner::JsonFailedArtifact,
};
use bencher_schema::schema;
use camino::Utf8Path;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

use super::scenarios::{StreamedOutput, kill_pid};

/// A file of a few bytes.
const SMALL: &str = "/out/small.txt";
/// A file of several upload chunks.
const BIG: &str = "/out/big.bin";
/// A file the image never writes.
const MISSING: &str = "/out/missing.bin";
const ITERATIONS: usize = 2;
/// Far longer than the job's 2 runs, its pulls, and its uploads take.
const JOB_WAIT: Duration = Duration::from_mins(5);

/// Writes the files the job declares, then prints its results.
pub(super) const DOCKERFILE: &str = r#"FROM busybox
CMD ["sh", "-c", "mkdir -p /out && printf small > /out/small.txt && yes abc | head -c 3000000 > /out/big.bin && echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'"]"#;

/// The bytes the image writes at each declared path, or `None` for the one it never writes.
fn expected(path: &str) -> Option<Vec<u8>> {
    match path {
        SMALL => Some(b"small".to_vec()),
        BIG => Some(b"abc\n".iter().copied().cycle().take(3_000_000).collect()),
        _ => None,
    }
}

/// Runs the job, checks what it left, and returns the runner's stdout, stderr, and exit code.
pub(super) fn run_remote_job(
    image_path: &Utf8Path,
    runner_bin: &Utf8Path,
) -> Result<(String, String, i32)> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(remote_job(image_path, runner_bin))
}

async fn remote_job(image_path: &Utf8Path, runner_bin: &Utf8Path) -> Result<(String, String, i32)> {
    let log = LogCapture::default();
    let server = TestServer::new_with_log(log.logger()).await;
    let user = server
        .signup("Remote", "remote-artifacts@example.com")
        .await;
    let org = server.create_org(&user, "Remote Artifacts").await;
    let project = server
        .create_v0_project(&user, &org, "Remote Artifacts")
        .await;
    let slug: &str = project.slug.as_ref();
    let digest = push_image(
        &server,
        &server.oci_push_token(&user, &project),
        slug,
        image_path,
    )
    .await
    .context("Failed to push the image")?;
    let spec = insert_spec(&server)?;
    let runner = create_runner(&server, &user, &spec).await?;
    let (job, report) = submit(&server, &user, slug, &digest, &spec).await?;

    let state = super::work_dir().join("remote-state");
    drop(std::fs::remove_dir_all(&state));
    let mut up = std::process::Command::new(runner_bin.as_str())
        .args([
            "up",
            "--host",
            &server.url,
            "--runner",
            &runner.uuid.to_string(),
            "--key",
            runner.key.as_ref(),
            "--poll-timeout",
            "5",
            "--no-tuning",
            "--no-auto-update",
            "--state-dir",
            state.as_str(),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("Failed to start `runner up`")?;
    let streamed = StreamedOutput::start(&mut up);
    let ended = wait_for_job(&server, &user, slug, job).await;
    kill_pid(up.id(), libc::SIGTERM);
    let status = up.wait()?;
    let (stdout, stderr) = streamed.join();
    drop(std::fs::remove_dir_all(&state));
    let checked = match ended {
        Ok(json_job) => check(&server, &user, slug, report, &json_job).await,
        Err(e) => Err(e),
    };
    checked.with_context(|| format!("`runner up` stdout:\n{stdout}\nstderr:\n{stderr}"))?;
    Ok((
        format!("{stdout}\nREMOTE ARTIFACTS STORED"),
        stderr,
        status.code().unwrap_or(0),
    ))
}

/// Every row, its bytes, and every failure the job's 2 executions left.
async fn check(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    report: ReportUuid,
    json_job: &JsonJob,
) -> Result<()> {
    ensure!(
        json_job.status == JobStatus::Processed,
        "the job ended {}",
        json_job.status
    );
    let results = &json_job
        .output
        .as_ref()
        .context("A processed job has its output")?
        .results;
    ensure!(results.len() == ITERATIONS, "{} results", results.len());
    for result in results {
        let failed: Vec<&str> = result
            .failed_artifacts
            .iter()
            .flatten()
            .map(|JsonFailedArtifact { path, .. }| path.as_ref())
            .collect();
        ensure!(failed == [MISSING], "failed artifacts: {failed:?}");
    }

    // Each row records its execution, and its iteration is the execution's.
    let rows: Vec<(i32, String, String, i32)> = schema::artifact::table
        .inner_join(schema::job_execution::table)
        .inner_join(schema::report::table)
        .filter(schema::report::uuid.eq(report.to_string()))
        .order((schema::artifact::iteration, schema::artifact::path))
        .select((
            schema::artifact::iteration,
            schema::artifact::path,
            schema::job_execution::uuid,
            schema::job_execution::iteration,
        ))
        .load(&mut server.db_conn())?;
    let mut executions: Vec<&str> = rows
        .iter()
        .map(|(_, _, execution, _)| execution.as_str())
        .collect();
    executions.dedup();
    ensure!(
        executions.len() == ITERATIONS
            && rows
                .iter()
                .all(|(iteration, _, _, execution_iteration)| iteration == execution_iteration)
            && rows
                .iter()
                .map(|(iteration, path, _, _)| (*iteration, path.as_str()))
                .eq([(0, BIG), (0, SMALL), (1, BIG), (1, SMALL)]),
        "rows: {rows:?}"
    );

    let report = get_report(server, user, slug, report).await?;
    for artifact in report.artifacts.into_iter().flatten() {
        let path: &str = artifact.path.as_ref();
        let downloaded = server
            .client
            .get(server.api_url(&format!(
                "/v0/projects/{slug}/reports/{}/artifacts/{}",
                report.uuid, artifact.uuid
            )))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        ensure!(
            Some(downloaded.to_vec()) == expected(path),
            "the download of {path} ({} bytes) is not the file the image wrote",
            downloaded.len()
        );
    }
    Ok(())
}

/// Pushes the image of the OCI layout at `image_path`, and returns its manifest's digest.
async fn push_image(
    server: &TestServer,
    token: &str,
    slug: &str,
    image_path: &Utf8Path,
) -> Result<String> {
    let blob = |digest: &str| -> Result<Vec<u8>> {
        let hex = digest
            .strip_prefix("sha256:")
            .with_context(|| format!("Not a sha256 digest: {digest}"))?;
        Ok(std::fs::read(image_path.join("blobs/sha256").join(hex))?)
    };
    let index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(image_path.join("index.json"))?)?;
    let mut descriptor = first(field(&index, "manifests")?)?.clone();
    // A build with attestations leaves an index of the image and its attestations.
    if text(&descriptor, "mediaType")? == "application/vnd.oci.image.index.v1+json" {
        let nested: serde_json::Value =
            serde_json::from_slice(&blob(text(&descriptor, "digest")?)?)?;
        descriptor = field(&nested, "manifests")?
            .as_array()
            .context("No manifests in the index")?
            .iter()
            .find(|manifest| {
                manifest
                    .get("platform")
                    .and_then(|platform| platform.get("os"))
                    .is_some_and(|os| os == "linux")
            })
            .context("No image for Linux in the index")?
            .clone();
    }
    let digest = text(&descriptor, "digest")?.to_owned();
    let media_type = text(&descriptor, "mediaType")?.to_owned();
    let manifest_bytes = blob(&digest)?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes)?;
    let layers = field(&manifest, "layers")?
        .as_array()
        .context("No layers")?;
    for descriptor in std::iter::once(field(&manifest, "config")?).chain(layers) {
        server
            .upload_blob(slug, token, &blob(text(descriptor, "digest")?)?)
            .await;
    }
    let response = server
        .client
        .put(server.api_url(&format!("/v2/{slug}/manifests/{digest}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .header("Content-Type", media_type)
        .body(manifest_bytes)
        .send()
        .await?;
    ensure!(
        response.status().is_success(),
        "the manifest push answered {}",
        response.status()
    );
    Ok(digest)
}

fn field<'a>(value: &'a serde_json::Value, key: &str) -> Result<&'a serde_json::Value> {
    value
        .get(key)
        .with_context(|| format!("No `{key}` in {value}"))
}

fn text<'a>(value: &'a serde_json::Value, key: &str) -> Result<&'a str> {
    field(value, key)?
        .as_str()
        .with_context(|| format!("`{key}` is not text in {value}"))
}

fn first(value: &serde_json::Value) -> Result<&serde_json::Value> {
    value
        .get(0)
        .with_context(|| format!("No first entry in {value}"))
}

/// A spec whose jobs run sandboxed, small enough for a nested guest.
fn insert_spec(server: &TestServer) -> Result<SpecUuid> {
    let spec = SpecUuid::new();
    diesel::sql_query(
        "INSERT INTO spec (uuid, name, slug, os, architecture, sandbox, cpu, memory, disk, network, created, modified)
            VALUES (?, 'remote-artifacts', 'remote-artifacts', 'linux', 'x86_64', 'firecracker', 1, 536870912, 1073741824, 0, 0, 0)",
    )
    .bind::<diesel::sql_types::Text, _>(spec.to_string())
    .execute(&mut server.db_conn())?;
    Ok(spec)
}

async fn create_runner(
    server: &TestServer,
    admin: &TestUser,
    spec: &SpecUuid,
) -> Result<JsonRunnerKey> {
    let runner: JsonRunnerKey = server
        .client
        .post(server.api_url("/v0/runners"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&serde_json::json!({ "name": "Remote Artifacts" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    server
        .client
        .post(server.api_url(&format!("/v0/runners/{}/specs", runner.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&serde_json::json!({ "spec": spec }))
        .send()
        .await?
        .error_for_status()?;
    Ok(runner)
}

/// Submits a job of 2 iterations that declares 3 artifacts, and points it at this server's
/// registry, since the test server names a fixed port as its registry, not the one it bound.
async fn submit(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    digest: &str,
    spec: &SpecUuid,
) -> Result<(JobUuid, ReportUuid)> {
    let now = bencher_json::DateTime::now();
    let report: JsonReport = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({
            "project": slug,
            "branch": "main",
            "testbed": "localhost",
            "start_time": now,
            "end_time": now,
            "results": [],
            "job": {
                "image": format!("localhost/{slug}@{digest}"),
                "spec": spec,
                "iter": ITERATIONS,
                "timeout": 120,
                "artifact_paths": [SMALL, BIG, MISSING],
            },
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let job = report.job.context("The run has no job")?;
    diesel::sql_query("UPDATE job SET config = json_set(config, '$.registry', ?) WHERE uuid = ?")
        .bind::<diesel::sql_types::Text, _>(&server.url)
        .bind::<diesel::sql_types::Text, _>(job.to_string())
        .execute(&mut server.db_conn())?;
    Ok((job, report.uuid))
}

async fn wait_for_job(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    job: JobUuid,
) -> Result<JsonJob> {
    let started = Instant::now();
    loop {
        let json_job: JsonJob = server
            .client
            .get(server.api_url(&format!("/v0/projects/{slug}/jobs/{job}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if matches!(
            json_job.status,
            JobStatus::Processed | JobStatus::Failed | JobStatus::Canceled
        ) {
            return Ok(json_job);
        }
        if started.elapsed() > JOB_WAIT {
            bail!("the job was still {} after {JOB_WAIT:?}", json_job.status);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn get_report(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    report: ReportUuid,
) -> Result<JsonReport> {
    Ok(server
        .client
        .get(server.api_url(&format!("/v0/projects/{slug}/reports/{report}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}
