#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::literal_string_with_formatting_args,
    clippy::tests_outside_test_module,
    reason = "integration test file, whose paths are templates"
)]
//! Every list that takes a search reads it by the same rule.

use std::collections::BTreeSet;

use bencher_api_tests::{
    TestServer, TestUser,
    helpers::{grant_organization_role, seed_token},
};
use bencher_json::JsonOpenApiSpec;
use bencher_rbac::organization::Role;
use http::StatusCode;
use serde_json::{Value, json};

/// The most bytes that a search holds.
const SEARCH_MAX_BYTES: usize = 1 << 10;

// Fails if a list takes `%` or `_` in a search for any text, if the case of a letter hides a row,
// if a row is not found by its slug or its UUID, if a search as long as the longest name is
// refused, if one of a byte more is taken, or if its refusal does not name the limit. Also fails if
// a list of the API's specification is not here.
#[tokio::test]
async fn every_list_reads_a_search_by_the_same_rule() {
    let server = TestServer::new().await;
    let admin = server.signup("Ada_Admin", "ada@example.com").await;
    let lists = seed(&server, &admin).await;
    assert_eq!(
        lists
            .iter()
            .map(|list| list.specified.to_owned())
            .filter(|path| !path.starts_with("/v0/console/"))
            .collect::<BTreeSet<_>>(),
        specified_lists(&server).await
    );

    let longest = "a".repeat(SEARCH_MAX_BYTES);
    let longer = "a".repeat(SEARCH_MAX_BYTES + 1);
    for List {
        specified,
        path,
        one,
        both,
    } in lists
    {
        for (search, found) in [(one, 1), (both, 2), (&longest, 0)] {
            let (code, body) = list(&server, &admin, &path, search).await;
            assert_eq!(code, StatusCode::OK, "{specified}: {body}");
            assert_eq!(rows(&body).len(), found, "{specified} {search}: {body}");
        }
        let (_, seeded) = list(&server, &admin, &path, both).await;
        for row in rows(&seeded) {
            let uuid = row["uuid"].as_str().expect("The row has no UUID");
            // A key, a token, and a plot have no slug.
            let slug = row.get("slug").and_then(Value::as_str);
            for search in slug.into_iter().chain([uuid]) {
                let (code, body) = list(&server, &admin, &path, &search.to_uppercase()).await;
                assert_eq!(code, StatusCode::OK, "{specified}: {body}");
                let found = rows(&body)
                    .iter()
                    .map(|row| &row["uuid"])
                    .collect::<Vec<_>>();
                assert_eq!(found, [uuid], "{specified} {search}: {body}");
            }
        }
        let (code, body) = list(&server, &admin, &path, &longer).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{specified}: {body}");
        assert!(
            body.to_string().contains("at most 1024 bytes"),
            "{specified}: {body}"
        );
    }
}

/// A list that holds 2 rows which a search tells apart.
struct List {
    /// Its path in the API's specification.
    specified: &'static str,
    path: String,
    /// A search that 1 row holds, and that both match where `%` or `_` stands for any text.
    one: &'static str,
    /// A search that both rows hold, but for the case of its letters.
    both: &'static str,
}

