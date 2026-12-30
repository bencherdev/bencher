#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for a report's artifacts: the upload, the download, the holds on the
//! stored bytes, and the limits of each plan.

use bencher_api_tests::{
    LogCapture, TestClock, TestOrg, TestProject, TestServer, TestServerOptions, TestUser,
    helpers::{insert_metered_plan, post_series, set_visibility},
    license::stripe_cloud,
    raw::{on_paused_time, read_answer},
    stripe_stub::{self as stub, StripeStub, StubObjects, deal_item, pro_item},
};
use bencher_json::{
    ArtifactUuid, DateTime, JsonArtifact, JsonArtifactUpload, JsonReport, ProjectUuid, ReportUuid,
    Sha256, project::Visibility,
};
use bencher_schema::{
    context::{ArtifactLimit, ArtifactLimits},
    model::project::artifact::sweep_artifacts,
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;
use tokio::io::AsyncWriteExt as _;

/// Small limits, so a test reaches them with a few bytes.
const LIMITS: ArtifactLimits = ArtifactLimits {
    free: ArtifactLimit {
        per_run: 10,
        total: 30,
    },
    pro: ArtifactLimit {
        per_run: 20,
        total: 60,
    },
};
const MIB: usize = 1024 * 1024;

struct Fixture {
    server: TestServer,
    clock: TestClock,
    user: TestUser,
    org: TestOrg,
    project: TestProject,
}

/// A Self-Hosted server with no license, with the plans' own limits, on a clock that the test
/// moves, and a claimed organization with one public project.
async fn fixture(label: &str) -> Fixture {
    fixture_with(label, ArtifactLimits::default()).await
}

/// [`fixture`], with the small limits.
async fn limited(label: &str) -> Fixture {
    fixture_with(label, LIMITS).await
}

async fn fixture_with(label: &str, limits: ArtifactLimits) -> Fixture {
    let clock = TestClock::new(now());
    let server = TestServer::new_with_options(TestServerOptions {
        clock: Some(clock.clock()),
        artifact_limits: Some(limits),
        ..TestServerOptions::default()
    })
    .await;
    let (user, org, project) = org_with_project(&server, label).await;
    Fixture {
        server,
        clock,
        user,
        org,
        project,
    }
}

fn now() -> DateTime {
    DateTime::try_from(DateTime::now().timestamp()).expect("Invalid time")
}

async fn org_with_project(server: &TestServer, label: &str) -> (TestUser, TestOrg, TestProject) {
    let user = server
        .signup("Test User", &format!("artifacts-{label}@example.com"))
        .await;
    let org = server
        .create_org(&user, &format!("Artifacts {label} Org"))
        .await;
    let project = server
        .create_v0_project(&user, &org, &format!("Artifacts {label} Project"))
        .await;
    (user, org, project)
}

fn slug(project: &TestProject) -> &str {
    project.slug.as_ref()
}

fn digest(data: &[u8]) -> String {
    format!("sha256:{}", Sha256::compute(data))
}

async fn send(token: Option<&str>, request: reqwest::RequestBuilder) -> (StatusCode, String) {
    let request = if let Some(token) = token {
        request.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
    } else {
        request
    };
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    (status, resp.text().await.expect("Failed to read response"))
}

async fn new_report(server: &TestServer, user: &TestUser, project: &TestProject) -> ReportUuid {
    let now = server.context().clock.now();
    let (status, body) = send(
        Some(&user.token),
        server
            .client
            .post(server.api_url(&format!("/v0/projects/{}/reports", slug(project))))
            .json(&serde_json::json!({
                "branch": "main",
                "testbed": "localhost",
                "start_time": now,
                "end_time": now,
                "results": ["{\"bench\": {\"latency\": {\"value\": 1.0}}}"],
            })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    serde_json::from_str::<JsonReport>(&body)
        .expect("Failed to parse the report")
        .uuid
}

fn uploads_url(server: &TestServer, project: &TestProject, report: ReportUuid) -> String {
    server.api_url(&format!(
        "/v0/projects/{}/reports/{report}/uploads",
        slug(project)
    ))
}

fn upload_url(
    server: &TestServer,
    project: &TestProject,
    report: ReportUuid,
    upload: ArtifactUuid,
) -> String {
    format!("{}/{upload}", uploads_url(server, project, report))
}

fn artifact_url(
    server: &TestServer,
    project: &TestProject,
    report: ReportUuid,
    artifact: ArtifactUuid,
) -> String {
    server.api_url(&format!(
        "/v0/projects/{}/reports/{report}/artifacts/{artifact}",
        slug(project)
    ))
}

async fn start(
    server: &TestServer,
    token: Option<&str>,
    project: &TestProject,
    report: ReportUuid,
    path: &str,
    size: usize,
) -> (StatusCode, String) {
    send(
        token,
        server
            .client
            .post(uploads_url(server, project, report))
            .json(&serde_json::json!({ "iteration": 0, "path": path, "size": size })),
    )
    .await
}

async fn started(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    report: ReportUuid,
    path: &str,
    size: usize,
) -> JsonArtifactUpload {
    let (status, body) = start(server, Some(&user.token), project, report, path, size).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    serde_json::from_str(&body).expect("Failed to parse the upload")
}

async fn patch(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    report: ReportUuid,
    upload: ArtifactUuid,
    offset: usize,
    data: &[u8],
) -> (StatusCode, String) {
    send(
        Some(&user.token),
        server
            .client
            .patch(upload_url(server, project, report, upload))
            .query(&[("offset", offset)])
            .header(http::header::CONTENT_TYPE, "application/octet-stream")
            .body(data.to_vec()),
    )
    .await
}

async fn finish(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    report: ReportUuid,
    upload: ArtifactUuid,
    data: &[u8],
) -> (StatusCode, String) {
    send(
        Some(&user.token),
        server
            .client
            .put(upload_url(server, project, report, upload))
            .json(&serde_json::json!({ "digest": digest(data) })),
    )
    .await
}

async fn view(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    report: ReportUuid,
    upload: ArtifactUuid,
) -> JsonArtifactUpload {
    let (status, body) = send(
        Some(&user.token),
        server
            .client
            .get(upload_url(server, project, report, upload)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).expect("Failed to parse the upload")
}

async fn offset(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    report: ReportUuid,
    upload: ArtifactUuid,
) -> u64 {
    view(server, user, project, report, upload).await.offset
}

/// Upload `data` in one chunk and finish it, returning the finish's status and body.
async fn try_upload(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    report: ReportUuid,
    path: &str,
    data: &[u8],
) -> (StatusCode, String) {
    let (status, body) = start(server, Some(&user.token), project, report, path, data.len()).await;
    if status != StatusCode::CREATED {
        return (status, body);
    }
    let upload: JsonArtifactUpload = serde_json::from_str(&body).expect("Failed to parse");
    let (status, body) = patch(server, user, project, report, upload.upload, 0, data).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    finish(server, user, project, report, upload.upload, data).await
}

async fn upload(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    report: ReportUuid,
    path: &str,
    data: &[u8],
) -> JsonArtifact {
    let (status, body) = try_upload(server, user, project, report, path, data).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    serde_json::from_str(&body).expect("Failed to parse the artifact")
}

async fn download(
    server: &TestServer,
    token: Option<&str>,
    project: &TestProject,
    report: ReportUuid,
    artifact: ArtifactUuid,
) -> (StatusCode, Option<String>, Vec<u8>) {
    let request = server
        .client
        .get(artifact_url(server, project, report, artifact));
    let request = if let Some(token) = token {
        request.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
    } else {
        request
    };
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    let disposition = resp
        .headers()
        .get(http::header::CONTENT_DISPOSITION)
        .map(|value| value.to_str().expect("Invalid header").to_owned());
    let bytes = resp
        .bytes()
        .await
        .expect("Failed to read response")
        .to_vec();
    (status, disposition, bytes)
}

async fn get_report(
    server: &TestServer,
    token: Option<&str>,
    project: &TestProject,
    report: ReportUuid,
) -> JsonReport {
    let (status, body) = send(
        token,
        server
            .client
            .get(server.api_url(&format!("/v0/projects/{}/reports/{report}", slug(project)))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).expect("Failed to parse the report")
}

fn artifacts(report: &JsonReport) -> Vec<JsonArtifact> {
    report
        .artifacts
        .clone()
        .expect("No artifacts in the report")
}

async fn stored(server: &TestServer, project: ProjectUuid, data: &[u8]) -> bool {
    let digest = digest(data)
        .parse::<bencher_oci_storage::Digest>()
        .expect("Invalid digest");
    server
        .context()
        .oci_storage
        .artifact_exists(&project, &digest, data.len() as u64)
        .await
        .expect("Failed to read the store")
}

// Fails if an upload stores no row, the wrong kind, size, or digest, or if the download
// returns other bytes or another file name.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_stores_a_row_that_the_report_lists_and_the_download_streams() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("round-trip").await;
    let report = new_report(&server, &user, &project).await;
    let data = b"latency histogram";
    let artifact = upload(&server, &user, &project, report, "out/run.HLOG", data).await;

    assert_eq!(artifact.path.as_ref(), "out/run.HLOG");
    assert_eq!(artifact.kind.as_ref(), "hlog");
    assert_eq!(u64::from(artifact.size), data.len() as u64);
    assert_eq!(artifact.digest.as_ref(), digest(data));
    assert_eq!(artifact.evicted, None);
    assert_eq!(
        artifacts(&get_report(&server, Some(&user.token), &project, report).await),
        std::slice::from_ref(&artifact)
    );

    let (status, disposition, bytes) =
        download(&server, Some(&user.token), &project, report, artifact.uuid).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, data);
    assert_eq!(
        disposition.as_deref(),
        Some("attachment; filename=\"run.HLOG\"; filename*=UTF-8''run.HLOG")
    );
}

// Fails if a file larger than a chunk does not go up in chunks, if a chunk that does not
// start at the upload's offset is taken, or if an interrupted chunk keeps any of its bytes, so
// that the upload cannot resume from the offset it reports.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_larger_than_a_chunk_goes_up_in_chunks_and_resumes_after_an_interrupted_one() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("chunks").await;
    let report = new_report(&server, &user, &project).await;
    let upload = started(&server, &user, &project, report, "big.bin", 1).await;
    let chunk = usize::try_from(upload.chunk_size).expect("Invalid chunk size");
    let data: Vec<u8> = (0..chunk * 2 + MIB)
        .map(|i| u8::try_from(i % 251).expect("Invalid byte"))
        .collect();
    let (status, _body) = send(
        Some(&user.token),
        server
            .client
            .delete(upload_url(&server, &project, report, upload.upload)),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let upload = started(&server, &user, &project, report, "big.bin", data.len()).await;
    let first = data.get(..chunk).expect("Short data");
    let (status, body) = patch(&server, &user, &project, report, upload.upload, 0, first).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        offset(&server, &user, &project, report, upload.upload).await,
        chunk as u64
    );

    // A chunk that starts anywhere but the offset is refused, and the offset stays.
    let (status, body) = patch(&server, &user, &project, report, upload.upload, 0, b"x").await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE, "{body}");
    assert_eq!(
        offset(&server, &user, &project, report, upload.upload).await,
        chunk as u64
    );

    // The connection drops part way through the second chunk.
    let second = data.get(chunk..chunk * 2).expect("Short data");
    interrupted_patch(
        &server,
        &user,
        &format!(
            "/v0/projects/{}/reports/{report}/uploads/{}?offset={chunk}",
            slug(&project),
            upload.upload
        ),
        second,
    )
    .await;
    assert_eq!(
        offset(&server, &user, &project, report, upload.upload).await,
        chunk as u64
    );

    // The upload resumes from the offset it reports.
    for (start, part) in [
        (chunk, second),
        (chunk * 2, data.get(chunk * 2..).expect("Short")),
    ] {
        let (status, body) =
            patch(&server, &user, &project, report, upload.upload, start, part).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, body) = finish(&server, &user, &project, report, upload.upload, &data).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let artifact: JsonArtifact = serde_json::from_str(&body).expect("Failed to parse");
    let (status, _, bytes) =
        download(&server, Some(&user.token), &project, report, artifact.uuid).await;
    assert_eq!(status, StatusCode::OK);
    assert!(bytes == data, "the download differs from the upload");
}

// Fails if a chunk whose body stops part way waits for minutes, gets an answer that does not say so,
// or leaves any of its bytes in the upload, so that the client's resend of the chunk is refused.
#[tokio::test]
async fn a_chunk_that_stops_part_way_is_sent_again() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("stalled-chunk").await;
    let report = new_report(&server, &user, &project).await;
    let JsonArtifactUpload { upload, .. } =
        started(&server, &user, &project, report, "a.txt", 4).await;
    let request = format!(
        "PATCH /v0/projects/{}/reports/{report}/uploads/{upload}?offset=0",
        slug(&project)
    );
    let token = format!("Authorization: Bearer {}\r\n", user.token);

    let ((status, body), took) = on_paused_time(async {
        let mut socket = server.send_head(&request, &token, 4).await;
        socket.write_all(b"ha").await.expect("Failed to send");
        read_answer(socket).await
    })
    .await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    assert!(body.contains(r#""error_code": "upload_stalled""#), "{body}");
    assert!(took < std::time::Duration::from_mins(1), "{took:?}");

    let (status, body) = patch(&server, &user, &project, report, upload, 0, b"half").await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

// Fails if any answer names a chunk with which a file needs more chunks than an upload takes, since
// the client that sends chunks of that size could never finish it.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_of_too_many_chunks_goes_up_in_larger_ones() {
    const MAX_CHUNKS: usize = 10_000;
    let unlimited = ArtifactLimit {
        per_run: u64::MAX,
        total: u64::MAX,
    };
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture_with(
        "larger-chunks",
        ArtifactLimits {
            free: unlimited,
            pro: unlimited,
        },
    )
    .await;
    let report = new_report(&server, &user, &project).await;
    let chunk = server.context().oci_storage.chunk_size();

    for (size, expected) in [
        (1, chunk),
        (MAX_CHUNKS * chunk, chunk),
        (MAX_CHUNKS * chunk + 1, chunk + 1),
    ] {
        let started = started(&server, &user, &project, report, "big.bin", size).await;
        let viewed = view(&server, &user, &project, report, started.upload).await;
        let (status, body) = patch(&server, &user, &project, report, started.upload, 0, b"x").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let sent: JsonArtifactUpload = serde_json::from_str(&body).expect("Failed to parse");

        for answer in [started, viewed, sent] {
            assert_eq!(answer.chunk_size, expected as u64, "{size}");
        }
    }
}

/// Sends the headers of a chunk and half of its bytes, then drops the connection.
async fn interrupted_patch(server: &TestServer, user: &TestUser, path: &str, chunk: &[u8]) {
    let address = server.url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(address)
        .await
        .expect("Failed to connect");
    let head = format!(
        "PATCH {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
        user.token,
        chunk.len()
    );
    stream
        .write_all(head.as_bytes())
        .await
        .expect("Failed to send");
    stream
        .write_all(chunk.get(..chunk.len().div_euclid(2)).expect("Short chunk"))
        .await
        .expect("Failed to send");
    stream.flush().await.expect("Failed to flush");
    drop(stream);
    // The server sees the body end early, fails the request, and keeps the last commit.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
}

// Fails if 2 rows of the same bytes store 2 objects, if a delete of one report removes the
// bytes the other still holds, or if the delete of the last holder leaves the bytes.
#[tokio::test(flavor = "multi_thread")]
async fn rows_with_the_same_bytes_share_one_object_until_the_last_report_goes() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("shared").await;
    let data = b"same";
    let first = new_report(&server, &user, &project).await;
    let second = new_report(&server, &user, &project).await;
    let a = upload(&server, &user, &project, first, "a.bin", data).await;
    let b = upload(&server, &user, &project, second, "b.bin", data).await;
    assert_eq!(a.digest, b.digest);
    assert_ne!(a.uuid, b.uuid);
    assert_eq!(
        server
            .context()
            .oci_storage
            .list_artifacts()
            .await
            .expect("List")
            .len(),
        1
    );

    delete_report(&server, &user, &project, first).await;
    assert!(stored(&server, project.uuid, data).await);
    let (status, _, bytes) = download(&server, Some(&user.token), &project, second, b.uuid).await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, &data[..]));

    delete_report(&server, &user, &project, second).await;
    assert!(!stored(&server, project.uuid, data).await);
}

