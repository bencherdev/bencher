#![cfg(feature = "plus")]
#![expect(
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for OCI referrers endpoint.

use std::collections::BTreeMap;

use bencher_api_tests::TestServer;
use bencher_api_tests::oci::{compute_digest, oci_error_codes};
use http::StatusCode;

/// Create a base manifest (the subject that will be referenced)
fn create_base_manifest(config_digest: &str) -> String {
    serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "application/vnd.oci.image.config.v1+json",
            "digest": config_digest,
            "size": 100
        },
        "layers": []
    })
    .to_string()
}

/// Create a referrer manifest that points to a subject
fn create_referrer_manifest(
    config_digest: &str,
    subject_digest: &str,
    artifact_type: &str,
) -> String {
    serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "artifactType": artifact_type,
        "config": {
            "mediaType": "application/vnd.oci.empty.v1+json",
            "digest": config_digest,
            "size": 2
        },
        "layers": [],
        "subject": {
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": subject_digest,
            "size": 200
        }
    })
    .to_string()
}

// GET /v2/{name}/referrers/{digest} - List referrers (empty)
#[tokio::test]
async fn referrers_list_empty() {
    let server = TestServer::new().await;
    let user = server
        .signup("Referrers User", "referrersempty@example.com")
        .await;
    let org = server.create_org(&user, "Referrers Org").await;
    let project = server
        .create_project(&user, &org, "Referrers Project")
        .await;

    let push_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Upload config blob and base manifest
    let config_digest = server
        .upload_blob(project_slug, &push_token, b"base config empty")
        .await;
    let base_manifest = create_base_manifest(&config_digest);
    let base_digest = compute_digest(base_manifest.as_bytes());

    let upload_resp = server
        .client
        .put(server.api_url(&format!("/v2/{}/manifests/base", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&push_token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(base_manifest)
        .send()
        .await
        .expect("Upload failed");
    assert_eq!(upload_resp.status(), StatusCode::CREATED);

    // List referrers (should be empty)
    let pull_token = server.oci_pull_token(&user, &project);
    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{}/referrers/{}", project_slug, base_digest)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);

    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");
    assert_eq!(body["schemaVersion"], 2);
    assert_eq!(body["mediaType"], "application/vnd.oci.image.index.v1+json");
    assert_eq!(body["manifests"], serde_json::json!([]));
}

// GET /v2/{name}/referrers/{digest} - List referrers with results
#[tokio::test]
async fn referrers_list_with_results() {
    let server = TestServer::new().await;
    let user = server
        .signup("ReferrersList User", "referrerslist@example.com")
        .await;
    let org = server.create_org(&user, "ReferrersList Org").await;
    let project = server
        .create_project(&user, &org, "ReferrersList Project")
        .await;

    let push_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Upload config blob and base manifest
    let base_config_digest = server
        .upload_blob(project_slug, &push_token, b"base config list")
        .await;
    let base_manifest = create_base_manifest(&base_config_digest);
    let base_digest = compute_digest(base_manifest.as_bytes());

    let upload_resp = server
        .client
        .put(server.api_url(&format!("/v2/{}/manifests/subject", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&push_token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(base_manifest)
        .send()
        .await
        .expect("Upload base failed");
    assert_eq!(upload_resp.status(), StatusCode::CREATED);

    // Upload config blob for referrer manifests
    let referrer_config_digest = server.upload_blob(project_slug, &push_token, b"{}").await;

    // Upload referrer manifests
    let artifact_types = [
        "application/vnd.example.sbom",
        "application/vnd.example.sig",
    ];
    for artifact_type in &artifact_types {
        let referrer =
            create_referrer_manifest(&referrer_config_digest, &base_digest, artifact_type);
        let resp = server
            .client
            .put(server.api_url(&format!(
                "/v2/{}/manifests/{}",
                project_slug,
                compute_digest(referrer.as_bytes())
            )))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&push_token),
            )
            .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
            .body(referrer)
            .send()
            .await
            .expect("Upload referrer failed");
        assert_eq!(resp.status(), StatusCode::CREATED);
    }

    // List referrers
    let pull_token = server.oci_pull_token(&user, &project);
    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{}/referrers/{}", project_slug, base_digest)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);

    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");
    let manifests = body["manifests"]
        .as_array()
        .expect("manifests should be array");
    assert_eq!(manifests.len(), 2);

    // Check artifact types are present
    let types: Vec<&str> = manifests
        .iter()
        .filter_map(|m| m["artifactType"].as_str())
        .collect();
    assert!(types.contains(&"application/vnd.example.sbom"));
    assert!(types.contains(&"application/vnd.example.sig"));
}

// GET /v2/{name}/referrers/{digest}?artifactType= - Filter by artifact type
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "integration test with sequential setup steps"
)]
async fn referrers_filter_by_artifact_type() {
    let server = TestServer::new().await;
    let user = server
        .signup("ReferrersFilter User", "referrersfilter@example.com")
        .await;
    let org = server.create_org(&user, "ReferrersFilter Org").await;
    let project = server
        .create_project(&user, &org, "ReferrersFilter Project")
        .await;

    let push_token = server.oci_push_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Upload config blob and base manifest
    let base_config_digest = server
        .upload_blob(project_slug, &push_token, b"base config filter")
        .await;
    let base_manifest = create_base_manifest(&base_config_digest);
    let base_digest = compute_digest(base_manifest.as_bytes());

    let upload_resp = server
        .client
        .put(server.api_url(&format!("/v2/{}/manifests/filter-subject", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&push_token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(base_manifest)
        .send()
        .await
        .expect("Upload base failed");
    assert_eq!(upload_resp.status(), StatusCode::CREATED);

    // Upload config blob for referrer manifests
    let referrer_config_digest = server.upload_blob(project_slug, &push_token, b"{}").await;

    // Upload referrer manifests with different artifact types
    let sbom_referrer = create_referrer_manifest(
        &referrer_config_digest,
        &base_digest,
        "application/vnd.example.sbom",
    );
    let sbom_resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/manifests/{}",
            project_slug,
            compute_digest(sbom_referrer.as_bytes())
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&push_token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(sbom_referrer)
        .send()
        .await
        .expect("Upload sbom referrer failed");
    assert_eq!(sbom_resp.status(), StatusCode::CREATED);

    let sig_referrer = create_referrer_manifest(
        &referrer_config_digest,
        &base_digest,
        "application/vnd.example.sig",
    );
    let sig_resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/manifests/{}",
            project_slug,
            compute_digest(sig_referrer.as_bytes())
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&push_token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(sig_referrer)
        .send()
        .await
        .expect("Upload sig referrer failed");
    assert_eq!(sig_resp.status(), StatusCode::CREATED);

    // Filter by SBOM artifact type
    let pull_token = server.oci_pull_token(&user, &project);
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/referrers/{}?artifactType=application/vnd.example.sbom",
            project_slug, base_digest
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);

    // Check OCI-Filters-Applied header
    let filters_applied = resp
        .headers()
        .get("oci-filters-applied")
        .expect("Missing OCI-Filters-Applied header")
        .to_str()
        .expect("Invalid header");
    assert_eq!(filters_applied, "artifactType");

    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");
    let manifests = body["manifests"]
        .as_array()
        .expect("manifests should be array");
    assert_eq!(manifests.len(), 1);
    assert_eq!(manifests[0]["artifactType"], "application/vnd.example.sbom");
}

// GET /v2/{name}/referrers/{digest} - Unauthenticated (should fail)
#[tokio::test]
async fn referrers_unauthenticated() {
    let server = TestServer::new().await;
    let user = server
        .signup("ReferrersUnauth User", "referrersunauth@example.com")
        .await;
    let org = server.create_org(&user, "ReferrersUnauth Org").await;
    let project = server
        .create_project(&user, &org, "ReferrersUnauth Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let fake_digest = "sha256:0000000000000000000000000000000000000000000000000000000000000000";

    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{}/referrers/{}", project_slug, fake_digest)))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(resp.headers().contains_key("www-authenticate"));
}

// GET /v2/{name}/referrers/{digest} - Invalid digest format
#[tokio::test]
async fn referrers_invalid_digest() {
    let server = TestServer::new().await;
    let user = server
        .signup("ReferrersInvalid User", "referrersinvalid@example.com")
        .await;
    let org = server.create_org(&user, "ReferrersInvalid Org").await;
    let project = server
        .create_project(&user, &org, "ReferrersInvalid Project")
        .await;

    let oci_token = server.oci_pull_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{}/referrers/invalid-digest", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// OPTIONS /v2/{name}/referrers/{digest} - CORS preflight
#[tokio::test]
async fn referrers_options() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .request(
            reqwest::Method::OPTIONS,
            server.api_url("/v2/test-project/referrers/sha256:abc123"),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().contains_key("access-control-allow-origin"));
}

// GET /v2/{name}/referrers/{digest} - Referrers for a non-existent subject should return empty list
#[tokio::test]
async fn referrers_nonexistent_subject() {
    let server = TestServer::new().await;
    let user = server
        .signup("ReferrersNoSubject User", "referrersnosubject@example.com")
        .await;
    let org = server.create_org(&user, "ReferrersNoSubject Org").await;
    let project = server
        .create_project(&user, &org, "ReferrersNoSubject Project")
        .await;

    let pull_token = server.oci_pull_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Query referrers for a digest that has never had any manifest uploaded
    let nonexistent_digest =
        "sha256:0000000000000000000000000000000000000000000000000000000000000000";

    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/referrers/{}",
            project_slug, nonexistent_digest
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);

    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");
    assert_eq!(body["schemaVersion"], 2);
    assert_eq!(body["mediaType"], "application/vnd.oci.image.index.v1+json");
    assert!(
        body["manifests"]
            .as_array()
            .expect("manifests should be array")
            .is_empty(),
        "Referrers for non-existent subject should return empty list"
    );
}

// DELETE /v2/{name}/manifests/{digest} - Verify referrer link cleanup
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "integration test with sequential setup steps"
)]
async fn referrers_cleanup_on_manifest_delete() {
    let server = TestServer::new().await;
    let user = server
        .signup("ReferrersCleanup User", "referrerscleanup@example.com")
        .await;
    let org = server.create_org(&user, "ReferrersCleanup Org").await;
    let project = server
        .create_project(&user, &org, "ReferrersCleanup Project")
        .await;

    let push_token = server.oci_push_token(&user, &project);
    let pull_token = server.oci_pull_token(&user, &project);
    let project_slug: &str = project.slug.as_ref();

    // Upload config blob and base manifest (the subject)
    let base_config_digest = server
        .upload_blob(project_slug, &push_token, b"base config cleanup")
        .await;
    let base_manifest = create_base_manifest(&base_config_digest);
    let base_digest = compute_digest(base_manifest.as_bytes());

    let upload_resp = server
        .client
        .put(server.api_url(&format!("/v2/{}/manifests/cleanup-subject", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&push_token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(base_manifest)
        .send()
        .await
        .expect("Upload base failed");
    assert_eq!(upload_resp.status(), StatusCode::CREATED);

    // Upload config blob for referrer manifest
    let referrer_config_digest = server.upload_blob(project_slug, &push_token, b"{}").await;

    // Upload a referrer manifest
    let referrer = create_referrer_manifest(
        &referrer_config_digest,
        &base_digest,
        "application/vnd.example.attestation",
    );
    let referrer_digest = compute_digest(referrer.as_bytes());

    let resp = server
        .client
        .put(server.api_url(&format!(
            "/v2/{}/manifests/{}",
            project_slug, referrer_digest
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&push_token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(referrer)
        .send()
        .await
        .expect("Upload referrer failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Verify the referrer appears in the list
    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{}/referrers/{}", project_slug, base_digest)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("List referrers failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");
    let manifests = body["manifests"]
        .as_array()
        .expect("manifests should be array");
    assert_eq!(manifests.len(), 1);
    assert_eq!(
        manifests[0]["artifactType"],
        "application/vnd.example.attestation"
    );

    // Delete the referrer manifest by digest
    let resp = server
        .client
        .delete(server.api_url(&format!(
            "/v2/{}/manifests/{}",
            project_slug, referrer_digest
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&push_token),
        )
        .send()
        .await
        .expect("Delete referrer failed");
    assert_eq!(resp.status(), StatusCode::ACCEPTED);

    // Verify the referrer is cleaned up from the list
    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{}/referrers/{}", project_slug, base_digest)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&pull_token),
        )
        .send()
        .await
        .expect("List referrers failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");
    let manifests = body["manifests"]
        .as_array()
        .expect("manifests should be array");
    assert!(
        manifests.is_empty(),
        "Referrer link should be cleaned up after manifest deletion"
    );
}

/// A project with one subject, and a referrer to it for each artifact type and annotation.
#[expect(clippy::expect_used, reason = "test helper")]
async fn seed_referrers(
    server: &TestServer,
    name: &str,
    referrers: impl IntoIterator<Item = (&'static str, String)>,
) -> Seeded {
    let user = server
        .signup("Referrers User", &format!("{name}@example.com"))
        .await;
    let org = server.create_org(&user, name).await;
    let project = server.create_project(&user, &org, name).await;
    let push_token = server.oci_push_token(&user, &project);
    let subject = compute_digest(name.as_bytes());
    let mut seeded = BTreeMap::new();
    for (artifact_type, note) in referrers {
        let referrer = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.index.v1+json",
            "artifactType": artifact_type,
            "manifests": [],
            "subject": {
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": subject,
                "size": 200
            },
            "annotations": { "note": note }
        })
        .to_string();
        let digest = compute_digest(referrer.as_bytes());
        let resp = server
            .client
            .put(server.api_url(&format!("/v2/{}/manifests/{digest}", project.slug)))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&push_token),
            )
            .header("Content-Type", "application/vnd.oci.image.index.v1+json")
            .body(referrer)
            .send()
            .await
            .expect("Upload referrer failed");
        assert_eq!(resp.status(), StatusCode::CREATED, "Upload referrer");
        seeded.insert(digest, artifact_type);
    }
    Seeded {
        path: format!("/v2/{}/referrers/{subject}", project.slug),
        token: server.oci_pull_token(&user, &project),
        referrers: seeded,
    }
}

struct Seeded {
    /// The path that lists the referrers
    path: String,
    token: String,
    /// The artifact type of each referrer, by digest
    referrers: BTreeMap<String, &'static str>,
}

/// One page of a referrers list
struct Page {
    digests: Vec<String>,
    bytes: usize,
    filters_applied: Option<String>,
}

/// Follows each page's `Link` from `path` to the last page.
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helper reading JSON"
)]
async fn pages(server: &TestServer, token: &str, path: &str) -> Vec<Page> {
    let mut pages = Vec::new();
    let mut next = Some(path.to_owned());
    while let Some(path) = next {
        let resp = server
            .client
            .get(server.api_url(&path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK, "GET {path}");
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .map(|value| value.to_str().expect("Invalid header").to_owned())
        };
        let filters_applied = header("oci-filters-applied");
        next = header("link").map(|link| {
            link.strip_prefix('<')
                .and_then(|link| link.strip_suffix(">; rel=\"next\""))
                .expect("The link names the next page")
                .to_owned()
        });
        let body = resp.bytes().await.expect("Failed to read response");
        let index: serde_json::Value =
            serde_json::from_slice(&body).expect("Failed to parse response");
        pages.push(Page {
            digests: index["manifests"]
                .as_array()
                .expect("manifests should be array")
                .iter()
                .filter_map(|manifest| manifest["digest"].as_str())
                .map(ToOwned::to_owned)
                .collect(),
            bytes: body.len(),
            filters_applied,
        });
        assert!(pages.len() <= 100, "the pages end");
    }
    pages
}

/// The most bytes that a client such as ORAS reads of one page
const CLIENT_LIMIT: usize = 4 * 1024 * 1024;

// GET /v2/{name}/referrers/{digest} - Referrers larger together than one page go out in pages
#[tokio::test]
async fn referrers_list_follow_pagination() {
    let server = TestServer::new().await;
    let seeded = seed_referrers(
        &server,
        "referrerspages",
        (0..6).map(|n| {
            (
                "application/vnd.example.sbom",
                format!("{n}").repeat(900_000),
            )
        }),
    )
    .await;

    let pages = pages(&server, &seeded.token, &seeded.path).await;

    for page in &pages {
        assert!(page.bytes <= CLIENT_LIMIT, "a page of {} bytes", page.bytes);
        assert_eq!(page.filters_applied, None);
    }
    let listed: Vec<String> = pages.into_iter().flat_map(|page| page.digests).collect();
    assert_eq!(
        listed,
        seeded.referrers.into_keys().collect::<Vec<_>>(),
        "every referrer is on one page, in digest order"
    );
}

// GET /v2/{name}/referrers/{digest} - A referrer larger than a page's budget has a page of its own
#[tokio::test]
async fn referrers_list_a_referrer_larger_than_a_page() {
    let server = TestServer::new().await;
    let seeded = seed_referrers(
        &server,
        "referrerslarge",
        ["a", "b"].map(|note| ("application/vnd.example.sbom", note.repeat(3_000_000))),
    )
    .await;

    let pages = pages(&server, &seeded.token, &seeded.path).await;

    let listed: Vec<Vec<String>> = pages.into_iter().map(|page| page.digests).collect();
    assert_eq!(
        listed,
        seeded
            .referrers
            .into_keys()
            .map(|digest| vec![digest])
            .collect::<Vec<_>>()
    );
}

// GET /v2/{name}/referrers/{digest}?artifactType= - The filter holds on every page
#[tokio::test]
async fn referrers_filter_follow_pagination() {
    // The query encodes each reserved character of the type
    const SBOM: &str = "application/vnd.example.sbom+json; v=1&2";
    let server = TestServer::new().await;
    let seeded = seed_referrers(
        &server,
        "referrersfilterpages",
        (0..6).map(|n| {
            let artifact_type = if n % 2 == 0 {
                SBOM
            } else {
                "application/vnd.example.sig"
            };
            (artifact_type, format!("{n}").repeat(900_000))
        }),
    )
    .await;

    let path = format!(
        "{}?artifactType=application%2Fvnd.example.sbom%2Bjson%3B%20v%3D1%262",
        seeded.path
    );
    let pages = pages(&server, &seeded.token, &path).await;

    assert!(pages.len() > 1, "the referrers do not fit in one page");
    for page in &pages {
        assert_eq!(page.filters_applied.as_deref(), Some("artifactType"));
    }
    let listed: Vec<String> = pages.into_iter().flat_map(|page| page.digests).collect();
    let sboms: Vec<String> = seeded
        .referrers
        .into_iter()
        .filter_map(|(digest, artifact_type)| (artifact_type == SBOM).then_some(digest))
        .collect();
    assert_eq!(listed, sboms);
}

// GET /v2/{name}/referrers/{digest}?last= - A cursor that is not a digest is refused
#[tokio::test]
async fn referrers_invalid_last_cursor() {
    let server = TestServer::new().await;
    let seeded = seed_referrers(&server, "referrerscursor", []).await;

    let resp = server
        .client
        .get(server.api_url(&format!("{}?last=latest", seeded.path)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&seeded.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(oci_error_codes(resp).await, ["DIGEST_INVALID"]);
}