/// Every list with 2 rows, whose names differ in the characters that a `LIKE` pattern takes for
/// any text. No slug has those, so the slug of the first row is in no name.
async fn seed(server: &TestServer, admin: &TestUser) -> Vec<List> {
    let reader = server.signup("Ada Reader", "reader@example.com").await;
    let org = server.create_org(admin, "Acme").await;
    grant_organization_role(server, &reader, &org, Role::Leader);
    let project = server.create_project(admin, &org, "Acme").await;
    let within = |path: &str| {
        path.replace("{organization}", org.slug.as_ref())
            .replace("{project}", project.slug.as_ref())
            .replace("{user}", admin.slug.as_ref())
    };

    for name in ["100%_ready", "1000-ready"] {
        let named = json!({ "name": name });
        for path in [
            "/v0/organizations",
            "/v0/organizations/{organization}/projects",
            "/v0/projects/{project}/keys",
            "/v0/users/{user}/keys",
            "/v0/runners",
        ] {
            create(server, admin, &within(path), &named).await;
        }
        seed_token(server, admin, name);
        let spec = json!({
            "name": name,
            "os": "linux",
            "architecture": "x86_64",
            "cpu": 1,
            "memory": 1u64 << 30,
            "disk": 1u64 << 30,
        });
        create(server, admin, "/v0/specs", &spec).await;

        let mut plot = json!({
            "title": name,
            "lower_value": false,
            "upper_value": false,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 1,
        });
        for (dimension, new) in [
            ("branches", &named),
            ("testbeds", &named),
            ("benchmarks", &named),
            ("measures", &json!({ "name": name, "units": "ns" })),
        ] {
            let path = within(&format!("/v0/projects/{{project}}/{dimension}"));
            let created = create(server, admin, &path, new).await;
            plot[dimension] = json!([created["uuid"]]);
        }
        create(
            server,
            admin,
            &within("/v0/projects/{project}/plots"),
            &plot,
        )
        .await;
    }

    let users =
        ["/v0/users", "/v0/organizations/{organization}/members"].map(|path| (path, "ada_", "ADA"));
    let others = [
        "/v0/organizations",
        "/v0/organizations/{organization}/projects",
        "/v0/projects/{project}/keys",
        "/v0/users/{user}/keys",
        "/v0/users/{user}/tokens",
        "/v0/runners",
        "/v0/specs",
        "/v0/projects/{project}/branches",
        "/v0/projects/{project}/testbeds",
        "/v0/projects/{project}/benchmarks",
        "/v0/projects/{project}/measures",
        "/v0/projects/{project}/plots",
        "/v0/console/projects/{project}/branches",
        "/v0/console/projects/{project}/testbeds",
        "/v0/console/projects/{project}/benchmarks",
        "/v0/console/projects/{project}/measures",
    ]
    .map(|path| (path, "100%_REA", "READY"));
    users
        .into_iter()
        .chain(others)
        .map(|(specified, one, both)| List {
            specified,
            path: within(specified),
            one,
            both,
        })
        .collect()
}

async fn create(server: &TestServer, admin: &TestUser, path: &str, new: &Value) -> Value {
    let resp = server
        .client
        .post(server.api_url(path))
        .headers(server.fresh_session(admin))
        .json(new)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.json().await.expect("Failed to parse response");
    assert_eq!(status, StatusCode::CREATED, "{path}: {body}");
    body
}

/// The paths of the API's specification whose `GET` takes a search.
async fn specified_lists(server: &TestServer) -> BTreeSet<String> {
    let JsonOpenApiSpec(spec) = server
        .client
        .get(server.api_url("/v0/server/spec"))
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse response");
    spec["paths"]
        .as_object()
        .expect("The specification has no paths")
        .iter()
        .filter(|(_, path)| {
            path["get"]["parameters"]
                .as_array()
                .is_some_and(|parameters| {
                    parameters
                        .iter()
                        .any(|parameter| parameter["name"] == "search")
                })
        })
        .map(|(path, _)| path.clone())
        .collect()
}

async fn list(
    server: &TestServer,
    admin: &TestUser,
    path: &str,
    search: &str,
) -> (StatusCode, Value) {
    let resp = server
        .client
        .get(server.api_url(path))
        .query(&[("search", search)])
        .headers(server.fresh_session(admin))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    (status, resp.json().await.expect("Failed to parse response"))
}

/// The rows of a list: the whole answer, or the one array of a console's answer.
fn rows(body: &Value) -> &[Value] {
    body.as_array()
        .or_else(|| body.as_object()?.values().find_map(Value::as_array))
        .expect("The answer holds no rows")
}
