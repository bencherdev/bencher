#![cfg(feature = "plus")]
#![expect(
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    clippy::too_many_lines,
    clippy::decimal_literal_representation,
    reason = "integration test file"
)]
//! Integration tests for OCI upload session endpoints.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use bencher_api_tests::oci::{compute_digest, oci_error_codes};
use bencher_api_tests::raw::{BODIES_AT_ONCE, on_paused_time, read_answer, trickle};
use bencher_api_tests::{TestServer, TestUser};
use bencher_token::OciAction;
use http::{Method, StatusCode};
use tokio::io::AsyncWriteExt as _;

/// Helper to extract session ID from Location header
fn extract_session_id(location: &str) -> Option<String> {
    // Location format: /v2/{name}/blobs/uploads/{session_id}
    location.split('/').next_back().map(ToOwned::to_owned)
}

// GET /v2/{name}/blobs/uploads/{session_id} - Get upload status
#[tokio::test]
async fn upload_status() {
    let server = TestServer::new().await;
    let user = server
        .signup("Status User", "uploadstatus@example.com")
        .await;
    let org = server.create_org(&user, "Status Org").await;
    let project = server.create_project(&user, &org, "Status Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    assert_eq!(start_resp.status(), StatusCode::ACCEPTED);
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Check upload status (no auth needed - session ID is the auth)
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(resp.headers().contains_key("range"));
    assert!(resp.headers().contains_key("docker-upload-uuid"));
}

// PATCH /v2/{name}/blobs/uploads/{session_id} - Upload chunk
#[tokio::test]
async fn upload_chunk() {
    let server = TestServer::new().await;
    let user = server.signup("Chunk User", "uploadchunk@example.com").await;
    let org = server.create_org(&user, "Chunk Org").await;
    let project = server.create_project(&user, &org, "Chunk Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload a chunk
    let chunk_data = b"first chunk of data";
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk_data.to_vec())
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    assert!(resp.headers().contains_key("range"));

    // Check the range reflects the uploaded data
    let range = resp
        .headers()
        .get("range")
        .expect("Missing range header")
        .to_str()
        .expect("Invalid range header");
    assert!(range.contains(&format!("0-{}", chunk_data.len() - 1)));
}

// PATCH with a chunked body that breaks part way is the client's fault
#[tokio::test]
async fn upload_chunk_with_a_broken_body() {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    let server = TestServer::new().await;
    let user = server
        .signup("Broken User", "uploadbroken@example.com")
        .await;
    let org = server.create_org(&user, "Broken Org").await;
    let project = server.create_project(&user, &org, "Broken Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // One good chunk, then a chunk size line that is not hex
    let address = server
        .url
        .strip_prefix("http://")
        .expect("The test server speaks HTTP");
    let mut socket = tokio::net::TcpStream::connect(address)
        .await
        .expect("Failed to connect");
    socket
        .write_all(
            format!(
                "PATCH /v2/{}/blobs/uploads/{} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n10\r\n0123456789abcdef\r\nnot a chunk size\r\n",
                project_slug, session_id, address
            )
            .as_bytes(),
        )
        .await
        .expect("Failed to send");

    let mut status_line = String::new();
    BufReader::new(socket)
        .read_line(&mut status_line)
        .await
        .expect("Failed to read the response");
    assert!(
        status_line.starts_with("HTTP/1.1 400 "),
        "a broken body answers 400, not {status_line}"
    );
}

// PATCH with Content-Range header
#[tokio::test]
async fn upload_chunk_with_content_range() {
    let server = TestServer::new().await;
    let user = server.signup("Range User", "uploadrange@example.com").await;
    let org = server.create_org(&user, "Range Org").await;
    let project = server.create_project(&user, &org, "Range Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload first chunk
    let chunk1 = b"first chunk";
    let resp1 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", format!("0-{}", chunk1.len() - 1))
        .body(chunk1.to_vec())
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp1.status(), StatusCode::ACCEPTED);

    // Upload second chunk with correct range
    let chunk2 = b"second chunk";
    let start = chunk1.len();
    let end = start + chunk2.len() - 1;
    let resp2 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", format!("{}-{}", start, end))
        .body(chunk2.to_vec())
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp2.status(), StatusCode::ACCEPTED);
}

// PUT /v2/{name}/blobs/uploads/{session_id}?digest= - Complete upload
#[tokio::test]
async fn upload_complete() {
    let server = TestServer::new().await;
    let user = server
        .signup("Complete User", "uploadcomplete@example.com")
        .await;
    let org = server.create_org(&user, "Complete Org").await;
    let project = server.create_project(&user, &org, "Complete Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload chunk
    let chunk = b"complete upload test data";
    let _patch_resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk.to_vec())
        .send()
        .await
        .expect("Patch failed");

    // Complete the upload
    let digest = compute_digest(chunk);
    let resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id, digest
        )))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    assert!(resp.headers().contains_key("location"));
    assert!(resp.headers().contains_key("docker-content-digest"));
}

// PUT with additional data in body
#[tokio::test]
async fn upload_complete_with_final_chunk() {
    let server = TestServer::new().await;
    let user = server
        .signup("FinalChunk User", "uploadfinal@example.com")
        .await;
    let org = server.create_org(&user, "FinalChunk Org").await;
    let project = server
        .create_project(&user, &org, "FinalChunk Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload first chunk
    let chunk1 = b"first part ";
    let _patch_resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk1.to_vec())
        .send()
        .await
        .expect("Patch failed");

    // Complete with final chunk in body
    let chunk2 = b"second part";
    let mut full_data = Vec::new();
    full_data.extend_from_slice(chunk1);
    full_data.extend_from_slice(chunk2);
    let digest = compute_digest(&full_data);

    let resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id, digest
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk2.to_vec())
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
}

