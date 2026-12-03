#![cfg(feature = "plus")]
#![expect(
    unused_crate_dependencies,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for the repositories inside a project: `/v2/{project}/{name}/...`.

use bencher_api_tests::oci::{compute_digest, create_oci_manifest, oci_error_codes};
use bencher_api_tests::{TestProject, TestServer, TestUser, helpers::grant_project_role};
use bencher_json::{InviteSecret, RunnerUuid};
use bencher_rbac::project::Role;
use bencher_token::OciAction;
use http::{Method, StatusCode};

// Each repository of a project pushes and pulls its own image
#[tokio::test]
async fn repositories_push_and_pull() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "pushpull").await;
    let token = server.oci_pull_push_token(&user, &project);
    let api = format!("{}/api", project.slug);
    let client = format!("{}/client", project.slug);

    let api_digest = push_image(&server, &api, &token, "api", "pr-123").await;
    let client_digest = push_image(&server, &client, &token, "client", "v1").await;
    assert_ne!(api_digest, client_digest);

    let (status, digest) = get_manifest(&server, &api, "pr-123", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(digest.as_deref(), Some(api_digest.as_str()));
    let (status, digest) = get_manifest(&server, &client, "v1", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(digest.as_deref(), Some(client_digest.as_str()));

    // A tag of one repository is not a tag of another, nor of the project's own repository
    let (status, _digest) = get_manifest(&server, &client, "pr-123", &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _digest) = get_manifest(&server, project.slug.as_ref(), "pr-123", &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// The same tag in 2 repositories resolves to each repository's own image, and each lists its own tags
#[tokio::test]
async fn repositories_have_their_own_tags() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "tags").await;
    let token = server.oci_pull_push_token(&user, &project);
    let api = format!("{}/api", project.slug);
    let client = format!("{}/client", project.slug);

    let api_v1 = push_image(&server, &api, &token, "api one", "v1").await;
    push_image(&server, &api, &token, "api two", "v2").await;
    let client_v1 = push_image(&server, &client, &token, "client one", "v1").await;
    push_image(&server, project.slug.as_ref(), &token, "own", "latest").await;

    let (_status, digest) = get_manifest(&server, &api, "v1", &token).await;
    assert_eq!(digest.as_deref(), Some(api_v1.as_str()));
    let (_status, digest) = get_manifest(&server, &client, "v1", &token).await;
    assert_eq!(digest.as_deref(), Some(client_v1.as_str()));

    assert_eq!(
        list_tags(&server, &api, &token).await,
        (api.clone(), vec!["v1".to_owned(), "v2".to_owned()])
    );
    assert_eq!(
        list_tags(&server, &client, &token).await,
        (client.clone(), vec!["v1".to_owned()])
    );
    assert_eq!(
        list_tags(&server, project.slug.as_ref(), &token).await,
        (project.slug.to_string(), vec!["latest".to_owned()])
    );
}

// A read by digest through any repository of the project finds the manifest
#[tokio::test]
async fn repositories_share_manifests_by_digest() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "shared").await;
    let token = server.oci_pull_push_token(&user, &project);
    let api = format!("{}/api", project.slug);
    let client = format!("{}/client", project.slug);

    let digest = push_image(&server, &api, &token, "shared", "v1").await;

    for repository in [client.as_str(), project.slug.as_ref()] {
        let (status, found) = get_manifest(&server, repository, &digest, &token).await;
        assert_eq!(status, StatusCode::OK, "{repository}");
        assert_eq!(found.as_deref(), Some(digest.as_str()), "{repository}");
    }
}