async fn delete_report(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    report: ReportUuid,
) {
    let (status, body) = send(
        Some(&user.token),
        server
            .client
            .delete(server.api_url(&format!("/v0/projects/{}/reports/{report}", slug(project)))),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

// Fails if an upload declared over the limit per run starts, if a run's earlier rows do not
// count toward it, or if 2 uploads that pass it alone can both finish together.
#[tokio::test(flavor = "multi_thread")]
async fn the_limit_per_run_refuses_an_upload_over_it_even_when_2_finish_together() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = limited("per-run").await;
    let report = new_report(&server, &user, &project).await;
    let over = LIMITS.free.per_run + 1;
    let (status, body) = start(
        &server,
        Some(&user.token),
        &project,
        report,
        "over.bin",
        usize::try_from(over).expect("Invalid size"),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert!(body.contains("Free"), "{body}");
    assert!(
        body.contains(&format!("{} bytes per run", LIMITS.free.per_run)),
        "{body}"
    );

    // Each upload fits alone, and both start, but only one of them can finish.
    let a = vec![b'a'; 6];
    let b = vec![b'b'; 6];
    let first = started(&server, &user, &project, report, "a.bin", a.len()).await;
    let second = started(&server, &user, &project, report, "b.bin", b.len()).await;
    for (upload, data) in [(&first, &a), (&second, &b)] {
        let (status, body) = patch(&server, &user, &project, report, upload.upload, 0, data).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (one, two) = tokio::join!(
        finish(&server, &user, &project, report, first.upload, &a),
        finish(&server, &user, &project, report, second.upload, &b),
    );
    let mut statuses = [one.0, two.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::CREATED, StatusCode::PAYLOAD_TOO_LARGE],
        "{one:?} {two:?}"
    );
    assert_eq!(
        artifacts(&get_report(&server, Some(&user.token), &project, report).await).len(),
        1
    );
    // The refused upload's bytes are not kept.
    let refused = if one.0 == StatusCode::CREATED { &b } else { &a };
    assert!(!stored(&server, project.uuid, refused).await);
    let refused_upload = if one.0 == StatusCode::CREATED {
        second.upload
    } else {
        first.upload
    };
    assert!(!session_exists(&server, &project, refused_upload).await);
}

// Fails if the total does not evict the oldest rows of the organization first, if it evicts
// another organization's rows or the uploading run's, or if an evicted row loses its tombstone
// or keeps its hold on the bytes.
#[tokio::test(flavor = "multi_thread")]
async fn the_total_evicts_the_oldest_rows_of_the_organization_only() {
    let Fixture {
        server,
        clock,
        user,
        project,
        ..
    } = limited("total").await;
    let (other_user, _other_org, other_project) = org_with_project(&server, "total-other").await;
    let other_report = new_report(&server, &other_user, &other_project).await;
    let other = upload(
        &server,
        &other_user,
        &other_project,
        other_report,
        "o.bin",
        b"oooooooooo",
    )
    .await;
    clock.advance(1);

    let per_run = usize::try_from(LIMITS.free.per_run).expect("Invalid limit");
    let runs = usize::try_from(LIMITS.free.total)
        .expect("Invalid limit")
        .div_euclid(per_run);
    let mut reports = Vec::new();
    for run in 0..=runs {
        let report = new_report(&server, &user, &project).await;
        let data = vec![b'0' + u8::try_from(run).expect("Invalid run"); per_run];
        upload(&server, &user, &project, report, "run.bin", &data).await;
        reports.push((report, data));
        clock.advance(1);
    }

    let (oldest, oldest_data) = reports.first().expect("No report");
    let [evicted] = artifacts(&get_report(&server, Some(&user.token), &project, *oldest).await)
        .try_into()
        .expect("Not 1 artifact");
    assert!(evicted.evicted.is_some(), "{evicted:?}");
    assert_eq!(evicted.path.as_ref(), "run.bin");
    assert_eq!(evicted.kind.as_ref(), "bin");
    assert_eq!(u64::from(evicted.size), LIMITS.free.per_run);
    assert!(!stored(&server, project.uuid, oldest_data).await);
    let (status, _, _) =
        download(&server, Some(&user.token), &project, *oldest, evicted.uuid).await;
    assert_eq!(status, StatusCode::GONE);

    for (report, data) in reports.iter().skip(1) {
        let [kept] = artifacts(&get_report(&server, Some(&user.token), &project, *report).await)
            .try_into()
            .expect("Not 1 artifact");
        assert_eq!(kept.evicted, None);
        assert!(stored(&server, project.uuid, data).await);
    }
    let [other_kept] = artifacts(
        &get_report(
            &server,
            Some(&other_user.token),
            &other_project,
            other_report,
        )
        .await,
    )
    .try_into()
    .expect("Not 1 artifact");
    assert_eq!(other_kept, other);
}

/// The status of an upload start that declares `size` bytes.
async fn declared(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    size: u64,
) -> StatusCode {
    let report = new_report(server, user, project).await;
    let (status, body) = start(
        server,
        Some(&user.token),
        project,
        report,
        "f.bin",
        usize::try_from(size).expect("Invalid size"),
    )
    .await;
    assert!(
        status == StatusCode::CREATED || status == StatusCode::PAYLOAD_TOO_LARGE,
        "{status}: {body}"
    );
    status
}

/// Whether the plan of `project`'s organization holds the limit per run of `limit`, by an
/// upload at it and one past it.
async fn holds_limit(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    limit: Option<u64>,
) {
    let at = limit.unwrap_or(LIMITS.pro.per_run * 10);
    assert_eq!(
        declared(server, user, project, at).await,
        StatusCode::CREATED
    );
    assert_eq!(
        declared(server, user, project, at + 1).await,
        if limit.is_some() {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::CREATED
        }
    );
}

// Fails if a Bencher Cloud organization's limit does not follow its subscription: Free with
// none or with one that is canceled or unpaid, Pro while active or past due, and no limit on
// Enterprise.
#[tokio::test(flavor = "multi_thread")]
async fn bencher_cloud_limits_follow_the_subscription() {
    let stub = StripeStub::new(StubObjects::default()).await;
    let server = TestServer::new_with_options(TestServerOptions {
        cloud: Some(stripe_cloud(&stub)),
        artifact_limits: Some(LIMITS),
        ..TestServerOptions::default()
    })
    .await;
    for (label, plan, limit) in [
        ("cloud-free", None, Some(LIMITS.free.per_run)),
        (
            "cloud-canceled",
            Some(("canceled", pro_item())),
            Some(LIMITS.free.per_run),
        ),
        (
            "cloud-unpaid",
            Some(("unpaid", pro_item())),
            Some(LIMITS.free.per_run),
        ),
        (
            "cloud-pro",
            Some(("active", pro_item())),
            Some(LIMITS.pro.per_run),
        ),
        (
            "cloud-past-due",
            Some(("past_due", pro_item())),
            Some(LIMITS.pro.per_run),
        ),
        ("cloud-enterprise", Some(("active", deal_item())), None),
    ] {
        let (user, org, project) = org_with_project(&server, label).await;
        if let Some((status, item)) = plan {
            let subscription = format!("sub_{label}");
            insert_metered_plan(&server, &org, &subscription);
            stub.set_subscription(stub::cloud_plan(
                &subscription,
                status,
                item,
                &org.uuid.to_string(),
            ));
        }
        holds_limit(&server, &user, &project, limit).await;
    }
}

// Fails if a report or an upload whose plan cannot be read answers with the plan's subscription, by
// the plan or by Stripe's own error, or with the amount it alerts on, or if Stripe's error is not
// in the log and in 1 event for Sentry.
#[test]
fn an_unreadable_plan_is_in_no_answer() {
    const CAUSE: &str = "No such subscription: 'sub_unreadable'";
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to build the runtime");
    let log = LogCapture::default();
    let (_stub, server, user, project, report) = runtime.block_on(async {
        let stub = StripeStub::new(StubObjects::default()).await;
        let server = TestServer::new_with_options(TestServerOptions {
            cloud: Some(stripe_cloud(&stub)),
            artifact_limits: Some(LIMITS),
            log: Some(log.logger()),
            ..TestServerOptions::default()
        })
        .await;
        let (user, org, project) = org_with_project(&server, "unreadable-plan").await;
        let report = new_report(&server, &user, &project).await;
        insert_metered_plan(&server, &org, "sub_unreadable");
        diesel::update(schema::plan::table)
            .set((
                schema::plan::bare_metal_alert.eq(1),
                schema::plan::bare_metal_alert_amount.eq(4_823_917),
            ))
            .execute(&mut server.db_conn())
            .expect("Failed to set the alert");
        (stub, server, user, project, report)
    });

    let mut answers = Vec::new();
    let events = sentry::test::with_captured_events(|| {
        runtime.block_on(async {
            answers.push((
                "plan_not_found",
                start(&server, Some(&user.token), &project, report, "a.bin", 1).await,
            ));
            answers.push((
                "subscription_not_found",
                post_series(&server, &user, &project, 1).await,
            ));
        });
    });
    for (code, (status, body)) in &answers {
        assert_eq!(*status, StatusCode::NOT_FOUND, "{body}");
        assert!(body.contains(&format!("\"{code}\"")), "{body}");
        for private in ["sub_unreadable", "4823917"] {
            assert!(!body.contains(private), "{body}");
        }
    }
    let causes = events
        .iter()
        .flat_map(|event| event.exception.iter().filter_map(|e| e.value.as_deref()))
        .filter(|value| {
            value.starts_with("Failed to send billing request") && value.contains(CAUSE)
        })
        .count();
    assert_eq!((events.len(), causes), (2, 2), "{events:?}");
    let logged = log
        .lines()
        .iter()
        .filter(|line| line.contains(CAUSE))
        .count();
    assert_eq!(logged, 2, "{:?}", log.lines());
}

// Fails if a Self-Hosted organization's limit does not follow its license: Free without one,
// and no limit with one.
#[tokio::test(flavor = "multi_thread")]
async fn self_hosted_limits_follow_the_license() {
    let Fixture {
        server,
        user,
        project,
        org,
        ..
    } = limited("self-hosted").await;
    holds_limit(&server, &user, &project, Some(LIMITS.free.per_run)).await;
    server.license_org(&user, &org).await;
    holds_limit(&server, &user, &project, None).await;
}

// Fails if an unclaimed project's upload is taken, or refused without the way to claim it.
#[tokio::test(flavor = "multi_thread")]
async fn an_unclaimed_project_upload_is_refused_with_the_claim_message() {
    let server = TestServer::new_with_options(TestServerOptions {
        artifact_limits: Some(LIMITS),
        ..TestServerOptions::default()
    })
    .await;
    let now = server.context().clock.now();
    let (status, body) = send(
        None,
        server
            .client
            .post(server.api_url("/v0/run"))
            .json(&serde_json::json!({
                "project": "unclaimed-artifacts",
                "branch": "main",
                "testbed": "localhost",
                "start_time": now,
                "end_time": now,
                "results": [serde_json::json!({
                    "bench": [{ "measures": { "latency": { "value": 1.0 } } }]
                })
                .to_string()],
                "context": { "bencher.dev/v0/repo/name": "unclaimed-artifacts" },
            })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse");
    let project = TestProject {
        uuid: report.project.uuid,
        name: report.project.name.clone(),
        slug: report.project.slug.clone(),
    };
    let (status, body) = start(&server, None, &project, report.uuid, "a.bin", 1).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("Claim the project"), "{body}");
    assert!(
        body.contains(&format!("claim={}", report.project.organization)),
        "{body}"
    );
}

// Fails if the sweep leaves bytes no row holds after a crash between a row's delete and the
// delete of its bytes, if it deletes bytes a row holds or that an upload may still claim, or if
// any row is left pointing at missing bytes.
#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_removes_bytes_a_crash_leaked_and_never_bytes_a_row_holds() {
    let Fixture {
        server,
        clock,
        user,
        project,
        ..
    } = fixture("sweep").await;
    let leaked = b"leaked";
    let held = b"held";
    let first = new_report(&server, &user, &project).await;
    let second = new_report(&server, &user, &project).await;
    let leaked_artifact = upload(&server, &user, &project, first, "l.bin", leaked).await;
    upload(&server, &user, &project, second, "h.bin", held).await;

    // The crash: the row's delete commits, and the delete of its bytes never runs.
    diesel::delete(
        schema::artifact::table.filter(schema::artifact::uuid.eq(leaked_artifact.uuid.to_string())),
    )
    .execute(&mut server.db_conn())
    .expect("Failed to delete the row");
    assert!(stored(&server, project.uuid, leaked).await);

    // Bytes younger than an upload may be are kept, since an upload may still claim them.
    sweep_artifacts(server.log(), server.context()).await;
    assert!(stored(&server, project.uuid, leaked).await);

    // Once the bytes are older than any upload, nothing may claim them.
    clock.advance(
        2 * i64::try_from(server.context().oci_storage.upload_timeout()).expect("Timeout"),
    );
    sweep_artifacts(server.log(), server.context()).await;
    assert!(!stored(&server, project.uuid, leaked).await);
    assert!(stored(&server, project.uuid, held).await);

    // Every row that holds bytes still has them.
    let rows: Vec<(String, i64)> = schema::artifact::table
        .inner_join(schema::report::table.inner_join(schema::project::table))
        .filter(schema::artifact::evicted.is_null())
        .select((schema::artifact::digest, schema::artifact::size))
        .load(&mut server.db_conn())
        .expect("Failed to read the rows");
    assert_eq!(rows.len(), 1);
    for (row_digest, size) in rows {
        let digest = row_digest
            .parse::<bencher_oci_storage::Digest>()
            .expect("Invalid digest");
        assert!(
            server
                .context()
                .oci_storage
                .artifact_exists(&project.uuid, &digest, u64::try_from(size).expect("Size"))
                .await
                .expect("Failed to read the store")
        );
    }
}

// Fails if a private project's artifact goes to a reader with no access, if a public
// project's artifact goes to a caller with no credential or is refused to a signed-in user
// with no role, or if the list stops following the report's visibility.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_needs_a_credential_and_the_list_follows_the_report() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("visibility").await;
    let stranger = server
        .signup("Stranger", "artifacts-stranger@example.com")
        .await;
    let report = new_report(&server, &user, &project).await;
    let data = b"public";
    let artifact = upload(&server, &user, &project, report, "p.bin", data).await;

    // Public: the list needs no credential, and the download needs one, of anyone.
    assert_eq!(
        artifacts(&get_report(&server, None, &project, report).await),
        std::slice::from_ref(&artifact)
    );
    let (status, _, _) = download(&server, None, &project, report, artifact.uuid).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, bytes) = download(
        &server,
        Some(&stranger.token),
        &project,
        report,
        artifact.uuid,
    )
    .await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, &data[..]));

    // Private: only a reader of the report gets the bytes.
    set_visibility(&server, &project, Visibility::Private);
    let (status, _, _) = download(
        &server,
        Some(&stranger.token),
        &project,
        report,
        artifact.uuid,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = download(&server, None, &project, report, artifact.uuid).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, bytes) =
        download(&server, Some(&user.token), &project, report, artifact.uuid).await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, &data[..]));
}