// PUT whose body stops, or fills a part of the upload too slowly: it answers 408 and keeps the
// session, so the client's resend of the same PUT, with the whole body, finishes the upload
#[tokio::test]
async fn upload_complete_resent_after_a_stalled_body() {
    const HALF: usize = 512 * 1024;
    /// How long a part may take to fill
    const PART: Duration = Duration::from_mins(5);

    let server = TestServer::new().await;
    let user = server
        .signup("Stalled User", "uploadstalled@example.com")
        .await;
    let org = server.create_org(&user, "Stalled Org").await;
    let project = server.create_project(&user, &org, "Stalled Project").await;
    let push_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();
    let upload = start_upload(&server, project_slug, &push_token).await;

    let blob: Vec<u8> = (0..=250u8).cycle().take(2 * HALF).collect();
    let (first_half, _) = blob.split_at(HALF);
    let digest = compute_digest(&blob);
    let put_path = format!("{upload}?digest={digest}");

    let ((status, body), took) =
        on_paused_time(async { read_answer(put_half(&server, &put_path, first_half).await).await })
            .await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    assert!(took < PART, "{took:?}");

    // At its pace, the body may go on, but its part may not.
    let ((status, body), took) = on_paused_time(async {
        let socket = put_half(&server, &put_path, first_half).await;
        trickle(socket, &[0; 1024], Duration::from_secs(1)).await
    })
    .await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    assert!(took >= PART, "{took:?}");

    // The client resends the same PUT, with the whole body, on a new connection
    let resp = server
        .client
        .put(server.api_url(&put_path))
        .body(blob.clone())
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // The digest holds the blob's bytes
    let pull_token = server.oci_pull_token(&user, &project);
    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{}/blobs/{}", project_slug, digest)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.bytes().await.expect("Failed to read body");
    assert_eq!(body.as_ref(), blob.as_slice());
}

// PUT whose body is still on its way beside too many others, of its client or of all of them: it
// answers 503 and keeps the session, so the client's resend of the same PUT finishes the
// upload
#[tokio::test]
async fn upload_complete_resent_after_a_refused_body() {
    /// Addresses that together hold all of the bodies on their way that the server takes.
    const OTHERS: [IpAddr; 2] = [
        IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2)),
    ];

    let server = TestServer::new().await;
    let user = server
        .signup("Refused User", "uploadrefused@example.com")
        .await;
    let org = server.create_org(&user, "Refused Org").await;
    let project = server.create_project(&user, &org, "Refused Project").await;
    let push_token = server.oci_push_token(&user, &project);
    let upload = start_upload(&server, project.slug.as_ref(), &push_token).await;
    let blob = b"both halves.";
    let (first_half, _) = blob.split_at(6);
    let put_path = format!("{upload}?digest={}", compute_digest(blob));

    for clients in [&[Ipv4Addr::LOCALHOST.into()][..], &OTHERS] {
        let _held: Vec<_> = clients
            .iter()
            .map(|client| server.hold_bodies(*client, BODIES_AT_ONCE))
            .collect();
        let (status, body) = read_answer(put_half(&server, &put_path, first_half).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    }

    finish_upload(&server, &upload, blob, blob).await;
}

/// Sends a PUT to `path` and the `first_half` of its body.
#[expect(clippy::expect_used, reason = "test helper sending a raw request")]
async fn put_half(server: &TestServer, path: &str, first_half: &[u8]) -> tokio::net::TcpStream {
    let put = format!("PUT {path}");
    let mut socket = server.send_head(&put, "", 2 * first_half.len()).await;
    socket.write_all(first_half).await.expect("Failed to send");
    socket
}

// PATCH whose body stops: it answers 408 and keeps the session and what it held before, so the
// client's resend of the same chunk goes on from there
#[tokio::test]
async fn upload_chunk_resent_after_a_stalled_body() {
    let server = TestServer::new().await;
    let user = server
        .signup("Stalled Chunk", "chunkstalled@example.com")
        .await;
    let org = server.create_org(&user, "Stalled Chunk Org").await;
    let project = server
        .create_project(&user, &org, "Stalled Chunk Project")
        .await;
    let push_token = server.oci_push_token(&user, &project);
    let upload = start_upload(&server, project.slug.as_ref(), &push_token).await;
    let patch = async |chunk: &'static [u8]| {
        let patched = server.client.patch(server.api_url(&upload)).body(chunk);
        let patched = patched.send().await.expect("Request failed");
        assert_eq!(patched.status(), StatusCode::ACCEPTED);
        let range = patched.headers().get(http::header::RANGE).cloned();
        range.expect("Missing range header")
    };
    assert_eq!(patch(b"first, ").await, "0-6");

    let ((status, body), took) = on_paused_time(async {
        let chunk = format!("PATCH {upload}");
        let mut socket = server.send_head(&chunk, "", 6).await;
        socket.write_all(b"sec").await.expect("Failed to send");
        read_answer(socket).await
    })
    .await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    assert!(took < Duration::from_mins(1), "{took:?}");

    assert_eq!(patch(b"second").await, "0-12");
    finish_upload(&server, &upload, b"first, second", b"").await;
}