// A delete by digest removes only its repository's hold, and the last hold takes the manifest with it
#[tokio::test]
async fn repositories_delete_by_digest_keeps_other_holds() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "holds").await;
    let token = server.oci_pull_push_token(&user, &project);
    let postgres = format!("{}/postgres", project.slug);
    let baseline = format!("{}/baseline", project.slug);

    let digest = push_image(&server, &postgres, &token, "same image", "17").await;
    assert_eq!(
        push_image(&server, &baseline, &token, "same image", "v1").await,
        digest
    );

    assert_eq!(
        delete_manifest(&server, &postgres, &digest, &token).await,
        StatusCode::ACCEPTED
    );
    let (status, _digest) = get_manifest(&server, &postgres, "17", &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, found) = get_manifest(&server, &baseline, "v1", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found.as_deref(), Some(digest.as_str()));

    assert_eq!(
        delete_manifest(&server, &baseline, &digest, &token).await,
        StatusCode::ACCEPTED
    );
    let (status, _digest) = get_manifest(&server, &baseline, "v1", &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for repository in [postgres.as_str(), baseline.as_str(), project.slug.as_ref()] {
        let (status, _digest) = get_manifest(&server, repository, &digest, &token).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{repository}");
    }
}

// A manifest pushed by digest alone is held by its repository's link
#[tokio::test]
async fn repositories_delete_by_digest_keeps_a_push_by_digest() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "bydigest").await;
    let token = server.oci_pull_push_token(&user, &project);
    let api = format!("{}/api", project.slug);
    let client = format!("{}/client", project.slug);

    let digest = push_image(&server, &api, &token, "by digest", "v1").await;
    assert_eq!(
        push_image(&server, &client, &token, "by digest", &digest).await,
        digest
    );

    assert_eq!(
        delete_manifest(&server, &api, &digest, &token).await,
        StatusCode::ACCEPTED
    );
    let (status, found) = get_manifest(&server, &client, &digest, &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found.as_deref(), Some(digest.as_str()));
}

// A delete by tag removes only that repository's tag
#[tokio::test]
async fn repositories_delete_by_tag() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "bytag").await;
    let token = server.oci_pull_push_token(&user, &project);
    let api = format!("{}/api", project.slug);
    let client = format!("{}/client", project.slug);

    let digest = push_image(&server, &api, &token, "tagged", "v1").await;
    push_image(&server, &api, &token, "tagged", "v2").await;
    push_image(&server, &client, &token, "tagged", "v1").await;

    assert_eq!(
        delete_manifest(&server, &api, "v1", &token).await,
        StatusCode::ACCEPTED
    );

    assert_eq!(list_tags(&server, &api, &token).await.1, ["v2"]);
    assert_eq!(list_tags(&server, &client, &token).await.1, ["v1"]);
    let (status, found) = get_manifest(&server, &api, &digest, &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found.as_deref(), Some(digest.as_str()));
}