// Fails if a project's soft delete or hard delete, or its organization's hard delete, leaves the
// bytes of its artifacts, or if a soft delete leaves a row that holds them.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_or_organization_delete_removes_its_artifact_bytes() {
    let Fixture {
        server,
        user,
        org,
        project,
        ..
    } = fixture("deletes").await;
    let hard = server
        .create_v0_project(&user, &org, "Artifacts deletes Hard Project")
        .await;
    let other_org = server
        .create_org(&user, "Artifacts deletes Other Org")
        .await;
    let other = server
        .create_v0_project(&user, &other_org, "Artifacts deletes Other Project")
        .await;
    for (target, data) in [(&project, b"soft"), (&hard, b"hard"), (&other, b"orgs")] {
        let report = new_report(&server, &user, target).await;
        upload(&server, &user, target, report, "f.bin", data).await;
        assert!(stored(&server, target.uuid, data).await);
    }

    for (path, project, data) in [
        (
            format!("/v0/projects/{}", slug(&project)),
            &project,
            b"soft",
        ),
        (
            format!("/v0/projects/{}?hard=true", slug(&hard)),
            &hard,
            b"hard",
        ),
        (
            format!("/v0/organizations/{}?hard=true", other_org.slug),
            &other,
            b"orgs",
        ),
    ] {
        let (status, body) = send(
            Some(&user.token),
            server.client.delete(server.api_url(&path)),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {body}");
        assert!(!stored(&server, project.uuid, data).await, "{path}");
    }
    let held: i64 = schema::artifact::table
        .filter(schema::artifact::evicted.is_null())
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count the rows");
    assert_eq!(held, 0);
}