// PUTs of one organization at once, over one HTTP/2 connection. The bytes of a request that waits
// for a part buffer stay in the connection's window and can keep the bytes of the others from
// arriving, so no request may wait while the pool has room for all of them
#[tokio::test(flavor = "multi_thread")]
async fn upload_blobs_at_once_over_one_http2_connection() {
    // Three quarters of the default 32 parts
    const UPLOADS: usize = 24;
    const SIZE: usize = 2 * 1024 * 1024;

    let server = TestServer::new().await;
    let user = server.signup("Http2 User", "uploadhttp2@example.com").await;
    let org = server.create_org(&user, "Http2 Org").await;
    let project = server.create_project(&user, &org, "Http2 Project").await;
    let push_token = server.oci_push_token(&user, &project);
    let client = reqwest::Client::builder()
        .http2_prior_knowledge()
        .build()
        .expect("Failed to build the client");
    // The first request opens the connection that the others share.
    client
        .get(server.api_url("/v2/"))
        .send()
        .await
        .expect("Request failed");

    let mut uploads = tokio::task::JoinSet::new();
    for n in 0..UPLOADS {
        let blob = vec![u8::try_from(n).expect("Too many uploads"); SIZE];
        let digest = compute_digest(&blob);
        let url = server.api_url(&format!(
            "/v2/{}/blobs/uploads?digest={digest}",
            project.slug
        ));
        let upload = client
            .put(url)
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&push_token),
            )
            .body(blob);
        uploads.spawn(upload.send());
    }
    let statuses: Vec<StatusCode> = uploads
        .join_all()
        .await
        .into_iter()
        .map(|resp| resp.expect("Request failed").status())
        .collect();

    assert_eq!(statuses, [StatusCode::CREATED; UPLOADS]);
}

// Uploads while the uploads of unclaimed projects hold every part buffer: all unclaimed projects
// have one share of the pool together, so they are past it and make room
#[tokio::test]
async fn upload_while_unclaimed_projects_hold_the_pool() {
    let server = TestServer::new().await;
    let user = server
        .signup("Unclaimed Shares", "unclaimedshares@example.com")
        .await;
    let trickling = [0, 1, 2, 3].map(|n| {
        let slug = format!("unclaimed-shares-{n}");
        let token = server.oci_public_token(&slug, &[OciAction::Push]);
        (slug, token)
    });

    upload_while_others_hold_the_pool(&server, &user, &trickling).await;
}

// Uploads while the uploads of another organization hold every part buffer: all of its projects
// have one share of the pool together, so they are past it and make room
#[tokio::test]
async fn upload_while_another_organization_holds_the_pool() {
    let server = TestServer::new().await;
    let user = server
        .signup("Claimed Shares", "claimedshares@example.com")
        .await;
    let org = server.create_org(&user, "Trickling Org").await;
    let mut trickling = Vec::new();
    for n in 0..4 {
        let project = server
            .create_project(&user, &org, &format!("Trickling {n}"))
            .await;
        let token = server.oci_push_token(&user, &project);
        trickling.push((project.slug.to_string(), token));
    }

    upload_while_others_hold_the_pool(&server, &user, &trickling).await;
}

/// Fills the default pool of 32 part buffers with uploads of 4 `others` that send 1 KiB twice a
/// second, and then uploads to a claimed project of its own organization in each way.
#[expect(clippy::expect_used, reason = "test helper with a deadline")]
async fn upload_while_others_hold_the_pool(
    server: &TestServer,
    user: &TestUser,
    others: &[(String, String)],
) {
    let org = server.create_org(user, "Upload Org").await;
    let project = server.create_project(user, &org, "Upload Project").await;
    let push_token = server.oci_push_token(user, &project);
    let slug: &str = project.slug.as_ref();
    let mut sockets = Vec::new();
    // In turns, so that each project holds a quarter of the pool, and then some more wait
    for _ in 0..12 {
        for (project, token) in others {
            sockets.push(start_trickle(server, project, token).await);
        }
    }

    tokio::time::pause();
    let done = AtomicBool::new(false);
    let trickle = async {
        while !done.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            for socket in &mut sockets {
                socket
                    .write_all(&[0; 1024])
                    .await
                    .expect("An upload that makes room goes on");
            }
        }
    };
    let uploads = async {
        // A part keeps its buffer for its first 30 seconds.
        tokio::time::sleep(Duration::from_secs(40)).await;
        tokio::time::timeout(Duration::from_mins(1), async {
            server.upload_blob(slug, &push_token, b"one PUT").await;

            let upload = start_upload(server, slug, &push_token).await;
            let patched = server
                .client
                .patch(server.api_url(&upload))
                .body("a PATCH")
                .send()
                .await
                .expect("Request failed");
            assert_eq!(
                patched.status(),
                StatusCode::ACCEPTED,
                "The PATCH stores its bytes"
            );
            finish_upload(server, &upload, b"a PATCH", b"").await;

            let upload = start_upload(server, slug, &push_token).await;
            finish_upload(server, &upload, b"a POST and a PUT", b"a POST and a PUT").await;
        })
        .await
        .expect("The uploads wait for the others");
        done.store(true, Ordering::SeqCst);
    };
    tokio::join!(uploads, trickle);
    tokio::time::resume();
}