// A token is checked by the project of its repository
#[tokio::test]
async fn repositories_token_by_project() {
    let server = TestServer::new().await;
    let (user, project_a) = seed_project(&server, "token-a").await;
    let org = server.create_org(&user, "Repositories token-b Org").await;
    let project_b = server
        .create_project(&user, &org, "Repositories token-b")
        .await;
    let slug_a: &str = project_a.slug.as_ref();
    let slug_b: &str = project_b.slug.as_ref();
    let actions = [OciAction::Pull, OciAction::Push];

    // A token for A pushes and pulls every repository of A
    let token_a = server.oci_token(&user, slug_a, &actions);
    let digest = push_image(&server, &format!("{slug_a}/api"), &token_a, "a", "v1").await;
    let (status, _digest) = get_manifest(&server, &format!("{slug_a}/api"), "v1", &token_a).await;
    assert_eq!(status, StatusCode::OK);

    // A token for a repository of A covers every other repository of A
    let token_a_api = server.oci_token(&user, &format!("{slug_a}/api"), &actions);
    for repository in [format!("{slug_a}/client"), slug_a.to_owned()] {
        let (status, found) = get_manifest(&server, &repository, &digest, &token_a_api).await;
        assert_eq!(status, StatusCode::OK, "{repository}");
        assert_eq!(found.as_deref(), Some(digest.as_str()), "{repository}");
    }

    // A token for A never reaches B
    let token_b = server.oci_pull_push_token(&user, &project_b);
    push_image(&server, &format!("{slug_b}/api"), &token_b, "b", "v1").await;
    for token in [&token_a, &token_a_api] {
        let resp = server
            .client
            .get(server.api_url(&format!("/v2/{slug_b}/api/manifests/v1")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(oci_error_codes(resp).await, ["DENIED"]);

        let resp = server
            .client
            .post(server.api_url(&format!("/v2/{slug_b}/api/blobs/uploads")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(oci_error_codes(resp).await, ["DENIED"]);
    }
}

// The pull token minted for a job reads every repository of the job's project
#[tokio::test]
async fn repositories_runner_token_reads_the_project() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "runner").await;
    let token = server.oci_pull_push_token(&user, &project);
    let api_digest = push_image(
        &server,
        &format!("{}/api", project.slug),
        &token,
        "api",
        "v1",
    )
    .await;
    let client_digest = push_image(
        &server,
        &format!("{}/client", project.slug),
        &token,
        "client",
        "v1",
    )
    .await;

    let runner_uuid: RunnerUuid = "00000000-0000-4000-8000-000000000002"
        .parse()
        .expect("valid UUID");
    let uuid = project.uuid.to_string();
    let runner_token = server.oci_runner_pull_token(runner_uuid, &uuid);

    // The runner pulls `<project-uuid>@<digest>`
    for digest in [&api_digest, &client_digest] {
        let (status, found) = get_manifest(&server, &uuid, digest, &runner_token).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(found.as_deref(), Some(digest.as_str()));
    }
    for (name, digest) in [("api", &api_digest), ("client", &client_digest)] {
        let (status, found) =
            get_manifest(&server, &format!("{uuid}/{name}"), "v1", &runner_token).await;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert_eq!(found.as_deref(), Some(digest.as_str()), "{name}");
    }
}

// A token for a repository of project B, as a server that did not check it minted one, to a user
// with no permission on B reads and deletes nothing in B
#[tokio::test]
async fn repositories_unchecked_named_token_refused() {
    unchecked_token_refused("unchecked-named", |slug| format!("{slug}/api")).await;
}

// The same for a token for B's own repository
#[tokio::test]
async fn repositories_unchecked_own_token_refused() {
    unchecked_token_refused("unchecked-own", ToOwned::to_owned).await;
}

// A leader of the project's organization keeps every pull, push, and delete
#[tokio::test]
async fn repositories_leader_keeps_access() {
    let server = TestServer::new().await;
    let owner = server
        .signup("Repositories Owner", "repositories-owner@example.com")
        .await;
    let member = server
        .signup("Repositories Member", "repositories-member@example.com")
        .await;
    let org = server.create_org(&owner, "Repositories member Org").await;
    let project = server
        .create_project(&owner, &org, "Repositories member")
        .await;
    let invite = server.invite(&owner, &org, member.email.as_ref());
    accept_invite(&server, &member, &invite).await;
    let slug: &str = project.slug.as_ref();

    for repository in [format!("{slug}/api"), slug.to_owned()] {
        let token = token_endpoint(&server, &member, &repository).await;
        let digest = push_image(&server, &repository, &token, &repository, "v1").await;
        push_image(&server, &repository, &token, &repository, "v2").await;
        let layer = compute_digest(format!("{repository} layer").as_bytes());

        let (status, found) = get_manifest(&server, &repository, "v1", &token).await;
        assert_eq!(status, StatusCode::OK, "{repository}");
        assert_eq!(found.as_deref(), Some(digest.as_str()), "{repository}");
        let (status, _found) = get_manifest(&server, &repository, &digest, &token).await;
        assert_eq!(status, StatusCode::OK, "{repository}");
        assert_eq!(
            list_tags(&server, &repository, &token).await.1,
            ["v1", "v2"]
        );
        let blob = format!("/v2/{repository}/blobs/{layer}");
        assert_eq!(
            send(&server, Method::GET, &blob, &token).await.status(),
            StatusCode::OK,
            "{repository}"
        );

        assert_eq!(
            delete_manifest(&server, &repository, "v2", &token).await,
            StatusCode::ACCEPTED,
            "{repository}"
        );
        assert_eq!(
            delete_manifest(&server, &repository, &digest, &token).await,
            StatusCode::ACCEPTED,
            "{repository}"
        );
        assert_eq!(
            send(&server, Method::DELETE, &blob, &token).await.status(),
            StatusCode::ACCEPTED,
            "{repository}"
        );
        let (status, _found) = get_manifest(&server, &repository, &digest, &token).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{repository}");
    }
}

// A project's viewer, who cannot push, can neither pull nor delete with a token for it,
// and its developer, who can push, does both
#[tokio::test]
async fn repositories_viewer_refused_and_developer_kept() {
    let server = TestServer::new().await;
    let (owner, project) = seed_project(&server, "roles").await;
    let slug: &str = project.slug.as_ref();
    let owner_token = server.oci_pull_push_token(&owner, &project);
    let digest = push_image(&server, slug, &owner_token, "roles", "v1").await;
    let viewer = server
        .signup("Repositories Viewer", "repositories-viewer@example.com")
        .await;
    let developer = server
        .signup(
            "Repositories Developer",
            "repositories-developer@example.com",
        )
        .await;
    grant_project_role(&server, &viewer, slug, Role::Viewer);
    grant_project_role(&server, &developer, slug, Role::Developer);
    let actions = [OciAction::Pull, OciAction::Push];

    let token = server.oci_token(&viewer, slug, &actions);
    for (method, path) in [
        (Method::GET, format!("/v2/{slug}/manifests/v1")),
        (Method::DELETE, format!("/v2/{slug}/manifests/{digest}")),
    ] {
        let resp = send(&server, method.clone(), &path, &token).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(oci_error_codes(resp).await, ["DENIED"], "{method} {path}");
    }

    let token = server.oci_token(&developer, slug, &actions);
    let (status, found) = get_manifest(&server, slug, "v1", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found.as_deref(), Some(digest.as_str()));
    assert_eq!(
        delete_manifest(&server, slug, &digest, &token).await,
        StatusCode::ACCEPTED
    );
}

// A user's token pulls and deletes in an unclaimed project, as its push start allows any user
#[tokio::test]
async fn repositories_unclaimed_project_open_to_a_user() {
    let server = TestServer::new().await;
    let _admin = server
        .signup("Repositories Admin", "repositories-admin@example.com")
        .await;
    let user = server
        .signup("Repositories User", "repositories-unclaimed@example.com")
        .await;
    let repository = "repositories-unclaimed/api";
    let public_token = server.oci_public_token(repository, &[OciAction::Push]);
    let digest = push_image(&server, repository, &public_token, "unclaimed", "v1").await;

    let token = server.oci_token(&user, repository, &[OciAction::Pull, OciAction::Push]);
    let (status, found) = get_manifest(&server, repository, "v1", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found.as_deref(), Some(digest.as_str()));
    assert_eq!(list_tags(&server, repository, &token).await.1, ["v1"]);
    assert_eq!(
        delete_manifest(&server, repository, &digest, &token).await,
        StatusCode::ACCEPTED
    );
}

// A repository deeper than 1 name inside its project is refused with an OCI error
#[tokio::test]
async fn repositories_deeper_path_refused() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "deeper").await;
    let token = server.oci_pull_push_token(&user, &project);
    let slug: &str = project.slug.as_ref();

    for path in [
        format!("/v2/{slug}/a/b/manifests/v1"),
        format!("/v2/{slug}/a/b/tags/list"),
        format!("/v2/{slug}/a/b/blobs/uploads"),
    ] {
        let resp = server
            .client
            .get(server.api_url(&path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(oci_error_codes(resp).await, ["NAME_INVALID"], "{path}");
    }

    let resp = server
        .client
        .put(server.api_url(&format!("/v2/{slug}/a/b/manifests/v1")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body("{}")
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(oci_error_codes(resp).await, ["NAME_INVALID"]);
}

// A name outside the OCI path component grammar is refused with an OCI error
#[tokio::test]
async fn repositories_invalid_name_refused() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "invalid").await;
    let token = server.oci_pull_push_token(&user, &project);
    let slug: &str = project.slug.as_ref();

    for name in ["Api", "-api", "api-", "a..b", "_api"] {
        let path = format!("/v2/{slug}/{name}/tags/list");
        let resp = server
            .client
            .get(server.api_url(&path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(oci_error_codes(resp).await, ["NAME_INVALID"], "{path}");
    }
}

// A path that names no registry endpoint gets an OCI error
#[tokio::test]
async fn repositories_no_endpoint() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "noendpoint").await;
    let token = server.oci_pull_push_token(&user, &project);
    let slug: &str = project.slug.as_ref();

    for path in [
        format!("/v2/{slug}"),
        format!("/v2/{slug}/api"),
        format!("/v2/{slug}/api/nothing/here"),
        format!("/v2/{slug}/tags"),
    ] {
        let resp = server
            .client
            .get(server.api_url(&path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(oci_error_codes(resp).await, ["NAME_UNKNOWN"], "{path}");
    }

    // A method that the endpoint does not serve
    let resp = server
        .client
        .post(server.api_url(&format!("/v2/{slug}/api/manifests/v1")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(oci_error_codes(resp).await, ["UNSUPPORTED"]);
}

// A repository named like a storage key segment or a path keyword works,
// and holds only its own tags
#[tokio::test]
async fn repositories_reserved_names() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "reserved").await;
    let token = server.oci_pull_push_token(&user, &project);
    let slug: &str = project.slug.as_ref();

    let own = push_image(&server, slug, &token, "own", "own").await;
    let names = [
        "repositories",
        "tags",
        "links",
        "manifests",
        "blobs",
        "referrers",
        "uploads",
        "list",
    ];
    let mut digests = Vec::new();
    for name in names {
        let repository = format!("{slug}/{name}");
        let digest = push_image(&server, &repository, &token, name, name).await;
        digests.push(digest);
    }

    for (name, digest) in names.iter().zip(&digests) {
        let repository = format!("{slug}/{name}");
        assert_eq!(
            list_tags(&server, &repository, &token).await,
            (repository.clone(), vec![(*name).to_owned()]),
            "{repository}"
        );
        let (status, found) = get_manifest(&server, &repository, name, &token).await;
        assert_eq!(status, StatusCode::OK, "{repository}");
        assert_eq!(found.as_deref(), Some(digest.as_str()), "{repository}");
        let (status, _found) = get_manifest(&server, &repository, "own", &token).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{repository}");
    }
    assert_eq!(
        list_tags(&server, slug, &token).await,
        (slug.to_owned(), vec!["own".to_owned()])
    );
    let (_status, found) = get_manifest(&server, slug, "own", &token).await;
    assert_eq!(found.as_deref(), Some(own.as_str()));

    // A delete of the last hold in 1 of them leaves the others
    let tags = format!("{slug}/tags");
    assert_eq!(
        delete_manifest(&server, &tags, &digests[1], &token).await,
        StatusCode::ACCEPTED
    );
    let (status, _found) = get_manifest(&server, &tags, &digests[1], &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for (name, digest) in names
        .iter()
        .zip(&digests)
        .filter(|(name, _)| **name != "tags")
    {
        let (status, found) = get_manifest(&server, &format!("{slug}/{name}"), name, &token).await;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert_eq!(found.as_deref(), Some(digest.as_str()), "{name}");
    }
}

// A chunked upload through a repository lands in its project's blobs
#[tokio::test]
async fn repositories_chunked_upload() {
    let server = TestServer::new().await;
    let (user, project) = seed_project(&server, "chunked").await;
    let token = server.oci_pull_push_token(&user, &project);
    let repository = format!("{}/api", project.slug);
    let data = b"chunked repository blob";
    let digest = compute_digest(data);

    let resp = server
        .client
        .post(server.api_url(&format!("/v2/{repository}/blobs/uploads/")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let session = location(&resp);
    assert!(
        session.starts_with(&format!("/v2/{repository}/blobs/uploads/")),
        "{session}"
    );

    let resp = server
        .client
        .patch(server.api_url(&session))
        .header("Content-Type", "application/octet-stream")
        .body(data.to_vec())
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let session = location(&resp);

    let resp = server
        .client
        .put(server.api_url(&format!("{session}?digest={digest}")))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(location(&resp), format!("/v2/{repository}/blobs/{digest}"));

    for repository in [repository.as_str(), project.slug.as_ref()] {
        let resp = server
            .client
            .get(server.api_url(&format!("/v2/{repository}/blobs/{digest}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK, "{repository}");
        assert_eq!(resp.bytes().await.expect("body").as_ref(), data);
    }
}

#[expect(clippy::expect_used, reason = "test helper")]
fn location(resp: &reqwest::Response) -> String {
    resp.headers()
        .get(http::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .expect("Missing Location header")
        .to_owned()
}

async fn seed_project(server: &TestServer, name: &str) -> (TestUser, TestProject) {
    let user = server
        .signup(
            "Repositories User",
            &format!("repositories-{name}@example.com"),
        )
        .await;
    let org = server
        .create_org(&user, &format!("Repositories {name} Org"))
        .await;
    let project = server
        .create_project(&user, &org, &format!("Repositories {name}"))
        .await;
    (user, project)
}

/// Push a 1 layer image whose content comes from `seed`, under `reference`, and return its digest.
#[expect(clippy::expect_used, reason = "test helper")]
async fn push_image(
    server: &TestServer,
    repository: &str,
    token: &str,
    seed: &str,
    reference: &str,
) -> String {
    let config = server
        .upload_blob(repository, token, format!("{seed} config").as_bytes())
        .await;
    let layer = server
        .upload_blob(repository, token, format!("{seed} layer").as_bytes())
        .await;
    let manifest = create_oci_manifest(&config, &layer);
    let resp = server
        .client
        .put(server.api_url(&format!("/v2/{repository}/manifests/{reference}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(manifest.clone())
        .send()
        .await
        .expect("Manifest push failed");
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "push {repository}:{reference}"
    );
    let digest = compute_digest(manifest.as_bytes());
    assert_eq!(
        location(&resp),
        format!("/v2/{repository}/manifests/{digest}"),
        "push {repository}:{reference}"
    );
    digest
}

/// The status of a manifest GET, and the digest it returned
#[expect(clippy::expect_used, reason = "test helper")]
async fn get_manifest(
    server: &TestServer,
    repository: &str,
    reference: &str,
    token: &str,
) -> (StatusCode, Option<String>) {
    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{repository}/manifests/{reference}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let digest = resp
        .headers()
        .get("docker-content-digest")
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    if status == StatusCode::OK {
        let body = resp.bytes().await.expect("Failed to read body");
        assert_eq!(
            Some(compute_digest(&body)),
            digest,
            "{repository}:{reference}"
        );
    }
    (status, digest)
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn delete_manifest(
    server: &TestServer,
    repository: &str,
    reference: &str,
    token: &str,
) -> StatusCode {
    server
        .client
        .delete(server.api_url(&format!("/v2/{repository}/manifests/{reference}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed")
        .status()
}

/// The `name` and `tags` of a repository's tag list
#[expect(clippy::expect_used, reason = "test helper")]
async fn list_tags(server: &TestServer, repository: &str, token: &str) -> (String, Vec<String>) {
    let resp = server
        .client
        .get(server.api_url(&format!("/v2/{repository}/tags/list")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "tags of {repository}");
    let body: serde_json::Value = resp.json().await.expect("Invalid JSON");
    let name = body
        .get("name")
        .and_then(serde_json::Value::as_str)
        .expect("Missing name")
        .to_owned();
    let tags = body
        .get("tags")
        .and_then(serde_json::Value::as_array)
        .expect("Missing tags")
        .iter()
        .map(|tag| tag.as_str().expect("tag").to_owned())
        .collect();
    (name, tags)
}

/// A user with no permission on a project holds a token for `scope(project)`, as a server that
/// did not check it minted one. The token reads and deletes nothing in the project's repositories,
/// and the project's member still pulls the image.
async fn unchecked_token_refused<F>(name: &str, scope: F)
where
    F: FnOnce(&str) -> String,
{
    let server = TestServer::new().await;
    let (owner, project) = seed_project(&server, name).await;
    let slug: &str = project.slug.as_ref();
    let owner_token = server.oci_pull_push_token(&owner, &project);
    let named = format!("{slug}/api");
    let digest = push_image(&server, slug, &owner_token, "victim", "v1").await;
    assert_eq!(
        push_image(&server, &named, &owner_token, "victim", "v1").await,
        digest,
        "{named}"
    );
    let layer = compute_digest(b"victim layer");

    let outsider = server
        .signup(
            "Repositories Outsider",
            &format!("repositories-outsider-{name}@example.com"),
        )
        .await;
    let token = server.oci_token(&outsider, &scope(slug), &[OciAction::Pull, OciAction::Push]);

    for repository in [slug, named.as_str()] {
        for (method, path) in [
            (Method::GET, format!("/v2/{repository}/manifests/v1")),
            (Method::GET, format!("/v2/{repository}/tags/list")),
            (Method::GET, format!("/v2/{repository}/manifests/{digest}")),
            (Method::GET, format!("/v2/{repository}/blobs/{layer}")),
            (Method::DELETE, format!("/v2/{repository}/manifests/v1")),
            (
                Method::DELETE,
                format!("/v2/{repository}/manifests/{digest}"),
            ),
            (Method::DELETE, format!("/v2/{repository}/blobs/{layer}")),
            (Method::POST, format!("/v2/{repository}/blobs/uploads")),
        ] {
            let resp = send(&server, method.clone(), &path, &token).await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {path}");
            assert_eq!(oci_error_codes(resp).await, ["DENIED"], "{method} {path}");
        }
    }

    for repository in [slug, named.as_str()] {
        let (status, found) = get_manifest(&server, repository, "v1", &owner_token).await;
        assert_eq!(status, StatusCode::OK, "{repository}");
        assert_eq!(found.as_deref(), Some(digest.as_str()), "{repository}");
    }
    let blob = format!("/v2/{slug}/blobs/{layer}");
    assert_eq!(
        send(&server, Method::GET, &blob, &owner_token)
            .await
            .status(),
        StatusCode::OK,
        "{blob}"
    );
}

/// The member accepts the invitation to the organization
#[expect(clippy::expect_used, reason = "test helper")]
async fn accept_invite(server: &TestServer, member: &TestUser, invite: &InviteSecret) {
    let resp = server
        .client
        .post(server.api_url("/v0/auth/invite/accept"))
        .headers(server.fresh_session(member))
        .json(&serde_json::json!({"secret": invite.as_ref()}))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "accept the invitation");
}

/// A pull and push token for the repository from the token endpoint, with the user's API key
#[expect(clippy::expect_used, reason = "test helper")]
async fn token_endpoint(server: &TestServer, user: &TestUser, repository: &str) -> String {
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/auth/oci/token?scope=repository:{repository}:pull,push&service=localhost"
        )))
        .basic_auth(user.email.as_ref(), Some(&user.token))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "token for {repository}");
    let body: serde_json::Value = resp.json().await.expect("Invalid JSON");
    body.get("token")
        .and_then(serde_json::Value::as_str)
        .expect("Missing token")
        .to_owned()
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn send(server: &TestServer, method: Method, path: &str, token: &str) -> reqwest::Response {
    server
        .client
        .request(method, server.api_url(path))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed")
}