// Fails if a server restart in the middle of an upload loses the bytes it committed, or if a
// finish sent again writes a second row.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_resumes_after_a_restart_and_a_finish_sent_again_returns_its_row() {
    let Fixture {
        server,
        clock,
        user,
        project,
        ..
    } = fixture("restart").await;
    let report = new_report(&server, &user, &project).await;
    let data = b"before after";
    let upload = started(&server, &user, &project, report, "r.bin", data.len()).await;
    let (first, rest) = data.split_at(7);
    let (status, body) = patch(&server, &user, &project, report, upload.upload, 0, first).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let server = server
        .restart(TestServerOptions {
            clock: Some(clock.clock()),
            ..TestServerOptions::default()
        })
        .await;
    assert_eq!(
        offset(&server, &user, &project, report, upload.upload).await,
        7
    );
    let (status, body) = patch(&server, &user, &project, report, upload.upload, 7, rest).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = finish(&server, &user, &project, report, upload.upload, data).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let artifact: JsonArtifact = serde_json::from_str(&body).expect("Failed to parse");
    let (status, body) = finish(&server, &user, &project, report, upload.upload, data).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        serde_json::from_str::<JsonArtifact>(&body).expect("Parse"),
        artifact
    );
    assert_eq!(
        artifacts(&get_report(&server, Some(&user.token), &project, report).await),
        [artifact]
    );
}