/// Starts an upload, and returns its path.
#[expect(clippy::expect_used, reason = "test helper starting an upload")]
async fn start_upload(server: &TestServer, project: &str, token: &str) -> String {
    let start = server
        .client
        .post(server.api_url(&format!("/v2/{project}/blobs/uploads")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Start upload failed");
    let location = start.headers().get("location");
    location
        .and_then(|location| location.to_str().ok())
        .expect("Missing location header")
        .to_owned()
}

/// Finishes the upload at `path` as `blob`, with the last bytes of it.
#[expect(clippy::expect_used, reason = "test helper finishing an upload")]
async fn finish_upload(server: &TestServer, path: &str, blob: &[u8], last: &'static [u8]) {
    let finished = server
        .client
        .put(server.api_url(&format!("{path}?digest={}", compute_digest(blob))))
        .body(last)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(
        finished.status(),
        StatusCode::CREATED,
        "The PUT stores the blob"
    );
}

/// Starts an upload and sends the first byte of its 1 MiB, and leaves the others for the socket.
#[expect(clippy::expect_used, reason = "test helper sending a raw request")]
async fn start_trickle(server: &TestServer, project: &str, token: &str) -> tokio::net::TcpStream {
    let path = start_upload(server, project, token).await;
    let mut socket = server
        .send_head(&format!("PATCH {path}"), "", 1024 * 1024)
        .await;
    socket.write_all(b"1").await.expect("Failed to send");
    socket
}

// PUT with wrong digest (should fail)
#[tokio::test]
async fn upload_complete_wrong_digest() {
    let server = TestServer::new().await;
    let user = server
        .signup("WrongDigest User", "uploadwrongdigest@example.com")
        .await;
    let org = server.create_org(&user, "WrongDigest Org").await;
    let project = server
        .create_project(&user, &org, "WrongDigest Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload chunk
    let chunk = b"wrong digest test data";
    let _patch_resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk.to_vec())
        .send()
        .await
        .expect("Patch failed");

    // Complete with wrong digest
    let wrong_digest = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
    let resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id, wrong_digest
        )))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// PUT whose body breaks: it answers 400 and cancels the session
