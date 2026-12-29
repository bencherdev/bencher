#![cfg(feature = "plus")]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for the bandwidth that an organization's registry reads spend.

use bencher_api_tests::oci::{compute_digest, oci_error_codes};
use bencher_api_tests::{TestServer, bearer};
use bencher_json::system::config::JsonRateLimiting;
use bencher_schema::context::RateLimiting;
use http::{Method, StatusCode};

/// The bytes of the manifest that each server holds
const MANIFEST: usize = 100_000;

/// A bandwidth that the push of the manifest and 2 reads of it pass
const TWO_READS: usize = 250_000;

// GET /v2/{name}/referrers/{digest} - The descriptors listed spend the bandwidth
#[tokio::test]
async fn bandwidth_referrers_list() {
    let registry = Registry::new("referrers", TWO_READS).await;
    let path = format!("referrers/{}", registry.subject);

    assert_eq!(registry.reads_until_refused(Method::GET, &path).await, 2);
}

// GET /v2/{name}/referrers/{digest}?artifactType= - Descriptors that the filter drops spend it too
#[tokio::test]
async fn bandwidth_referrers_filter() {
    let registry = Registry::new("filter", TWO_READS).await;
    let path = format!("referrers/{}?artifactType=none", registry.subject);

    assert_eq!(registry.reads_until_refused(Method::GET, &path).await, 2);
}

// HEAD /v2/{name}/manifests/{reference} - The manifest that the server reads spends the bandwidth
#[tokio::test]
async fn bandwidth_manifest_head() {
    let registry = Registry::new("head", TWO_READS).await;

    assert_eq!(
        registry
            .reads_until_refused(Method::HEAD, "manifests/v1")
            .await,
        2
    );
}

// GET /v2/{name}/tags/list - The list spends the bandwidth
#[tokio::test]
async fn bandwidth_tags_list() {
    // The push leaves room for a few lists of 1 tag, each well under 100 bytes.
    let registry = Registry::new("tags", MANIFEST + 1_000).await;

    let reads = registry.reads_until_refused(Method::GET, "tags/list").await;

    assert!((1..=50).contains(&reads), "{reads} lists");
}

// /v2/{name}/blobs/uploads/{session_id} - Only a request with a session of the project learns that
// its organization is over the limit
#[tokio::test]
async fn bandwidth_upload_session() {
    let registry = Registry::new("session", TWO_READS).await;
    let start = registry
        .request(Method::POST, "blobs/uploads", &registry.push_token)
        .await;
    assert_eq!(start.status(), StatusCode::ACCEPTED);
    let session = start
        .headers()
        .get("docker-upload-uuid")
        .and_then(|session| session.to_str().ok())
        .expect("No session ID")
        .to_owned();
    registry
        .reads_until_refused(Method::GET, "manifests/v1")
        .await;

    for (session, status, code) in [
        (
            session.as_str(),
            StatusCode::TOO_MANY_REQUESTS,
            "TOOMANYREQUESTS",
        ),
        (
            "00000000-0000-4000-8000-000000000000",
            StatusCode::NOT_FOUND,
            "BLOB_UPLOAD_UNKNOWN",
        ),
    ] {
        for (method, query) in [
            (Method::PATCH, String::new()),
            (Method::PUT, format!("?digest={}", registry.subject)),
        ] {
            let path = format!("blobs/uploads/{session}{query}");
            let resp = registry.request(method.clone(), &path, "none").await;
            assert_eq!(resp.status(), status, "{method} {path}");
            assert_eq!(oci_error_codes(resp).await, [code], "{method} {path}");
        }
    }
}

// PATCH /v2/{name}/blobs/uploads/{session} - The bytes that the server stores again spend the
// bandwidth too, and a PUT that finishes the upload stores none again.
#[tokio::test]
async fn bandwidth_upload_appends() {
    let registry = Registry::new("appends", TWO_READS).await;
    let blob = vec![b'a'; MANIFEST];

    // The manifest and the blob leave room for 1 more request.
    let upload = registry.start_upload().await;
    let patch = registry.send(Method::PATCH, &upload, blob.clone()).await;
    assert_eq!(patch, StatusCode::ACCEPTED);
    let finish = format!("{upload}?digest={}", compute_digest(&blob));
    let put = registry.send(Method::PUT, &finish, Vec::new()).await;
    assert_eq!(put, StatusCode::CREATED);

    let upload = registry.start_upload().await;
    let patch = registry.send(Method::PATCH, &upload, vec![b'b'; 10]).await;
    assert_eq!(patch, StatusCode::ACCEPTED, "the finish spent nothing");

    let registry = Registry::new("again", TWO_READS).await;
    let upload = registry.start_upload().await;
    for body in [blob, vec![b'c'; 1]] {
        let patch = registry.send(Method::PATCH, &upload, body).await;
        assert_eq!(patch, StatusCode::ACCEPTED);
    }
    let patch = registry.send(Method::PATCH, &upload, vec![b'd'; 1]).await;
    assert_eq!(
        patch,
        StatusCode::TOO_MANY_REQUESTS,
        "the second stored the bytes of the first again"
    );
}