// Fails if a past due subscription loses its plan's total while Stripe retries the payment.
#[tokio::test(flavor = "multi_thread")]
async fn a_past_due_subscription_keeps_its_plan_total() {
    let stub = StripeStub::new(StubObjects::default()).await;
    let server = TestServer::new_with_options(TestServerOptions {
        cloud: Some(stripe_cloud(&stub)),
        artifact_limits: Some(LIMITS),
        ..TestServerOptions::default()
    })
    .await;
    let (user, org, project) = org_with_project(&server, "past-due-total").await;
    insert_metered_plan(&server, &org, "sub_past_due_total");
    stub.set_subscription(stub::cloud_plan(
        "sub_past_due_total",
        "past_due",
        pro_item(),
        &org.uuid.to_string(),
    ));
    let per_run = usize::try_from(LIMITS.pro.per_run).expect("Invalid limit");
    let runs = usize::try_from(LIMITS.pro.total)
        .expect("Invalid limit")
        .div_euclid(per_run);
    assert_eq!(
        evicted_after_runs(&server, &user, &project, runs + 1, per_run).await,
        1
    );
}

/// Uploads one file of `size` bytes in each of `runs` reports, and returns how many are evicted.
async fn evicted_after_runs(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    runs: usize,
    size: usize,
) -> usize {
    let mut reports = Vec::new();
    for run in 0..runs {
        let report = new_report(server, user, project).await;
        let data = vec![u8::try_from(run).expect("Invalid run"); size];
        upload(server, user, project, report, "run.bin", &data).await;
        reports.push(report);
    }
    let mut evicted = 0;
    for report in reports {
        let [artifact] = artifacts(&get_report(server, Some(&user.token), project, report).await)
            .try_into()
            .expect("Not 1 artifact");
        evicted += usize::from(artifact.evicted.is_some());
    }
    evicted
}