#[tokio::test]
async fn upload_complete_with_a_broken_body_cancels_the_session() {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    let server = TestServer::new().await;
    let user = server
        .signup("BrokenPut User", "uploadbrokenput@example.com")
        .await;
    let org = server.create_org(&user, "BrokenPut Org").await;
    let project = server
        .create_project(&user, &org, "BrokenPut Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // One good chunk, then a chunk size line that is not hex
    let digest = compute_digest(b"0123456789abcdef");
    let address = server
        .url
        .strip_prefix("http://")
        .expect("The test server speaks HTTP");
    let mut socket = tokio::net::TcpStream::connect(address)
        .await
        .expect("Failed to connect");
    socket
        .write_all(
            format!(
                "PUT /v2/{}/blobs/uploads/{}?digest={} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n10\r\n0123456789abcdef\r\nnot a chunk size\r\n",
                project_slug, session_id, digest, address
            )
            .as_bytes(),
        )
        .await
        .expect("Failed to send");
    let mut status_line = String::new();
    BufReader::new(socket)
        .read_line(&mut status_line)
        .await
        .expect("Failed to read the response");
    assert!(
        status_line.starts_with("HTTP/1.1 400 "),
        "a broken body answers 400, not {status_line}"
    );

    // The session is gone
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// DELETE /v2/{name}/blobs/uploads/{session_id} - Cancel upload
#[tokio::test]
async fn upload_cancel() {
    let server = TestServer::new().await;
    let user = server
        .signup("Cancel User", "uploadcancel@example.com")
        .await;
    let org = server.create_org(&user, "Cancel Org").await;
    let project = server.create_project(&user, &org, "Cancel Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Cancel the upload
    let resp = server
        .client
        .delete(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::ACCEPTED);

    // Verify it's cancelled (status should fail)
    let check_resp = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(check_resp.status(), StatusCode::NOT_FOUND);
}

// An upload belongs to the project that it was started in. Kills a request that finds it, or ends
// it, under the name of another project or of none.
#[tokio::test]
async fn upload_of_another_project() {
    const BLOB: &[u8] = b"the bytes of the upload";

    let server = TestServer::new().await;
    let user = server.signup("Own User", "uploadown@example.com").await;
    let org = server.create_org(&user, "Own Org").await;
    let project = server.create_project(&user, &org, "Own Project").await;
    let other = server.create_project(&user, &org, "Other Project").await;
    let token = server.oci_push_token(&user, &project);
    let upload = start_upload(&server, project.slug.as_ref(), &token).await;
    let session_id = extract_session_id(&upload).expect("Invalid location format");
    let digest = compute_digest(BLOB);

    for name in [other.slug.as_ref(), "missing-project"] {
        for (method, query) in [
            (Method::GET, String::new()),
            (Method::PATCH, String::new()),
            (Method::PUT, format!("?digest={digest}")),
            (Method::DELETE, String::new()),
        ] {
            let path = format!("/v2/{name}/blobs/uploads/{session_id}{query}");
            let resp = server
                .client
                .request(method.clone(), server.api_url(&path))
                .send()
                .await
                .expect("Request failed");
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{method} {path}");
            let codes = oci_error_codes(resp).await;
            assert_eq!(codes, ["BLOB_UPLOAD_UNKNOWN"], "{method} {path}");
        }
    }

    finish_upload(&server, &upload, BLOB, BLOB).await;
}

// Upload to a cancelled session should return 404
#[tokio::test]
async fn upload_to_cancelled_session() {
    let server = TestServer::new().await;
    let user = server
        .signup("Cancelled User", "uploadcancelled@example.com")
        .await;
    let org = server.create_org(&user, "Cancelled Org").await;
    let project = server
        .create_project(&user, &org, "Cancelled Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Cancel the upload
    let cancel_resp = server
        .client
        .delete(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .send()
        .await
        .expect("Cancel failed");
    assert_eq!(cancel_resp.status(), StatusCode::ACCEPTED);

    // Try to upload a chunk to the cancelled session
    let chunk = b"data after cancel";
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk.to_vec())
        .send()
        .await
        .expect("Request failed");

    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "Upload to cancelled session should return 404"
    );
}

// PATCH with malformed Content-Range (not parseable)
#[tokio::test]
async fn upload_malformed_content_range() {
    let server = TestServer::new().await;
    let user = server
        .signup("MalformedRange User", "uploadmalformedrange@example.com")
        .await;
    let org = server.create_org(&user, "MalformedRange Org").await;
    let project = server
        .create_project(&user, &org, "MalformedRange Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload with a completely unparseable Content-Range
    let chunk = b"some data";
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", "garbage-value")
        .body(chunk.to_vec())
        .send()
        .await
        .expect("Request failed");

    // Content-Range with completely unparseable values on both sides should be rejected
    assert_eq!(
        resp.status(),
        StatusCode::RANGE_NOT_SATISFIABLE,
        "Unparseable Content-Range should be rejected as malformed"
    );
}

// PATCH with Content-Range including "bytes " prefix (standard HTTP format)
#[tokio::test]
async fn upload_content_range_bytes_prefix() {
    let server = TestServer::new().await;
    let user = server
        .signup("BytesPrefix User", "uploadbytesprefix@example.com")
        .await;
    let org = server.create_org(&user, "BytesPrefix Org").await;
    let project = server
        .create_project(&user, &org, "BytesPrefix Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload with standard HTTP Content-Range format: "bytes 0-9/*"
    let chunk = b"0123456789";
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", format!("bytes 0-{}/*", chunk.len() - 1))
        .body(chunk.to_vec())
        .send()
        .await
        .expect("Request failed");

    assert_eq!(
        resp.status(),
        StatusCode::ACCEPTED,
        "Content-Range with 'bytes ' prefix should be accepted"
    );
}

// OPTIONS /v2/{name}/blobs/uploads/{session_id} - CORS preflight
#[tokio::test]
async fn upload_session_options() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .request(
            Method::OPTIONS,
            server.api_url("/v2/test-project/blobs/uploads/some-session-id"),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().contains_key("access-control-allow-origin"));
}

// PATCH with Content-Range where only end is unparseable (e.g., "0-abc") should return 416
#[tokio::test]
async fn upload_partial_content_range_bad_end() {
    let server = TestServer::new().await;
    let user = server
        .signup("BadEnd User", "uploadbadend@example.com")
        .await;
    let org = server.create_org(&user, "BadEnd Org").await;
    let project = server.create_project(&user, &org, "BadEnd Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload with partially unparseable Content-Range (valid start, invalid end)
    let chunk = b"some data";
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", "0-abc")
        .body(chunk.to_vec())
        .send()
        .await
        .expect("Request failed");

    assert_eq!(
        resp.status(),
        StatusCode::RANGE_NOT_SATISFIABLE,
        "Partially unparseable Content-Range (bad end) should return 416"
    );
}

// PATCH with Content-Range where only start is unparseable (e.g., "abc-10") should return 416
#[tokio::test]
async fn upload_partial_content_range_bad_start() {
    let server = TestServer::new().await;
    let user = server
        .signup("BadStart User", "uploadbadstart@example.com")
        .await;
    let org = server.create_org(&user, "BadStart Org").await;
    let project = server.create_project(&user, &org, "BadStart Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");

    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header");
    let session_id = extract_session_id(location).expect("Invalid location format");

    // Upload with partially unparseable Content-Range (invalid start, valid end)
    let chunk = b"some data";
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", "abc-10")
        .body(chunk.to_vec())
        .send()
        .await
        .expect("Request failed");

    assert_eq!(
        resp.status(),
        StatusCode::RANGE_NOT_SATISFIABLE,
        "Partially unparseable Content-Range (bad start) should return 416"
    );
}

// =============================================================================
// Concurrent Upload Tests
// =============================================================================

// Start 2 upload sessions to same repo, upload chunks via tokio::join!, complete both, verify both blobs exist
#[tokio::test]
async fn concurrent_uploads_different_sessions() {
    let server = TestServer::new().await;
    let user = server
        .signup("Concurrent User", "concurrentupload@example.com")
        .await;
    let org = server.create_org(&user, "Concurrent Org").await;
    let project = server
        .create_project(&user, &org, "Concurrent Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start two upload sessions
    let start1 = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload 1 failed");
    assert_eq!(start1.status(), StatusCode::ACCEPTED);
    let location1 = start1
        .headers()
        .get("location")
        .expect("Missing location header 1")
        .to_str()
        .expect("Invalid location header 1")
        .to_owned();
    let session_id1 = extract_session_id(&location1).expect("Invalid location format 1");

    let start2 = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload 2 failed");
    assert_eq!(start2.status(), StatusCode::ACCEPTED);
    let location2 = start2
        .headers()
        .get("location")
        .expect("Missing location header 2")
        .to_str()
        .expect("Invalid location header 2")
        .to_owned();
    let session_id2 = extract_session_id(&location2).expect("Invalid location format 2");

    // Upload chunks concurrently via tokio::join!
    let chunk1 = b"concurrent blob data one";
    let chunk2 = b"concurrent blob data two";

    let patch_url1 = server.api_url(&format!(
        "/v2/{}/blobs/uploads/{}",
        project_slug, session_id1
    ));
    let patch_url2 = server.api_url(&format!(
        "/v2/{}/blobs/uploads/{}",
        project_slug, session_id2
    ));

    let (patch_resp1, patch_resp2) = tokio::join!(
        server
            .client
            .patch(patch_url1)
            .header("Content-Type", "application/octet-stream")
            .body(chunk1.to_vec())
            .send(),
        server
            .client
            .patch(patch_url2)
            .header("Content-Type", "application/octet-stream")
            .body(chunk2.to_vec())
            .send()
    );

    assert_eq!(
        patch_resp1.expect("PATCH 1 failed").status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(
        patch_resp2.expect("PATCH 2 failed").status(),
        StatusCode::ACCEPTED
    );

    // Complete both uploads sequentially
    let digest1 = compute_digest(chunk1);
    let complete1 = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id1, digest1
        )))
        .send()
        .await
        .expect("Complete upload 1 failed");
    assert_eq!(complete1.status(), StatusCode::CREATED);

    let digest2 = compute_digest(chunk2);
    let complete2 = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id2, digest2
        )))
        .send()
        .await
        .expect("Complete upload 2 failed");
    assert_eq!(complete2.status(), StatusCode::CREATED);

    // Verify both blobs exist via HEAD
    let pull_token = server.oci_pull_token(&user, &project);

    let head1 = server
        .client
        .head(server.api_url(&format!("/v2/{}/blobs/{}", project_slug, digest1)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("HEAD blob 1 failed");
    assert_eq!(
        head1.status(),
        StatusCode::OK,
        "Blob 1 should exist after concurrent upload"
    );

    let head2 = server
        .client
        .head(server.api_url(&format!("/v2/{}/blobs/{}", project_slug, digest2)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("HEAD blob 2 failed");
    assert_eq!(
        head2.status(),
        StatusCode::OK,
        "Blob 2 should exist after concurrent upload"
    );
}

// =============================================================================
// Upload Session Expiration Tests
// =============================================================================

// Start a session, advance mock clock past timeout, start another session
// (triggers cleanup), then verify the first session is gone
#[tokio::test]
async fn upload_session_expired() {
    let base_time = chrono::Utc::now().timestamp();
    let mock_time = Arc::new(AtomicI64::new(base_time));
    let time_ref = mock_time.clone();
    let clock = bencher_oci_storage::Clock::Custom(Arc::new(move || {
        bencher_json::DateTime::try_from(time_ref.load(Ordering::Relaxed)).unwrap()
    }));

    // 1-second upload timeout
    let server = TestServer::new_with_clock(1, 1_073_741_824, clock).await;
    let user = server
        .signup("Expired User", "uploadexpired@example.com")
        .await;
    let org = server.create_org(&user, "Expired Org").await;
    let project = server.create_project(&user, &org, "Expired Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start session A (created_at = base_time)
    let start_a = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload A failed");
    assert_eq!(start_a.status(), StatusCode::ACCEPTED);
    let location_a = start_a
        .headers()
        .get("location")
        .expect("Missing location header A")
        .to_str()
        .expect("Invalid location header A")
        .to_owned();
    let session_id_a = extract_session_id(&location_a).expect("Invalid location format A");

    // A sweep passes over a session that a request uses, as the check of session A below does. So
    // each session B starts a sweep that has longer than the last before that check.
    let mut session_id_b = None;
    let mut cleaned_up = false;
    for doublings in 0..10 {
        // Advance mock clock past the 1-second timeout (no real sleep!)
        mock_time.fetch_add(2, Ordering::Relaxed);

        // Start session B (triggers spawn_stale_upload_cleanup which sees session A as stale)
        let start_b = server
            .client
            .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&oci_token),
            )
            .send()
            .await
            .expect("Start upload B failed");
        assert_eq!(start_b.status(), StatusCode::ACCEPTED);
        let location_b = start_b
            .headers()
            .get("location")
            .expect("Missing location header B")
            .to_str()
            .expect("Invalid location header B")
            .to_owned();
        session_id_b = extract_session_id(&location_b);

        tokio::time::sleep(Duration::from_millis(10 << doublings)).await;
        let check_a = server
            .client
            .get(server.api_url(&format!(
                "/v2/{}/blobs/uploads/{}",
                project_slug, session_id_a
            )))
            .send()
            .await
            .expect("Check session A failed");
        if check_a.status() == StatusCode::NOT_FOUND {
            cleaned_up = true;
            break;
        }
    }
    assert!(cleaned_up, "Expired session A should be cleaned up");

    // Session B should still be valid (204)
    let session_id_b = session_id_b.expect("Invalid location format B");
    let check_b = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id_b
        )))
        .send()
        .await
        .expect("Check session B failed");
    assert_eq!(
        check_b.status(),
        StatusCode::NO_CONTENT,
        "Session B should still be valid"
    );
}

// =============================================================================
// Max Body Size Tests
// =============================================================================

// Chunked upload cumulative exceeds max body size
#[tokio::test]
async fn chunked_upload_exceeds_max_body_size() {
    // max_body_size = 100 bytes
    let server = TestServer::new_with_limits(3600, 100).await;
    let user = server
        .signup("ChunkLimit User", "chunklimit@example.com")
        .await;
    let org = server.create_org(&user, "ChunkLimit Org").await;
    let project = server
        .create_project(&user, &org, "ChunkLimit Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header")
        .to_owned();
    let session_id = extract_session_id(&location).expect("Invalid location format");

    // First chunk: 60 bytes (within limit)
    let chunk1 = vec![0xAA; 60];
    let resp1 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk1)
        .send()
        .await
        .expect("Chunk 1 failed");
    assert_eq!(
        resp1.status(),
        StatusCode::ACCEPTED,
        "First 60-byte chunk should be accepted"
    );

    // Second chunk: 60 bytes (cumulative 120 > 100)
    let chunk2 = vec![0xBB; 60];
    let resp2 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk2)
        .send()
        .await
        .expect("Chunk 2 failed");
    assert_eq!(
        resp2.status(),
        StatusCode::PAYLOAD_TOO_LARGE,
        "Second chunk exceeding max body size should be rejected, got {}",
        resp2.status()
    );
}

// Session PUT whose body takes the upload past max body size: it answers 413
// and cancels the session
#[tokio::test]
async fn upload_complete_past_max_body_size_cancels_the_session() {
    // max_body_size = 100 bytes
    let server = TestServer::new_with_limits(3600, 100).await;
    let user = server.signup("PutLimit User", "putlimit@example.com").await;
    let org = server.create_org(&user, "PutLimit Org").await;
    let project = server.create_project(&user, &org, "PutLimit Project").await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header")
        .to_owned();
    let session_id = extract_session_id(&location).expect("Invalid location format");

    // First chunk: 60 bytes (within limit)
    let chunk1 = vec![0xAA; 60];
    let resp1 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk1.clone())
        .send()
        .await
        .expect("Chunk 1 failed");
    assert_eq!(resp1.status(), StatusCode::ACCEPTED);

    // The PUT's 60 bytes take the upload to 120 bytes, past 100
    let chunk2 = vec![0xBB; 60];
    let digest = compute_digest(&[chunk1, chunk2.clone()].concat());
    let resp2 = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id, digest
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk2)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp2.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // The session is gone
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// =============================================================================
// Storage Failure Injection Tests
// =============================================================================

// Upload complete after storage directory is deleted
#[tokio::test]
async fn upload_complete_after_storage_deleted() {
    let server = TestServer::new().await;
    let user = server
        .signup("StorageFail User", "storagefailupload@example.com")
        .await;
    let org = server.create_org(&user, "StorageFail Org").await;
    let project = server
        .create_project(&user, &org, "StorageFail Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload and patch a chunk
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header")
        .to_owned();
    let session_id = extract_session_id(&location).expect("Invalid location format");

    let chunk = b"data for storage failure test";
    let patch_resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk.to_vec())
        .send()
        .await
        .expect("Patch failed");
    assert_eq!(patch_resp.status(), StatusCode::ACCEPTED);

    // Delete the upload session's storage directory
    let upload_dir = server
        .db_path()
        .parent()
        .unwrap()
        .join("registry")
        .join("_uploads")
        .join(&session_id);
    tokio::fs::remove_dir_all(&upload_dir)
        .await
        .expect("Failed to delete upload storage directory");

    // Try to complete the upload - should fail
    let digest = compute_digest(chunk);
    let resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id, digest
        )))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// Verify that rejected data is never written to disk (size check before write)
#[tokio::test]
async fn chunked_upload_size_not_written_on_reject() {
    // max_body_size = 100 bytes
    let server = TestServer::new_with_limits(3600, 100).await;
    let user = server
        .signup("SizeReject User", "sizereject@example.com")
        .await;
    let org = server.create_org(&user, "SizeReject Org").await;
    let project = server
        .create_project(&user, &org, "SizeReject Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    assert_eq!(start_resp.status(), StatusCode::ACCEPTED);
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header")
        .to_owned();
    let session_id = extract_session_id(&location).expect("Invalid location format");

    // First chunk: 60 bytes (within limit)
    let chunk1 = vec![0xAA; 60];
    let resp1 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk1)
        .send()
        .await
        .expect("Chunk 1 failed");
    assert_eq!(
        resp1.status(),
        StatusCode::ACCEPTED,
        "First 60-byte chunk should be accepted"
    );

    // Second chunk: 60 bytes (cumulative 120 > 100, should be rejected)
    let chunk2 = vec![0xBB; 60];
    let resp2 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk2)
        .send()
        .await
        .expect("Chunk 2 failed");
    assert_eq!(
        resp2.status(),
        StatusCode::PAYLOAD_TOO_LARGE,
        "Second chunk exceeding max body size should be rejected, got {}",
        resp2.status()
    );

    // Verify the upload size is still 60 bytes (rejected data was NOT written)
    let status_resp = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .send()
        .await
        .expect("Status request failed");
    assert_eq!(status_resp.status(), StatusCode::NO_CONTENT);

    // The Range header reports the byte range written so far: "0-59" for 60 bytes
    let range = status_resp
        .headers()
        .get("range")
        .expect("Missing range header")
        .to_str()
        .expect("Invalid range header");
    assert_eq!(
        range, "0-59",
        "Upload size should still be 60 bytes (rejected data should not be written), got range: {range}"
    );
}

// =============================================================================
// StreamingBody / Large Upload Tests
// =============================================================================

// Large chunked upload chunk exceeds old 1 MB default but succeeds
#[tokio::test]
async fn chunked_upload_large_chunk() {
    let server = TestServer::new().await;
    let user = server
        .signup("LargeChunk User", "largechunk@example.com")
        .await;
    let org = server.create_org(&user, "LargeChunk Org").await;
    let project = server
        .create_project(&user, &org, "LargeChunk Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    assert_eq!(start_resp.status(), StatusCode::ACCEPTED);
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header")
        .to_owned();
    let session_id = extract_session_id(&location).expect("Invalid location format");

    // PATCH a 2 MiB chunk (exceeds old 1 MB default)
    let chunk_data = vec![0xEE; 2 * 1024 * 1024];
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .body(chunk_data.clone())
        .send()
        .await
        .expect("Chunk upload failed");

    assert_eq!(
        resp.status(),
        StatusCode::ACCEPTED,
        "Large chunk should be accepted with per-endpoint limit, got {}",
        resp.status()
    );

    // Complete upload with digest
    let digest = compute_digest(&chunk_data);
    let complete_resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id, digest
        )))
        .header("Content-Type", "application/octet-stream")
        .send()
        .await
        .expect("Complete upload failed");

    assert_eq!(
        complete_resp.status(),
        StatusCode::CREATED,
        "Upload completion should succeed"
    );

    // Verify blob exists via HEAD
    let pull_token = server.oci_pull_token(&user, &project);
    let head_resp = server
        .client
        .head(server.api_url(&format!("/v2/{}/blobs/{}", project_slug, digest)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("HEAD request failed");

    assert_eq!(head_resp.status(), StatusCode::OK);
}

// Large final chunk in upload complete succeeds
#[tokio::test]
async fn upload_complete_large_final_chunk() {
    let server = TestServer::new().await;
    let user = server
        .signup("LargeFinal User", "largefinal@example.com")
        .await;
    let org = server.create_org(&user, "LargeFinal Org").await;
    let project = server
        .create_project(&user, &org, "LargeFinal Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    assert_eq!(start_resp.status(), StatusCode::ACCEPTED);
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header")
        .to_owned();
    let session_id = extract_session_id(&location).expect("Invalid location format");

    // PUT complete with a 2 MiB body + digest query param
    let blob_data = vec![0xFF; 2 * 1024 * 1024];
    let digest = compute_digest(&blob_data);
    let resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}?digest={}",
            project_slug, session_id, digest
        )))
        .header("Content-Type", "application/octet-stream")
        .body(blob_data)
        .send()
        .await
        .expect("Complete upload failed");

    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "Large final chunk should succeed with per-endpoint limit, got {}",
        resp.status()
    );
}

// Content-Range validation with streaming - correct range accepted, wrong offset rejected
#[tokio::test]
async fn chunked_upload_content_range_validated_with_streaming() {
    let server = TestServer::new().await;
    let user = server
        .signup("RangeStream User", "rangestream@example.com")
        .await;
    let org = server.create_org(&user, "RangeStream Org").await;
    let project = server
        .create_project(&user, &org, "RangeStream Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    assert_eq!(start_resp.status(), StatusCode::ACCEPTED);
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header")
        .to_owned();
    let session_id = extract_session_id(&location).expect("Invalid location format");

    // PATCH first 2 MiB chunk with correct Content-Range
    let chunk1 = vec![0xAA; 2 * 1024 * 1024];
    let chunk1_len = chunk1.len();
    let resp1 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", format!("0-{}", chunk1_len - 1))
        .body(chunk1)
        .send()
        .await
        .expect("Chunk 1 failed");

    assert_eq!(
        resp1.status(),
        StatusCode::ACCEPTED,
        "First chunk with correct Content-Range should be accepted"
    );

    // PATCH second chunk with wrong start offset
    let chunk2 = vec![0xBB; 1024];
    let resp2 = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", format!("0-{}", 1023)) // wrong: starts at 0 instead of chunk1_len
        .body(chunk2)
        .send()
        .await
        .expect("Chunk 2 failed");

    assert_eq!(
        resp2.status(),
        StatusCode::RANGE_NOT_SATISFIABLE,
        "Wrong start offset should be rejected, got {}",
        resp2.status()
    );
}

// Content-Range end mismatch detected post-stream
#[tokio::test]
async fn chunked_upload_content_range_end_mismatch() {
    let server = TestServer::new().await;
    let user = server
        .signup("EndMismatch User", "endmismatch@example.com")
        .await;
    let org = server.create_org(&user, "EndMismatch Org").await;
    let project = server
        .create_project(&user, &org, "EndMismatch Project")
        .await;

    let oci_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Start an upload
    let start_resp = server
        .client
        .post(server.api_url(&format!("/v2/{}/blobs/uploads", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Start upload failed");
    assert_eq!(start_resp.status(), StatusCode::ACCEPTED);
    let location = start_resp
        .headers()
        .get("location")
        .expect("Missing location header")
        .to_str()
        .expect("Invalid location header")
        .to_owned();
    let session_id = extract_session_id(&location).expect("Invalid location format");

    // PATCH a chunk claiming more bytes than actually sent
    // Header says 0-9999 (10000 bytes) but body is only 100 bytes
    let chunk = vec![0xCC; 100];
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v2/{}/blobs/uploads/{}",
            project_slug, session_id
        )))
        .header("Content-Type", "application/octet-stream")
        .header("Content-Range", "0-9999")
        .body(chunk)
        .send()
        .await
        .expect("Chunk upload failed");

    assert_eq!(
        resp.status(),
        StatusCode::RANGE_NOT_SATISFIABLE,
        "Content-Range end mismatch should be rejected, got {}",
        resp.status()
    );
}