/// A server whose organizations may each move a set number of bytes, with one manifest pushed.
struct Registry {
    server: TestServer,
    project: String,
    token: String,
    push_token: String,
    /// The digest that the manifest refers to
    subject: String,
}

#[expect(clippy::expect_used, reason = "test helper")]
impl Registry {
    #[expect(clippy::indexing_slicing, reason = "test helper writing JSON")]
    async fn new(name: &str, bandwidth: usize) -> Self {
        let rate_limiting: JsonRateLimiting =
            serde_json::from_value(serde_json::json!({ "oci_bandwidth": { "free": bandwidth } }))
                .expect("Invalid rate limiting");
        let server = TestServer::new_with_rate_limiting(RateLimiting::from(rate_limiting)).await;
        let user = server
            .signup("Bandwidth User", &format!("bandwidth{name}@example.com"))
            .await;
        let org = server
            .create_org(&user, &format!("Bandwidth {name} Org"))
            .await;
        let project = server
            .create_project(&user, &org, &format!("Bandwidth {name} Project"))
            .await;
        let subject = compute_digest(b"subject");
        let mut manifest = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.index.v1+json",
            "manifests": [],
            "subject": {
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": subject,
                "size": 200
            },
            "annotations": { "note": "" }
        });
        let note = MANIFEST - manifest.to_string().len();
        manifest["annotations"]["note"] = "a".repeat(note).into();
        let push_token = server.oci_push_token(&user, &project);
        let resp = server
            .client
            .put(server.api_url(&format!("/v2/{}/manifests/v1", project.slug)))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&push_token),
            )
            .header("Content-Type", "application/vnd.oci.image.index.v1+json")
            .body(manifest.to_string())
            .send()
            .await
            .expect("Upload manifest failed");
        assert_eq!(resp.status(), StatusCode::CREATED, "the push fits");
        Self {
            token: server.oci_pull_token(&user, &project),
            project: project.slug.to_string(),
            server,
            push_token,
            subject,
        }
    }

    async fn request(&self, method: Method, path: &str, token: &str) -> reqwest::Response {
        let url = format!("/v2/{}/{path}", self.project);
        self.server
            .client
            .request(method, self.server.api_url(&url))
            .headers(bearer(token))
            .send()
            .await
            .expect("Request failed")
    }

    /// Starts an upload, and returns its path.
    async fn start_upload(&self) -> String {
        let resp = self
            .server
            .client
            .post(
                self.server
                    .api_url(&format!("/v2/{}/blobs/uploads/", self.project)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.push_token),
            )
            .send()
            .await
            .expect("Start upload failed");
        assert_eq!(resp.status(), StatusCode::ACCEPTED, "the upload starts");
        resp.headers()
            .get(http::header::LOCATION)
            .and_then(|location| location.to_str().ok())
            .expect("No upload location")
            .to_owned()
    }

    async fn send(&self, method: Method, path: &str, body: Vec<u8>) -> StatusCode {
        self.server
            .client
            .request(method, self.server.api_url(path))
            .body(body)
            .send()
            .await
            .expect("Request failed")
            .status()
    }

    /// Sends one request until it is refused for bandwidth, and returns how many were answered.
    #[expect(clippy::panic, reason = "test helper")]
    async fn reads_until_refused(&self, method: Method, path: &str) -> usize {
        for answered in 0..100 {
            let resp = self.request(method.clone(), path, &self.token).await;
            if resp.status() == StatusCode::TOO_MANY_REQUESTS {
                // A HEAD answer has no body to hold the error.
                if method != Method::HEAD {
                    assert_eq!(
                        oci_error_codes(resp).await,
                        ["TOOMANYREQUESTS"],
                        "the refusal of any other request over the limit"
                    );
                }
                return answered;
            }
            assert_eq!(resp.status(), StatusCode::OK, "{method} {path}");
        }
        panic!("{method} {path} spends no bandwidth");
    }
}