// Fails if an evicted row still counts toward the total, which evicts more rows each time the
// organization reaches it.
#[tokio::test(flavor = "multi_thread")]
async fn an_evicted_row_no_longer_counts_toward_the_total() {
    let Fixture {
        server,
        clock,
        user,
        project,
        ..
    } = limited("evicted-count").await;
    let per_run = usize::try_from(LIMITS.free.per_run).expect("Invalid limit");
    let runs = usize::try_from(LIMITS.free.total)
        .expect("Invalid limit")
        .div_euclid(per_run);
    let mut reports = Vec::new();
    // The total is reached twice, and each time only the oldest row goes.
    for run in 0..runs + 2 {
        let report = new_report(&server, &user, &project).await;
        let data = vec![b'a' + u8::try_from(run).expect("Invalid run"); per_run];
        upload(&server, &user, &project, report, "run.bin", &data).await;
        reports.push(report);
        clock.advance(1);
    }
    let mut evicted = Vec::new();
    for report in reports {
        let [artifact] = artifacts(&get_report(&server, Some(&user.token), &project, report).await)
            .try_into()
            .expect("Not 1 artifact");
        evicted.push(artifact.evicted.is_some());
    }
    let mut expected = vec![true, true];
    expected.resize(runs + 2, false);
    assert_eq!(evicted, expected);
}

/// A public project with 2 reports, and another organization's public project with 1.
struct Access {
    server: TestServer,
    user: TestUser,
    project: TestProject,
    report: ReportUuid,
    second: ReportUuid,
    other_user: TestUser,
    other_project: TestProject,
    other_report: ReportUuid,
}

async fn access(label: &str) -> Access {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture(label).await;
    let (other_user, _other_org, other_project) =
        org_with_project(&server, &format!("{label}-other")).await;
    let report = new_report(&server, &user, &project).await;
    let second = new_report(&server, &user, &project).await;
    let other_report = new_report(&server, &other_user, &other_project).await;
    Access {
        server,
        user,
        project,
        report,
        second,
        other_user,
        other_project,
        other_report,
    }
}

// Fails if an upload starts under a report or project that is not the caller's own, or for a
// caller of another organization or no caller.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_starts_only_under_the_callers_own_report_and_project() {
    let Access {
        server,
        user,
        project,
        report,
        other_user,
        other_project,
        other_report,
        ..
    } = access("access-start").await;

    let (status, body) = start(
        &server,
        Some(&other_user.token),
        &project,
        report,
        "a.bin",
        1,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = start(&server, None, &project, report, "a.bin", 1).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    let (status, body) = start(
        &server,
        Some(&user.token),
        &project,
        other_report,
        "a.bin",
        1,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    // The first user to sign up is the server admin, whom every project admits, so what refuses
    // this start is that the report is not the project's.
    let (status, body) = start(
        &server,
        Some(&user.token),
        &other_project,
        report,
        "a.bin",
        1,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

// Fails if an upload's chunks, status, cancel, finish, or download answer under a report or
// project that is not the upload's own, or to a caller of another organization.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_answers_only_under_its_own_report_and_project() {
    let Access {
        server,
        user,
        project,
        report,
        second,
        other_user,
        other_project,
        other_report,
    } = access("access-upload").await;
    let up = started(&server, &user, &project, report, "a.bin", 4).await;
    let (status, body) = patch(&server, &user, &project, second, up.upload, 0, b"abcd").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = send(
        Some(&user.token),
        server
            .client
            .get(upload_url(&server, &project, second, up.upload)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = send(
        Some(&user.token),
        server
            .client
            .delete(upload_url(&server, &project, second, up.upload)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = patch(
        &server,
        &other_user,
        &project,
        report,
        up.upload,
        0,
        b"abcd",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = patch(
        &server,
        &other_user,
        &other_project,
        other_report,
        up.upload,
        0,
        b"abcd",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = send(
        Some(&other_user.token),
        server
            .client
            .delete(upload_url(&server, &other_project, other_report, up.upload)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The upload went on through none of those.
    assert_eq!(offset(&server, &user, &project, report, up.upload).await, 0);
    let (status, body) = patch(&server, &user, &project, report, up.upload, 0, b"abcd").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = finish(&server, &user, &project, second, up.upload, b"abcd").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = finish(&server, &user, &project, report, up.upload, b"abcd").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let artifact: JsonArtifact = serde_json::from_str(&body).expect("Failed to parse");
    let (status, _, _) =
        download(&server, Some(&user.token), &project, second, artifact.uuid).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = download(
        &server,
        Some(&user.token),
        &other_project,
        other_report,
        artifact.uuid,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// Fails if a finish sent again after its bytes are in place, and before its row is written,
// cannot write the row, as after a restart or a failure in between.
#[tokio::test(flavor = "multi_thread")]
async fn a_finish_sent_again_after_its_bytes_are_in_place_writes_the_row() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("after-promote").await;
    let report = new_report(&server, &user, &project).await;
    let data = b"promoted";
    let up = started(&server, &user, &project, report, "p.bin", data.len()).await;
    let (status, body) = patch(&server, &user, &project, report, up.upload, 0, data).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The finish puts the bytes in place, and stops before the row.
    let storage = &server.context().oci_storage;
    let upload_id: bencher_oci_storage::UploadId =
        up.upload.to_string().parse().expect("Invalid upload ID");
    let session = storage
        .artifact_upload_session(&upload_id, &project.uuid)
        .await
        .expect("No session");
    let storage_digest: bencher_oci_storage::Digest = digest(data).parse().expect("Invalid digest");
    storage
        .complete_upload_body(
            session,
            bencher_oci_storage::UploadOwner::Unclaimed,
            &storage_digest,
            futures::stream::empty::<Result<_, std::io::Error>>(),
        )
        .await
        .expect("Failed to put the bytes in place");
    assert!(stored(&server, project.uuid, data).await);

    let (status, body) = finish(&server, &user, &project, report, up.upload, data).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let artifact: JsonArtifact = serde_json::from_str(&body).expect("Failed to parse");
    assert_eq!(
        artifacts(&get_report(&server, Some(&user.token), &project, report).await),
        std::slice::from_ref(&artifact)
    );
    // Once the row is written, the session is gone.
    assert!(
        matches!(
            storage
                .artifact_upload_session(&upload_id, &project.uuid)
                .await,
            Err(bencher_oci_storage::OciStorageError::UploadNotFound(_))
        ),
        "The session outlived its row"
    );
}

// Fails if 2 finishes of one upload at once answer anything but the same row.
#[tokio::test(flavor = "multi_thread")]
async fn two_finishes_at_once_answer_the_same_row() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("two-finishes").await;
    let report = new_report(&server, &user, &project).await;
    for run in 0..4u8 {
        let data = [b'f', run];
        let up = started(&server, &user, &project, report, "f.bin", data.len()).await;
        let (status, body) = patch(&server, &user, &project, report, up.upload, 0, &data).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (one, two) = tokio::join!(
            finish(&server, &user, &project, report, up.upload, &data),
            finish(&server, &user, &project, report, up.upload, &data),
        );
        assert_eq!(
            (one.0, two.0),
            (StatusCode::CREATED, StatusCode::CREATED),
            "{one:?} {two:?}"
        );
        let one: JsonArtifact = serde_json::from_str(&one.1).expect("Failed to parse");
        let two: JsonArtifact = serde_json::from_str(&two.1).expect("Failed to parse");
        assert_eq!(one, two);
    }
    assert_eq!(
        artifacts(&get_report(&server, Some(&user.token), &project, report).await).len(),
        4
    );
}

// Fails if an empty file is refused, or does not download as an empty file.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_file_is_stored_and_downloads_empty() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("empty").await;
    let report = new_report(&server, &user, &project).await;
    let up = started(&server, &user, &project, report, "empty.log", 0).await;
    let (status, body) = finish(&server, &user, &project, report, up.upload, b"").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let artifact: JsonArtifact = serde_json::from_str(&body).expect("Failed to parse");
    assert_eq!(u64::from(artifact.size), 0);
    assert_eq!(artifact.digest.as_ref(), digest(b""));
    assert!(stored(&server, project.uuid, b"").await);

    let resp = server
        .client
        .get(artifact_url(&server, &project, report, artifact.uuid))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(http::header::CONTENT_LENGTH)
            .map(|value| value.to_str().expect("Invalid header").to_owned())
            .as_deref(),
        Some("0")
    );
    assert_eq!(resp.bytes().await.expect("Failed to read").as_ref(), b"");
}

// Fails if a file name with letters past ASCII breaks the download, or reaches the browser in any
// form but its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_names_a_file_past_ascii_in_utf_8() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("utf-8-name").await;
    let report = new_report(&server, &user, &project).await;
    let artifact = upload(
        &server,
        &user,
        &project,
        report,
        "out/naïve \"run\".bin",
        b"x",
    )
    .await;
    let (status, disposition, _) =
        download(&server, Some(&user.token), &project, report, artifact.uuid).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        disposition.as_deref(),
        Some(
            "attachment; filename=\"na_ve _run_.bin\"; filename*=UTF-8''na%C3%AFve%20%22run%22.bin"
        )
    );
}

/// Whether the upload's session is still in storage.
async fn session_exists(server: &TestServer, project: &TestProject, upload: ArtifactUuid) -> bool {
    let upload_id: bencher_oci_storage::UploadId =
        upload.to_string().parse().expect("Invalid upload ID");
    server
        .context()
        .oci_storage
        .artifact_upload_session(&upload_id, &project.uuid)
        .await
        .map(|_session| true)
        .or_else(|error| {
            if let bencher_oci_storage::OciStorageError::UploadNotFound(_) = error {
                Ok(false)
            } else {
                Err(error)
            }
        })
        .expect("Failed to read the session")
}

// Fails if a failed write of the row ends the upload's session or deletes its bytes, so that the
// finish sent again cannot write the row.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_write_of_the_row_keeps_the_upload_for_the_finish_sent_again() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("failed-write").await;
    let report = new_report(&server, &user, &project).await;
    let data = b"kept for the retry";
    let up = started(&server, &user, &project, report, "k.bin", data.len()).await;
    let (status, body) = patch(&server, &user, &project, report, up.upload, 0, data).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The database refuses the row's insert, as a failed write does.
    diesel::sql_query(
        "CREATE TRIGGER refuse_artifact BEFORE INSERT ON artifact \
         BEGIN SELECT RAISE(ABORT, 'the test refuses the insert'); END",
    )
    .execute(&mut server.db_conn())
    .expect("Failed to make the trigger");
    let (status, body) = finish(&server, &user, &project, report, up.upload, data).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(session_exists(&server, &project, up.upload).await);
    assert!(stored(&server, project.uuid, data).await);

    diesel::sql_query("DROP TRIGGER refuse_artifact")
        .execute(&mut server.db_conn())
        .expect("Failed to drop the trigger");
    let (status, body) = finish(&server, &user, &project, report, up.upload, data).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let artifact: JsonArtifact = serde_json::from_str(&body).expect("Failed to parse");
    assert_eq!(
        artifacts(&get_report(&server, Some(&user.token), &project, report).await),
        std::slice::from_ref(&artifact)
    );
    assert!(!session_exists(&server, &project, up.upload).await);
}

// Fails if a finish sent again after its row is written leaves the upload's session, as a restart
// between the row and the end of the session leaves it.
#[tokio::test(flavor = "multi_thread")]
async fn a_finish_sent_again_after_its_row_ends_the_leftover_session() {
    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("leftover-session").await;
    let report = new_report(&server, &user, &project).await;
    let data = b"left over";
    let up = started(&server, &user, &project, report, "s.bin", data.len()).await;
    let (status, body) = patch(&server, &user, &project, report, up.upload, 0, data).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The finish puts the bytes in place and commits the row, and the restart comes before the
    // session ends.
    let storage = &server.context().oci_storage;
    let upload_id: bencher_oci_storage::UploadId =
        up.upload.to_string().parse().expect("Invalid upload ID");
    let session = storage
        .artifact_upload_session(&upload_id, &project.uuid)
        .await
        .expect("No session");
    let storage_digest: bencher_oci_storage::Digest = digest(data).parse().expect("Invalid digest");
    storage
        .complete_upload_body(
            session,
            bencher_oci_storage::UploadOwner::Unclaimed,
            &storage_digest,
            futures::stream::empty::<Result<_, std::io::Error>>(),
        )
        .await
        .expect("Failed to put the bytes in place");
    let mut conn = server.db_conn();
    let report_id: i32 = schema::report::table
        .filter(schema::report::uuid.eq(report.to_string()))
        .select(schema::report::id)
        .first(&mut conn)
        .expect("No report");
    diesel::insert_into(schema::artifact::table)
        .values((
            schema::artifact::uuid.eq(up.upload.to_string()),
            schema::artifact::report_id.eq(report_id),
            schema::artifact::iteration.eq(0),
            schema::artifact::path.eq("s.bin"),
            schema::artifact::kind.eq("bin"),
            schema::artifact::digest.eq(digest(data)),
            schema::artifact::size.eq(i64::try_from(data.len()).expect("Invalid size")),
            schema::artifact::created.eq(server.context().clock.now()),
        ))
        .execute(&mut conn)
        .expect("Failed to write the row");
    assert!(session_exists(&server, &project, up.upload).await);

    let (status, body) = finish(&server, &user, &project, report, up.upload, data).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(!session_exists(&server, &project, up.upload).await);
}

// Fails if a chunk of a file, or its finish, takes its part buffer from another owner's share than
// its organization's: the uploads of unclaimed projects hold the whole pool, so only an owner
// within its own share gets a buffer from them.
#[tokio::test]
async fn an_upload_ends_while_unclaimed_uploads_hold_the_pool() {
    use futures::StreamExt as _;

    let Fixture {
        server,
        user,
        project,
        ..
    } = fixture("shares").await;
    let report = new_report(&server, &user, &project).await;
    let data = b"shared";
    let up = started(&server, &user, &project, report, "s.bin", data.len()).await;
    let storage = &server.context().oci_storage;
    // More than the default 32 part buffers, and each sends a byte twice a second.
    let unclaimed = std::iter::repeat_with(|| async {
        let upload_id = storage
            .start_upload(&project.uuid)
            .await
            .expect("Failed to start");
        let session = storage
            .upload_session(&upload_id, &project.uuid)
            .await
            .expect("No session");
        let body = futures::stream::repeat(b"1").then(|byte| async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Ok::<_, std::io::Error>(byte.as_slice().into())
        });
        storage
            .append_upload_body(session, bencher_oci_storage::UploadOwner::Unclaimed, body)
            .await
    });
    let unclaimed = futures::future::join_all(unclaimed.take(48));
    let upload = async {
        // A part keeps its buffer for its first 30 seconds.
        tokio::time::sleep(std::time::Duration::from_secs(40)).await;
        let (status, body) = patch(&server, &user, &project, report, up.upload, 0, data).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = finish(&server, &user, &project, report, up.upload, data).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    };

    tokio::time::pause();
    let (unclaimed, upload) = (std::pin::pin!(unclaimed), std::pin::pin!(upload));
    let ended = futures::future::select(unclaimed, upload);
    let ended = tokio::time::timeout(std::time::Duration::from_mins(2), ended).await;
    tokio::time::resume();

    assert!(
        matches!(ended, Ok(futures::future::Either::Right(_))),
        "The upload waits for the unclaimed ones"
    );
}
