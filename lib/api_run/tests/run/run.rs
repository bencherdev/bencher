//! Integration tests for run endpoint.
#![expect(
    clippy::decimal_literal_representation,
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]

use std::collections::BTreeSet;

use bencher_api_tests::TestServer;
#[cfg(feature = "plus")]
use bencher_api_tests::{helpers::seed_ci_token, oci::compute_digest};
use bencher_json::{
    BmfVersion, HeadIdempotencyKey, JsonProject, JsonProjectKeyCreated, JsonReport, JsonReports,
    project::report::{JsonReportWarning, ReportWarningAction, ReportWarningResource},
};
#[cfg(feature = "plus")]
use bencher_json::{
    JsonJob, JsonRunners, JsonSpec, project::threshold::MAX_ACTIVE_THRESHOLDS, runner::JsonJobs,
};
#[cfg(feature = "plus")]
use bencher_schema::model::runner::QueryJobCallback;
use bencher_schema::{MIGRATIONS, schema};
use diesel::{
    Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    connection::SimpleConnection as _,
};
use diesel_migrations::MigrationHarness as _;
use http::StatusCode;

// POST /v0/run - create a run with authentication
#[tokio::test]
async fn run_post_authenticated() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runauth@example.com").await;
    let org = server.create_org(&user, "Run Org").await;
    let project = server.create_v0_project(&user, &org, "Run Project").await;

    let project_slug: &str = project.slug.as_ref();
    let bmf_results = bmf_results();

    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results.to_string()]
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let _report: JsonReport = resp.json().await.expect("Failed to parse response");
}

// POST /v0/run - run with existing project creates branch/testbed as needed
#[tokio::test]
async fn run_post_creates_branch_testbed() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runcreate@example.com").await;
    let org = server.create_org(&user, "Run Create Org").await;
    let project = server
        .create_v0_project(&user, &org, "Auto Create Project")
        .await;

    let bmf_results = bmf_results();

    let project_slug: &str = project.slug.as_ref();
    // Run with new branch and testbed names that don't exist yet
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "feature-branch",
        "testbed": "new-testbed",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results.to_string()]
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // Should create the branch, testbed, and run successfully
    assert_eq!(resp.status(), StatusCode::CREATED);
}

// POST /v0/run - run without authentication (public run)
#[tokio::test]
async fn run_post_unauthenticated() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runpublic@example.com").await;
    let org = server.create_org(&user, "Public Run Org").await;
    let project = server
        .create_project(&user, &org, "Public Run Project")
        .await;

    let bmf_results = bmf_results();

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results.to_string()]
    });

    // Try without authentication - should fail for non-public project
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // The project's organization is claimed, so a run without auth is unauthorized.
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// POST /v0/run - Kills a refusal that leaves out a way in, in the log of a job where nobody has read
// the docs: for a claimed project, and for a new one that a claimed organization has the slug of.
#[tokio::test]
async fn a_run_with_no_credential_hears_each_way_in() {
    let server = TestServer::new().await;
    let user = server.signup("Ways In", "waysin@example.com").await;
    let org = server.create_org(&user, "Ways In Org").await;
    let project = server.create_project(&user, &org, "Ways In Project").await;
    let ci_access = if cfg!(feature = "plus") {
        " In GitHub Actions, the project can give the repository CI access, with the CLI v0.6.25 or later. The job then needs the permission `id-token: write`. Run none of your code in that job: run the benchmarks in another one."
    } else {
        ""
    };
    for slug in [project.slug.to_string(), org.slug.to_string()] {
        let resp = server
            .client
            .post(server.api_url("/v0/run"))
            .json(&serde_json::json!({
                "project": slug,
                "branch": "main",
                "testbed": "localhost",
                "start_time": "2024-01-01T00:00:00Z",
                "end_time": "2024-01-01T00:01:00Z",
                "results": [bmf_v1_results().to_string()],
                "context": { "bencher.dev/v0/repo/name": "Ways In" },
            }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{slug}");
        let error: serde_json::Value = resp.json().await.expect("Invalid error");
        assert_eq!(error["error_code"], "authentication_required", "{slug}");
        let message = error["message"].as_str().expect("No message");
        assert_eq!(
            message.lines().next(),
            Some(format!("This project ({slug}) has already been claimed. Provide an API key with `--key` or `BENCHER_API_KEY`, or sign in with `bencher auth login`.{ci_access}").as_str())
        );
    }
}

// POST /v0/run - an authenticated run whose claim finds its organization claimed by someone else
// since the run checked it is a conflict, not a failed credential
#[tokio::test]
async fn run_post_claim_of_an_organization_claimed_meanwhile_conflicts() {
    let server = TestServer::new().await;
    let user = server
        .signup("Claim User", "runclaimmeanwhile@example.com")
        .await;
    let project_slug = "claimed-meanwhile-project";
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_v1_results().to_string()],
        "context": { "bencher.dev/v0/repo/name": project_slug },
    });
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "an unclaimed project");

    server.claim_after_the_check().await;
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("Failed to read the response");
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("has already been claimed"), "{text}");
    assert_eq!(
        server.project_organization_roles(project_slug),
        0,
        "the refused claim wrote a role"
    );
}

// POST /v0/run - concurrent runs to a new project, named by its run context alone or by its slug,
// both create their report, and create the project once, in the user's organization
#[cfg(feature = "plus")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_post_at_once_creates_the_project_once() {
    use bencher_api_tests::helpers::projects;
    use bencher_json::OrganizationUuid;

    let server = TestServer::new().await;
    let _admin = server.signup("Admin", "runraceadmin@example.com").await;
    let user = server.signup("Race User", "runrace@example.com").await;
    let run = |project: Option<&str>| {
        let mut body = serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [bmf_v1_results().to_string()],
            "context": { "bencher.dev/v0/repo/name": "raced-run-project" }
        });
        if let Some(project) = project {
            body["project"] = project.into();
        }
        server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&body)
            .send()
    };

    for project in [None, Some("raced-named-project")] {
        let (first, second) = tokio::join!(run(project), run(project));
        for resp in [first, second] {
            let resp = resp.expect("Request failed");
            let status = resp.status();
            let body = resp.text().await.expect("Failed to read response");
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
    }

    assert_eq!(
        projects(&server),
        vec![
            (
                "raced-run-project".to_owned(),
                OrganizationUuid::from(user.uuid)
            ),
            ("raced-named-project".to_owned(), user.uuid.into())
        ]
    );
}

// POST /v0/run - runs at once of one repository on many machines, all queued on the writer before
// any of them makes its project, make a project for each machine, each with a name of its own
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_post_at_once_on_many_machines_creates_a_project_for_each() {
    const MACHINES: usize = 12;

    let server = TestServer::new().await;
    let user = server
        .signup("Machines User", "runmachines@example.com")
        .await;
    let run = |machine: usize| {
        server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({
                "branch": "main",
                "testbed": "localhost",
                "start_time": "2024-01-01T00:00:00Z",
                "end_time": "2024-01-01T00:01:00Z",
                "results": [bmf_v1_results().to_string()],
                "context": {
                    "bencher.dev/v0/repo/name": "my_repo",
                    "bencher.dev/v0/repo/hash": "0123456789abcdef0123456789abcdef01234567",
                    "bencher.dev/v0/testbed/fingerprint": format!("{machine:013}")
                }
            }))
    };

    let responses = server
        .send_behind_the_writer(vec![(0..MACHINES).map(run).collect()])
        .await;

    let names = responses
        .into_iter()
        .map(|(status, body)| {
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse response");
            report.project.name.to_string()
        })
        .collect::<BTreeSet<_>>();
    let expected = std::iter::once("my_repo".to_owned())
        .chain((1..MACHINES).map(|number| format!("my_repo ({number})")))
        .collect::<BTreeSet<_>>();
    assert_eq!(names, expected);
}

// POST /v0/run - concurrent runs by one user to an unclaimed project, both queued on the writer
// before either claims its organization, both create their report, and the user claims the
// organization once, as its only Leader
#[cfg(feature = "plus")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_post_at_once_by_a_user_claims_the_organization_once() {
    use bencher_api_tests::helpers::organization_roles;
    use bencher_json::organization::member::OrganizationRole;

    let server = TestServer::new().await;
    let _admin = server.signup("Admin", "runclaimoneadmin@example.com").await;
    let slug = "run-claimed-at-once";
    let organization = unclaimed_run_project(&server, slug).await;
    let user = server.signup("Claim User", "runclaimone@example.com").await;
    let run = |token: &str| {
        server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .json(&run_body(slug))
    };

    let responses = server
        .send_behind_the_writer(vec![vec![run(&user.token), run(&user.token)]])
        .await;

    for (status, body) in responses {
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    assert_eq!(
        organization_roles(&server, organization),
        vec![(user.uuid, OrganizationRole::Leader)]
    );
}

// POST /v0/run - two users race to claim the organization of an unclaimed project, the winner's run
// queued on the writer before the loser's. The winner claims it, as its only Leader. The loser, who
// leads only their own organization, is refused as on an organization claimed since its check.
#[cfg(feature = "plus")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_post_at_once_by_two_users_claims_the_organization_for_one() {
    use bencher_api_tests::helpers::organization_roles;
    use bencher_json::organization::member::OrganizationRole;

    let server = TestServer::new().await;
    let _admin = server.signup("Admin", "runclaimtwoadmin@example.com").await;
    let slug = "run-contested-claim";
    let organization = unclaimed_run_project(&server, slug).await;
    let winner = server.signup("Winner", "runclaimwinner@example.com").await;
    let loser = server.signup("Loser", "runclaimloser@example.com").await;
    let run = |token: &str| {
        server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .json(&run_body(slug))
    };

    let responses = server
        .send_behind_the_writer(vec![vec![run(&winner.token)], vec![run(&loser.token)]])
        .await;

    let statuses = responses
        .iter()
        .map(|(status, _)| *status)
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [StatusCode::CREATED, StatusCode::CONFLICT],
        "{responses:?}"
    );
    assert_eq!(
        organization_roles(&server, organization),
        vec![(winner.uuid, OrganizationRole::Leader)]
    );
}

/// Create an unclaimed project with an anonymous run, and return its organization.
#[cfg(feature = "plus")]
async fn unclaimed_run_project(server: &TestServer, slug: &str) -> bencher_json::OrganizationUuid {
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .json(&run_body(slug))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read response");
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let projects = bencher_api_tests::helpers::projects(server);
    let (_, organization) = projects
        .iter()
        .find(|(project, _)| project == slug)
        .expect("No unclaimed project");
    *organization
}

#[cfg(feature = "plus")]
fn run_body(slug: &str) -> serde_json::Value {
    serde_json::json!({
        "project": slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_v1_results().to_string()],
        "context": { "bencher.dev/v0/repo/name": slug }
    })
}

// POST /v0/run - a run made with a project key names that key on its report
#[tokio::test]
async fn run_post_with_a_project_key_names_the_key() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runkey@example.com").await;
    let org = server.create_org(&user, "Run Key Org").await;
    let project = server
        .create_v0_project(&user, &org, "Run Key Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/keys")))
        .headers(server.fresh_session(&user))
        .json(&serde_json::json!({ "name": "run-key" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let key: JsonProjectKeyCreated = resp.json().await.expect("Failed to parse response");

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(key.key.as_ref()),
        )
        .json(&serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [bmf_results().to_string()]
        }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");

    assert!(report.user.is_none());
    let named = report
        .project_key
        .map(|named| (named.uuid, named.name.as_ref().to_owned()));
    assert_eq!(named, Some((key.uuid, "run-key".to_owned())));
}

const CI_REPOSITORY: &str = "https://github.com/acme/widgets";
const CI_PULL_REQUEST: u64 = 8_675_309;

/// Post a run of the project whose context has these values, as `credential`, and get its answer.
async fn post_run_in_ci(
    server: &TestServer,
    project: &str,
    credential: Option<&str>,
    context: &serde_json::Value,
) -> String {
    let mut request = server
        .client
        .post(server.api_url("/v0/run"))
        .json(&serde_json::json!({
            "project": project,
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [bmf_v1_results().to_string()],
            "bmf_version": 1,
            "context": context,
        }));
    if let Some(credential) = credential {
        request = request.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(credential),
        );
    }
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("Failed to read the response");
    assert_eq!(status, StatusCode::CREATED, "{text}");
    text
}

// POST /v0/run - a run stores the repository and the pull request that its context names, whoever
// sends it. Kills: a run that stores neither, a bad value that fails the run, a password that is
// stored, and a run with neither that stores anything but null.
#[tokio::test]
async fn run_post_stores_the_repository_and_the_pull_request() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runorigin@example.com").await;
    let org = server.create_org(&user, "Run Origin Org").await;
    let project = server
        .create_project(&user, &org, "Run Origin Project")
        .await;
    let key = server
        .create_project_key(&user, &project, "origin-key")
        .await;
    let in_ci = serde_json::json!({
        "bencher.dev/v0/ci/repository": CI_REPOSITORY,
        "bencher.dev/v0/ci/pull_request": CI_PULL_REQUEST.to_string(),
    });
    let with_password = serde_json::json!({
        "bencher.dev/v0/ci/repository": "https://user:secret@github.com/acme/widgets",
    });
    let bad = serde_json::json!({
        "bencher.dev/v0/ci/repository": "acme/widgets",
        "bencher.dev/v0/ci/pull_request": "9223372036854775808",
    });
    let elsewhere = serde_json::json!({ "bencher.dev/v0/repo/name": "widgets" });

    let slug: &str = project.slug.as_ref();
    let unclaimed = "run-origin-unclaimed";
    let (user_token, key) = (Some(user.token.as_ref()), Some(key.key.as_ref()));
    let both = (Some(CI_REPOSITORY.to_owned()), Some(CI_PULL_REQUEST));
    for (label, project, credential, context, stored) in [
        ("key", slug, key, &in_ci, both.clone()),
        ("user", slug, user_token, &in_ci, both.clone()),
        ("nobody", unclaimed, None, &in_ci, both),
        (
            "password",
            slug,
            key,
            &with_password,
            (Some(CI_REPOSITORY.to_owned()), None),
        ),
        ("bad", slug, key, &bad, (None, None)),
        ("elsewhere", slug, key, &elsewhere, (None, None)),
    ] {
        let answer = post_run_in_ci(&server, project, credential, context).await;
        let report: JsonReport = serde_json::from_str(&answer).expect("Failed to parse response");
        let (repository, pull_request, ci_access) = schema::report::table
            .filter(schema::report::uuid.eq(report.uuid))
            .select((
                schema::report::repository,
                schema::report::pull_request,
                schema::report::ci_access_id,
            ))
            .first::<(Option<String>, Option<i64>, Option<i32>)>(&mut server.db_conn())
            .expect("Failed to read the report");
        let pull_request = pull_request.map(|number| u64::try_from(number).expect("a number"));
        assert_eq!((repository, pull_request), stored, "{label}");
        assert_eq!(ci_access, None, "{label}");
    }
}

// POST /v0/run - a run from a job with a CI token stores the repository of its access, whatever its
// context says, and names the access as its sender. Kills: a job that names another repository, one
// that names another pull request than GitHub does, and a number that is lost when GitHub has none,
// as in the second workflow of a pull request from a fork.
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_a_ci_token_stores_the_repository_of_its_access() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runci@example.com").await;
    let org = server.create_org(&user, "Run CI Org").await;
    let project = server.create_project(&user, &org, "Run CI Project").await;
    let slug: &str = project.slug.as_ref();
    let access = |server: &TestServer| {
        schema::ci_access::table
            .filter(schema::ci_access::ended.is_null())
            .select((schema::ci_access::id, schema::ci_access::uuid))
            .first::<(i32, bencher_json::CiAccessUuid)>(&mut server.db_conn())
            .expect("Failed to read the CI access")
    };
    let named = |repository: &str, pull_request: u64| {
        serde_json::json!({
            "bencher.dev/v0/ci/repository": repository,
            "bencher.dev/v0/ci/pull_request": pull_request.to_string(),
        })
    };
    let elsewhere = "https://github.com/acme/elsewhere";
    let nothing = serde_json::json!({ "bencher.dev/v0/repo/name": "widgets" });

    for (signed, context, stored) in [
        (Some(1842i64), named(CI_REPOSITORY, 7), Some(1842)),
        (Some(1842), nothing.clone(), Some(1842)),
        (None, named(elsewhere, CI_PULL_REQUEST), Some(8_675_309)),
        (None, nothing, None),
    ] {
        let token = seed_ci_token(&server, project.uuid, user.uuid);
        let (access_id, access) = access(&server);
        diesel::update(
            schema::ci_token::table.filter(schema::ci_token::ci_access_id.eq(access_id)),
        )
        .set(schema::ci_token::pull_request.eq(signed))
        .execute(&mut server.db_conn())
        .expect("Failed to set the token's pull request");

        let answer = post_run_in_ci(&server, slug, Some(token.as_ref()), &context).await;

        let report: JsonReport = serde_json::from_str(&answer).expect("Failed to parse response");
        assert_eq!(report.ci_access.map(|ci| ci.uuid), Some(access), "{answer}");
        assert!(report.user.is_none() && report.project_key.is_none());
        let row = schema::report::table
            .filter(schema::report::uuid.eq(report.uuid))
            .select((
                schema::report::repository,
                schema::report::pull_request,
                schema::report::ci_access_id,
                schema::report::user_id,
                schema::report::project_key_id,
            ))
            .first::<(
                Option<String>,
                Option<i64>,
                Option<i32>,
                Option<i32>,
                Option<i32>,
            )>(&mut server.db_conn())
            .expect("Failed to read the report");
        let repository = Some(CI_REPOSITORY.to_owned());
        assert_eq!(
            row,
            (repository, stored, Some(access_id), None, None),
            "{signed:?} {context}"
        );
    }
}

// POST /v0/run - a job's run lands in the project of its CI access, which it need not name. Kills: a
// job that sends a run to another project, or creates one.
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_a_ci_token_stays_in_its_project() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runcistays@example.com").await;
    let org = server.create_org(&user, "Run CI Stays Org").await;
    let project = server
        .create_project(&user, &org, "Run CI Stays Project")
        .await;
    let other = server.create_project(&user, &org, "Run CI Other").await;
    let token = seed_ci_token(&server, project.uuid, user.uuid);
    let run = |target: serde_json::Value| {
        let mut body = run_body("run-ci-context");
        body["project"] = target;
        body["bmf_version"] = serde_json::json!(1);
        server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token.as_ref()),
            )
            .json(&body)
    };
    let projects = || -> i64 {
        schema::project::table
            .count()
            .get_result(&mut server.db_conn())
            .expect("Failed to count the projects")
    };
    let before = projects();

    for (target, status) in [
        (serde_json::json!(other.slug), StatusCode::UNAUTHORIZED),
        (serde_json::json!("run-ci-missing"), StatusCode::NOT_FOUND),
    ] {
        let resp = run(target.clone()).send().await.expect("Request failed");
        assert_eq!(resp.status(), status, "{target}");
    }
    for target in [serde_json::json!(project.uuid), serde_json::Value::Null] {
        let resp = run(target.clone()).send().await.expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED, "{target}");
        let report: JsonReport = resp.json().await.expect("Failed to parse response");
        assert_eq!(report.project.uuid, project.uuid, "{target}");
    }
    assert_eq!(projects(), before);
}

// Kills: a log line with the password, the query, or the fragment of the repository's URL, or with
// anything of a value that is not valid, and a log that no longer says which repository a run is of.
#[tokio::test]
async fn no_log_line_holds_a_secret_of_the_repository_of_a_run() {
    let capture = bencher_api_tests::LogCapture::default();
    let server = TestServer::new_with_log(capture.logger()).await;
    for (project, repository, pull_request) in [
        (
            "run-log-secret",
            "https://name-mark:password-mark@github.com/acme/widgets?query-mark#fragment-mark",
            "8675309",
        ),
        (
            "run-log-bad",
            "password-mark@github.com:acme/widgets",
            "query-mark",
        ),
    ] {
        let context = serde_json::json!({
            "bencher.dev/v0/ci/repository": repository,
            "bencher.dev/v0/ci/pull_request": pull_request,
        });
        post_run_in_ci(&server, project, None, &context).await;
    }

    let log = capture.lines().join("\n");
    assert!(log.contains("run-log-secret"), "{log}");
    assert!(log.contains("run-log-bad"), "{log}");
    assert!(log.contains(CI_REPOSITORY), "{log}");
    for mark in ["name-mark", "password-mark", "query-mark", "fragment-mark"] {
        assert!(!log.contains(mark), "{mark}: {log}");
    }
}

// Kills: an answer of a public project that holds the repository's URL, which can be private, or the
// number of its pull request, for anyone or for a member.
#[tokio::test]
async fn no_answer_of_a_public_project_names_the_repository_of_a_run() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runprivate@example.com").await;
    let outsider = server.signup("Outsider", "runoutsider@example.com").await;
    let org = server.create_org(&user, "Run Private Org").await;
    let project = server
        .create_project(&user, &org, "Run Private Project")
        .await;
    let slug: &str = project.slug.as_ref();
    let created = post_run_in_ci(
        &server,
        slug,
        Some(user.token.as_ref()),
        &serde_json::json!({
            "bencher.dev/v0/ci/repository": CI_REPOSITORY,
            "bencher.dev/v0/ci/pull_request": CI_PULL_REQUEST.to_string(),
        }),
    )
    .await;
    let report: JsonReport = serde_json::from_str(&created).expect("Failed to parse response");
    let version = schema::report::table
        .inner_join(schema::version::table)
        .filter(schema::report::uuid.eq(report.uuid))
        .select(schema::version::uuid)
        .first::<String>(&mut server.db_conn())
        .expect("Failed to read the report's version");

    let mut answers = vec![("POST".to_owned(), created)];
    for path in [
        format!("/v0/projects/{slug}"),
        format!("/v0/projects/{slug}/reports?expand=true"),
        format!("/v0/projects/{slug}/reports/{}", report.uuid),
        format!("/v0/console/projects/{slug}/runs"),
        format!("/v0/console/projects/{slug}/runs/{version}"),
        format!("/v0/console/projects/{slug}/reports/{}", report.uuid),
    ] {
        // The console's endpoints are for a signed-in user.
        let nobody = (!path.starts_with("/v0/console")).then_some(None);
        for credential in nobody
            .into_iter()
            .chain([Some(&outsider.token), Some(&user.token)])
        {
            let mut request = server.client.get(server.api_url(&path));
            if let Some(token) = credential {
                request = request.header(
                    bencher_json::AUTHORIZATION,
                    bencher_json::bearer_header(token),
                );
            }
            let resp = request.send().await.expect("Request failed");
            assert_eq!(resp.status(), StatusCode::OK, "{path}");
            let text = resp.text().await.expect("Failed to read the response");
            assert!(
                text.contains(slug) || text.contains("main"),
                "{path}: {text}"
            );
            answers.push((path.clone(), text));
        }
    }
    for (path, answer) in answers {
        for hidden in ["acme/widgets", &CI_PULL_REQUEST.to_string()] {
            assert!(!answer.contains(hidden), "{hidden} in {path}: {answer}");
        }
    }
}

// POST /v0/run - a run against a project that does not exist creates it at BMF version 1, so the
// run's own undeclared version 1 results land: by slug unauthenticated (an unclaimed organization),
// by slug authenticated (the user's organization), and from the run's context alone
#[tokio::test]
async fn run_post_creates_a_missing_project_at_bmf_version_1() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runbmf1@example.com").await;
    for (label, token, project) in [
        ("unclaimed", None, Some("unclaimed-bmf-one")),
        ("authenticated", Some(&user.token), Some("own-bmf-one")),
        ("context", None, None),
    ] {
        let mut body = serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [bmf_v1_results().to_string()],
            "context": { "bencher.dev/v0/repo/name": "context-bmf-one" },
        });
        if let Some(project) = project
            && let Some(object) = body.as_object_mut()
        {
            object.insert("project".to_owned(), serde_json::json!(project));
        }
        let mut request = server.client.post(server.api_url("/v0/run"));
        if let Some(token) = token {
            request = request.header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            );
        }
        let resp = request.json(&body).send().await.expect("Request failed");
        let status = resp.status();
        let text = resp.text().await.expect("Failed to read the response");
        assert_eq!(status, StatusCode::CREATED, "{label}: {text}");
        let report: JsonReport = serde_json::from_str(&text).expect("Failed to parse response");
        assert_eq!(report.bmf_version, Some(BmfVersion::V1), "{label}");

        let project_slug: &str = report.project.slug.as_ref();
        let resp = server
            .client
            .get(server.api_url(&format!("/v0/projects/{project_slug}")))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK, "{label}");
        let stored: JsonProject = resp.json().await.expect("Failed to parse response");
        assert_eq!(stored.bmf_version, BmfVersion::V1, "{label}");
    }
}

// The migration that records a report's project key carries every report row through it, down and
// back up, and each way leaves the report table's schema as the migrations before it built it.
#[tokio::test]
async fn report_project_key_migration_round_trips_every_report() {
    const REPORT_PROJECT_KEY_MIGRATION: &str = "20261007120000";

    let server = TestServer::new().await;
    // The first signup is the server admin, who alone may create a spec.
    let user = server
        .signup("Test User", "runkeymigration@example.com")
        .await;
    let org = server.create_org(&user, "Run Key Migration Org").await;
    let project = server
        .create_v0_project(&user, &org, "Run Key Migration Project")
        .await;
    post_migration_reports(&server, &user, &project).await;

    let mut conn = server.db_conn();
    let before = report_rows(&mut conn);
    let carried = |column: &str| {
        before
            .iter()
            .any(|row| row.get(column).is_some_and(|value| !value.is_null()))
    };
    assert!(carried("idempotency_key"));
    #[cfg(feature = "plus")]
    assert!(carried("spec_id"));

    let reference = report_schema_before(REPORT_PROJECT_KEY_MIGRATION);

    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    loop {
        let version = conn
            .revert_last_migration(MIGRATIONS)
            .expect("Failed to revert a migration");
        if version.to_string() == REPORT_PROJECT_KEY_MIGRATION {
            break;
        }
    }
    assert_eq!(report_schema(&mut conn), reference, "down");
    let without_key = before
        .iter()
        .cloned()
        .map(|mut row| {
            row.remove("project_key_id");
            for column in PARSE_COLUMNS.iter().chain(&CI_COLUMNS) {
                row.remove(*column);
            }
            row
        })
        .collect::<Vec<_>>();
    assert_eq!(report_rows(&mut conn), without_key, "down");

    conn.run_pending_migrations(MIGRATIONS)
        .expect("Failed to apply the migrations");
    conn.batch_execute("PRAGMA foreign_keys = ON")
        .expect("Failed to enable foreign keys");
    // The parse columns came after this migration, so they come back empty.
    assert_eq!(report_rows(&mut conn), without_parse(&before), "up");
    let kept = |schema: Vec<(String, String, Option<String>)>| {
        schema
            .into_iter()
            .filter(|(_, name, _)| {
                !["report", "index_report_project_key", REPORT_ORDER_INDEX].contains(&name.as_str())
                    && !CI_INDEXES.contains(&name.as_str())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(kept(report_schema(&mut conn)), kept(reference), "up");
}

/// The index of a project's reports in the order of their list, which a later migration adds.
const REPORT_ORDER_INDEX: &str = "index_report_project_order";

/// The report columns that record how a report's results parsed.
const PARSE_COLUMNS: [&str; 3] = ["bmf_version", "resolved_adapter", "parse_outcome"];

/// The report columns that record where a report came from, which came after the parse columns, and
/// their indexes.
const CI_COLUMNS: [&str; 3] = ["ci_access_id", "repository", "pull_request"];
const CI_INDEXES: [&str; 2] = ["index_report_ci_access", "index_report_pull_request"];

// The migration that records how a report parsed carries every report row through it, down and
// back up. Down leaves the report table, its indexes, and its foreign keys exactly as the
// migrations before it built them. Up keeps those indexes and foreign keys and places the new
// columns beside `adapter`, empty for every report that was already there.
#[tokio::test]
async fn report_parse_migration_round_trips_every_report() {
    const REPORT_PARSE_MIGRATION: &str = "20261105120000";

    let server = TestServer::new().await;
    // The first signup is the server admin, who alone may create a spec.
    let user = server
        .signup("Test User", "runparsemigration@example.com")
        .await;
    let org = server.create_org(&user, "Run Parse Migration Org").await;
    let project = server
        .create_v0_project(&user, &org, "Run Parse Migration Project")
        .await;
    post_migration_reports(&server, &user, &project).await;
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({
            "project": project.slug,
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:04:00Z",
            "end_time": "2024-01-01T00:05:00Z",
            "results": [bmf_v1_results().to_string()],
            "bmf_version": 1,
        }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "Failed to post the run");

    let mut conn = server.db_conn();
    let before = report_rows(&mut conn);
    for column in PARSE_COLUMNS {
        assert!(
            before
                .iter()
                .any(|row| row.get(column).is_some_and(|value| !value.is_null())),
            "no report carries {column}"
        );
    }
    let head = report_schema(&mut conn);
    let mut reference = database_before(REPORT_PARSE_MIGRATION);
    let reference_schema = report_schema(&mut reference);

    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    loop {
        let version = conn
            .revert_last_migration(MIGRATIONS)
            .expect("Failed to revert a migration");
        if version.to_string() == REPORT_PARSE_MIGRATION {
            break;
        }
    }
    assert_eq!(report_schema(&mut conn), reference_schema, "down");
    let without_columns = before
        .iter()
        .cloned()
        .map(|mut row| {
            for column in PARSE_COLUMNS.iter().chain(&CI_COLUMNS) {
                row.remove(*column);
            }
            row
        })
        .collect::<Vec<_>>();
    assert_eq!(report_rows(&mut conn), without_columns, "down");

    conn.run_pending_migrations(MIGRATIONS)
        .expect("Failed to apply the migrations");
    conn.batch_execute("PRAGMA foreign_keys = ON")
        .expect("Failed to enable foreign keys");
    assert_eq!(report_schema(&mut conn), head, "up");
    let mut foreign_keys = report_foreign_keys(&mut conn);
    foreign_keys.retain(|key| !CI_COLUMNS.contains(&key.source.as_str()));
    assert_eq!(foreign_keys, report_foreign_keys(&mut reference), "up");
    let mut columns = report_columns(&mut conn);
    columns.retain(|column| !CI_COLUMNS.contains(&column.name.as_str()));
    assert_eq!(
        columns,
        with_parse_columns(report_columns(&mut reference)),
        "up"
    );
    let indexes = |schema: Vec<(String, String, Option<String>)>| {
        schema
            .into_iter()
            .filter(|(_, name, _)| {
                !["report", REPORT_ORDER_INDEX].contains(&name.as_str())
                    && !CI_INDEXES.contains(&name.as_str())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        indexes(report_schema(&mut conn)),
        indexes(reference_schema),
        "up"
    );
    assert_eq!(report_rows(&mut conn), without_parse(&before), "up");
    assert_eq!(foreign_key_violations(&mut conn), 0, "up");
}

/// The rows with every parse column emptied, as a migration that adds them leaves them.
fn without_parse(
    rows: &[serde_json::Map<String, serde_json::Value>],
) -> Vec<serde_json::Map<String, serde_json::Value>> {
    rows.iter()
        .cloned()
        .map(|mut row| {
            for column in PARSE_COLUMNS {
                row.insert(column.to_owned(), serde_json::Value::Null);
            }
            row
        })
        .collect()
}

fn foreign_key_violations(conn: &mut diesel::SqliteConnection) -> i64 {
    #[derive(diesel::QueryableByName)]
    struct Count {
        #[diesel(sql_type = diesel::sql_types::BigInt)]
        count: i64,
    }
    diesel::sql_query("SELECT COUNT(*) AS count FROM pragma_foreign_key_check")
        .get_result::<Count>(conn)
        .expect("Failed to check the foreign keys")
        .count
}

/// A run with an idempotency key, and with the plus feature a job run, which records its spec.
async fn post_migration_reports(
    server: &TestServer,
    user: &bencher_api_tests::TestUser,
    project: &bencher_api_tests::TestProject,
) {
    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({
            "project": project_slug,
            "idempotency_key": uuid::Uuid::new_v4().to_string(),
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [bmf_results().to_string()]
        }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "Failed to post the run");
    // A job run's report records the spec it runs on.
    #[cfg(feature = "plus")]
    {
        create_fallback_spec(server, user).await;
        push_test_image(server, project, user, "v1").await;
        let resp = server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({
                "project": project_slug,
                "branch": "main",
                "testbed": "localhost",
                "start_time": "2024-01-01T00:02:00Z",
                "end_time": "2024-01-01T00:03:00Z",
                "results": [],
                "job": { "image": format!("localhost/{project_slug}:v1") }
            }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(
            resp.status(),
            StatusCode::CREATED,
            "Failed to post the job run"
        );
    }
}

/// The report table's schema as the migrations before `version` built it.
fn report_schema_before(version: &str) -> Vec<(String, String, Option<String>)> {
    report_schema(&mut database_before(version))
}

/// A database as the migrations before `version` built it.
fn database_before(version: &str) -> diesel::SqliteConnection {
    let mut reference = diesel::SqliteConnection::establish(":memory:")
        .expect("Failed to open the reference database");
    reference
        .batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    let pending = reference
        .pending_migrations(MIGRATIONS)
        .expect("Failed to list the migrations");
    for migration in pending
        .iter()
        .take_while(|migration| migration.name().version().to_string() != version)
    {
        reference
            .run_migration(migration.as_ref())
            .expect("Failed to apply a migration");
    }
    reference
}

/// Every row of the report table, with every column the table has, in row order.
fn report_rows(
    conn: &mut diesel::SqliteConnection,
) -> Vec<serde_json::Map<String, serde_json::Value>> {
    #[derive(diesel::QueryableByName)]
    struct Name {
        #[diesel(sql_type = diesel::sql_types::Text)]
        name: String,
    }
    #[derive(diesel::QueryableByName)]
    struct Row {
        #[diesel(sql_type = diesel::sql_types::Text)]
        row: String,
    }
    let columns = diesel::sql_query("SELECT name FROM pragma_table_info('report') ORDER BY cid")
        .load::<Name>(conn)
        .expect("Failed to read the report columns")
        .into_iter()
        .map(|Name { name }| format!("'{name}', {name}"))
        .collect::<Vec<_>>()
        .join(", ");
    diesel::sql_query(format!(
        "SELECT json_object({columns}) AS row FROM report ORDER BY id"
    ))
    .load::<Row>(conn)
    .expect("Failed to read the reports")
    .into_iter()
    .map(|Row { row }| serde_json::from_str(&row).expect("Failed to parse a report row"))
    .collect()
}

/// The report table's entries in the schema, by name, with each statement's whitespace collapsed.
fn report_schema(conn: &mut diesel::SqliteConnection) -> Vec<(String, String, Option<String>)> {
    #[derive(diesel::QueryableByName)]
    struct Entry {
        #[diesel(sql_type = diesel::sql_types::Text)]
        kind: String,
        #[diesel(sql_type = diesel::sql_types::Text)]
        name: String,
        #[diesel(sql_type = diesel::sql_types::Nullable<diesel::sql_types::Text>)]
        sql: Option<String>,
    }
    diesel::sql_query(
        "SELECT type AS kind, name, sql FROM sqlite_master WHERE tbl_name = 'report' ORDER BY name",
    )
    .load::<Entry>(conn)
    .expect("Failed to read the report schema")
    .into_iter()
    .map(|Entry { kind, name, sql }| {
        let sql = sql.map(|sql| sql.split_whitespace().collect::<Vec<_>>().join(" "));
        (kind, name, sql)
    })
    .collect()
}

/// The report table's foreign keys, by column.
fn report_foreign_keys(conn: &mut diesel::SqliteConnection) -> Vec<ForeignKey> {
    diesel::sql_query(
        r#"SELECT "from" AS source, "table" AS target, "to" AS target_column, on_update, on_delete, "match" AS matching
        FROM pragma_foreign_key_list('report') ORDER BY "from", seq"#,
    )
    .load::<ForeignKey>(conn)
    .expect("Failed to read the report foreign keys")
}

#[derive(Debug, PartialEq, Eq, diesel::QueryableByName)]
struct ForeignKey {
    #[diesel(sql_type = diesel::sql_types::Text)]
    source: String,
    #[diesel(sql_type = diesel::sql_types::Text)]
    target: String,
    #[diesel(sql_type = diesel::sql_types::Nullable<diesel::sql_types::Text>)]
    target_column: Option<String>,
    #[diesel(sql_type = diesel::sql_types::Text)]
    on_update: String,
    #[diesel(sql_type = diesel::sql_types::Text)]
    on_delete: String,
    #[diesel(sql_type = diesel::sql_types::Text)]
    matching: String,
}

/// The report table's columns, in order.
fn report_columns(conn: &mut diesel::SqliteConnection) -> Vec<Column> {
    diesel::sql_query(
        r#"SELECT name, type AS kind, "notnull" AS not_null, dflt_value AS default_value, pk AS primary_key
        FROM pragma_table_info('report') ORDER BY cid"#,
    )
    .load::<Column>(conn)
    .expect("Failed to read the report columns")
}

/// The columns with each parse column placed beside the column it belongs after.
fn with_parse_columns(columns: Vec<Column>) -> Vec<Column> {
    let mut placed = Vec::with_capacity(columns.len() + PARSE_COLUMNS.len());
    for column in columns {
        let after: &[&str] = match column.name.as_str() {
            "spec_id" => &["bmf_version"],
            "adapter" => &["resolved_adapter", "parse_outcome"],
            _ => &[],
        };
        placed.push(column);
        placed.extend(after.iter().map(|&name| Column {
            name: name.to_owned(),
            kind: "INTEGER".to_owned(),
            not_null: 0,
            default_value: None,
            primary_key: 0,
        }));
    }
    placed
}

#[derive(Debug, PartialEq, Eq, diesel::QueryableByName)]
struct Column {
    #[diesel(sql_type = diesel::sql_types::Text)]
    name: String,
    #[diesel(sql_type = diesel::sql_types::Text)]
    kind: String,
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    not_null: i64,
    #[diesel(sql_type = diesel::sql_types::Nullable<diesel::sql_types::Text>)]
    default_value: Option<String>,
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    primary_key: i64,
}

// --- Job creation integration tests (Plus only) ---

/// POST /v0/run - the run payload carries `bmf_version` through to the adapter.
///
/// `/v0/run` takes its own payload and converts it into a report payload, so the
/// key reaches ingest only because `JsonNewRun` carries it and the conversion
/// forwards it. A BMF v1 payload declared as version 1 ingests through the default
/// Magic adapter, which reaches the JSON leaves through the `json` node.
#[tokio::test]
async fn run_post_bmf_version_1_ingests_v1_results() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runbmf@example.com").await;
    let org = server.create_org(&user, "Run Bmf Org").await;
    let project = server.create_project(&user, &org, "Run Bmf Project").await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_v1_results().to_string()],
        "bmf_version": 1,
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    // The variant's parameters are the proof the v1 shape was read: a v0
    // payload has no parameters to report.
    let results = report.results.expect("Report results");
    let iteration = results.first().expect("Report iteration");
    let result = iteration.first().expect("Report result");
    assert!(!result.variant.parameters.is_empty());
}

/// POST /v0/run - v0 results declared as version 1 are refused, because the
/// declared version is a contract over the results.
#[tokio::test]
async fn run_post_bmf_version_1_refuses_v0_results() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runbmfv0@example.com").await;
    let org = server.create_org(&user, "Run Bmf V0 Org").await;
    let project = server
        .create_project(&user, &org, "Run Bmf V0 Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "bmf_version": 1,
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.text().await.expect("Failed to read the response");
    assert!(
        body.contains("parsed as BMF version 0")
            && body.contains("the report declared `bmf_version` 1"),
        "expected the refusal to name both versions and the declaration: {body}"
    );
    assert!(
        !body.contains("right adapter"),
        "expected no adapter hint on a version refusal: {body}"
    );
}

/// POST /v0/run - an unknown `bmf_version` is rejected before anything is created.
#[tokio::test]
async fn run_post_unknown_bmf_version_is_rejected() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runbmfbad@example.com").await;
    let org = server.create_org(&user, "Run Bad Bmf Org").await;
    let project = server
        .create_project(&user, &org, "Run Bad Bmf Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "bmf_version": 2,
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.text().await.expect("Failed to read the response");
    assert!(
        body.contains("0 or 1"),
        "expected the rejection to name the accepted versions: {body}"
    );
    assert_eq!(report_count(&server, &user, project_slug).await, 0);
}

/// POST /v0/run - a run with no `bmf_version` is read at the project's version.
///
/// A new project is at version 1, so v1 results with no key ingest, and v0
/// results with no key meet the contract as version 1.
#[tokio::test]
async fn run_post_absent_bmf_version_is_the_projects_version() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runbmfabsent@example.com").await;
    let org = server.create_org(&user, "Run Bmf Absent Org").await;
    let project = server
        .create_project(&user, &org, "Run Bmf Absent Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let run = |results: serde_json::Value| {
        serde_json::json!({
            "project": project_slug,
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [results.to_string()],
        })
    };

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&run(bmf_v1_results()))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    let results = report.results.expect("Report results");
    let iteration = results.first().expect("Report iteration");
    let result = iteration.first().expect("Report result");
    assert!(!result.variant.parameters.is_empty());

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&run(bmf_results()))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.text().await.expect("Failed to read the response");
    assert!(
        body.contains("parsed as BMF version 0")
            && body.contains(
                "declared no `bmf_version`, so it was read at its project's BMF version, 1"
            ),
        "expected the refusal to name both versions and the project: {body}"
    );
    assert!(
        !body.contains("right adapter"),
        "expected no adapter hint on a version refusal: {body}"
    );
}

/// POST /v0/run - the plain threshold flags of a CLI, which name no metric, land on a run read
/// at version 1 with a warning for each, as a released CLI sends them.
///
/// Kills: the version 1 refusal of a map on a run, and a warning counted once per run rather
/// than once per threshold.
#[tokio::test]
async fn run_post_bmf_version_1_skips_plain_thresholds() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runplain@example.com").await;
    let org = server.create_org(&user, "Run Plain Org").await;
    let project = server
        .create_project(&user, &org, "Run Plain Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let model = serde_json::json!({ "test": "t_test", "upper_boundary": 0.99 });
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_v1_results().to_string()],
        "thresholds": { "models": { "latency": model, "throughput": model } },
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    assert_eq!(
        report.warnings,
        Some(vec![JsonReportWarning {
            resource: ReportWarningResource::Threshold,
            action: ReportWarningAction::Skip,
            count: 2,
        }])
    );
}

/// POST /v0/run - `--fold` on a run read at version 1 is ignored with one warning, and a fold at
/// version 0 folds with none.
///
/// Kills: an ignored fold with no warning, a warning on a fold that folded, and a warning per
/// iteration.
#[tokio::test]
async fn run_post_fold_warns_only_at_bmf_version_1() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "runfold@example.com").await;
    let org = server.create_org(&user, "Run Fold Org").await;
    let project = server.create_project(&user, &org, "Run Fold Project").await;

    let project_slug: &str = project.slug.as_ref();
    for (bmf_version, results, warnings) in [
        (0, bmf_results(), None),
        (
            1,
            bmf_v1_results(),
            Some(vec![JsonReportWarning {
                resource: ReportWarningResource::Fold,
                action: ReportWarningAction::Ignore,
                count: 1,
            }]),
        ),
    ] {
        let body = serde_json::json!({
            "project": project_slug,
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [results.to_string(), results.to_string()],
            "bmf_version": bmf_version,
            "settings": { "fold": "mean" },
        });
        let resp = server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&body)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED, "version {bmf_version}");
        let report: JsonReport = resp.json().await.expect("Failed to parse response");
        assert_eq!(report.warnings, warnings, "version {bmf_version}");
    }
}

/// Move the project's `bmf_version` as `user`, who has to be the server admin.
async fn set_project_bmf_version(
    server: &TestServer,
    user: &bencher_api_tests::TestUser,
    project: &bencher_api_tests::TestProject,
    bmf_version: BmfVersion,
) {
    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project_slug}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "bmf_version": bmf_version }))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read the response");
    assert_eq!(status, StatusCode::OK, "PATCH bmf_version: {body}");
}

/// How many reports the project holds, so a rejection can be shown to create none.
async fn report_count(
    server: &TestServer,
    user: &bencher_api_tests::TestUser,
    project_slug: &str,
) -> usize {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/reports")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "GET reports");
    let reports: JsonReports = resp.json().await.expect("Failed to parse the reports");
    reports.0.len()
}

/// A BMF v1 payload: a benchmark maps to an array of variants.
fn bmf_v1_results() -> serde_json::Value {
    serde_json::json!({
        "benchmark_name": [{
            "parameters": { "size_mb": 16 },
            "measures": { "latency": { "value": 100.0 } },
        }]
    })
}

fn bmf_results() -> serde_json::Value {
    serde_json::json!({
        "benchmark_name": {
            "latency": { "value": 100.0 }
        }
    })
}

/// Create a minimal OCI image manifest referencing the given config and layer digests.
#[cfg(feature = "plus")]
fn create_test_manifest(config_digest: &str, layer_digest: &str) -> String {
    serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "application/vnd.oci.image.config.v1+json",
            "digest": config_digest,
            "size": 100
        },
        "layers": [
            {
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": layer_digest,
                "size": 200
            }
        ]
    })
    .to_string()
}

/// Push a test OCI image to the registry and return the manifest digest.
#[cfg(feature = "plus")]
async fn push_test_image(
    server: &TestServer,
    project: &bencher_api_tests::TestProject,
    user: &bencher_api_tests::TestUser,
    tag: &str,
) -> String {
    push_test_image_to(
        server,
        project,
        user,
        project.slug.as_ref(),
        tag,
        b"layer data for job test",
    )
    .await
}

/// Push a test OCI image with the layer `layer_data` to a repository of the project,
/// and return the manifest digest.
#[cfg(feature = "plus")]
async fn push_test_image_to(
    server: &TestServer,
    project: &bencher_api_tests::TestProject,
    user: &bencher_api_tests::TestUser,
    repository: &str,
    tag: &str,
    layer_data: &[u8],
) -> String {
    let oci_token = server.oci_push_token(user, project);

    let config_data = b"config data for job test";
    let config_digest = server
        .upload_blob(repository, &oci_token, config_data)
        .await;

    let layer_digest = server.upload_blob(repository, &oci_token, layer_data).await;

    let manifest = create_test_manifest(&config_digest, &layer_digest);
    let manifest_digest = compute_digest(manifest.as_bytes());

    let resp = server
        .client
        .put(server.api_url(&format!("/v2/{repository}/manifests/{tag}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&oci_token),
        )
        .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
        .body(manifest)
        .send()
        .await
        .expect("Manifest push failed");
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "Manifest push should succeed"
    );

    manifest_digest
}

/// Create a fallback spec and return it.
#[cfg(feature = "plus")]
async fn create_fallback_spec(
    server: &TestServer,
    admin: &bencher_api_tests::TestUser,
) -> JsonSpec {
    let body = serde_json::json!({
        "name": "Job Test Spec",
        "os": "linux",
        "architecture": "x86_64",
        "cpu": 2,
        "memory": 4_294_967_296i64,
        "disk": 10_737_418_240i64,
        "fallback": true
    });
    let resp = server
        .client
        .post(server.api_url("/v0/specs"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Failed to create spec");
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "Failed to create fallback spec"
    );
    resp.json().await.expect("Failed to parse spec response")
}

/// List jobs for a project and return them.
#[cfg(feature = "plus")]
async fn list_project_jobs(
    server: &TestServer,
    user: &bencher_api_tests::TestUser,
    project_slug: &str,
) -> Vec<JsonJob> {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/jobs")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Failed to list jobs");
    assert_eq!(resp.status(), StatusCode::OK, "Failed to list project jobs");
    let jobs: JsonJobs = resp.json().await.expect("Failed to parse jobs response");
    jobs.0
}

// POST /v0/run with job + fallback spec creates a pending job
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_creates_job() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob1@example.com").await;
    let org = server.create_org(&user, "Job Org").await;
    let project = server.create_project(&user, &org, "Job Project").await;

    // Create a fallback spec (first user is admin)
    let spec = create_fallback_spec(&server, &user).await;

    // Push OCI image
    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Submit run with job
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    assert_eq!(AsRef::<str>::as_ref(&report.testbed.name), "localhost");

    // Verify job was created
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1, "Expected exactly one job");
    assert_eq!(jobs[0].status, bencher_json::JobStatus::Pending);
    assert_eq!(
        AsRef::<str>::as_ref(&jobs[0].spec.slug),
        AsRef::<str>::as_ref(&spec.slug),
    );
}

// POST /v0/run with job - the thresholds a job run skips are on the report it returns, before its
// results are processed
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_warns_of_the_thresholds_it_skipped() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjobwarn@example.com").await;
    let org = server.create_org(&user, "Job Warn Org").await;
    let project = server.create_project(&user, &org, "Job Warn Project").await;
    create_fallback_spec(&server, &user).await;
    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let declared = (0..MAX_ACTIVE_THRESHOLDS + 2)
        .map(|n| {
            serde_json::json!({
                "measure": "latency",
                "metric": format!("m-{n}"),
                "model": { "test": "percentage", "upper_boundary": 0.05 },
            })
        })
        .collect::<Vec<_>>();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "bmf_version": 1,
        "thresholds": { "models": declared },
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse the report");
    assert!(report.job.is_some(), "the run is a job");
    assert_eq!(
        report.warnings,
        Some(vec![JsonReportWarning {
            resource: ReportWarningResource::Threshold,
            action: ReportWarningAction::Skip,
            count: 2,
        }])
    );
}

// POST /v0/run with job but no project field derives project from image repository
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_project_from_image() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjobimg@example.com").await;
    let org = server.create_org(&user, "Job Image Org").await;
    let project = server
        .create_project(&user, &org, "Job Image Project")
        .await;

    let _spec = create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let body = serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    assert_eq!(
        AsRef::<str>::as_ref(&report.project.slug),
        project_slug,
        "Project should be derived from image repository"
    );
}

// POST /v0/run with a job image in a repository of its project resolves the tag in that repository,
// and the runner pulls the stored digest from the project
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_image_in_a_repository() {
    use bencher_json::{RunnerUuid, runner::JsonJobConfig};
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _};

    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjobrepo@example.com").await;
    let org = server.create_org(&user, "Job Repository Org").await;
    let project = server
        .create_project(&user, &org, "Job Repository Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let client = format!("{project_slug}/client");
    // The project's own repository and another repository hold the same tag with other images
    push_test_image_to(
        &server,
        &project,
        &user,
        project_slug,
        "pr-42",
        b"own layer",
    )
    .await;
    push_test_image_to(
        &server,
        &project,
        &user,
        &format!("{project_slug}/api"),
        "pr-42",
        b"api layer",
    )
    .await;
    let digest =
        push_test_image_to(&server, &project, &user, &client, "pr-42", b"client layer").await;

    let body = serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("{client}:pr-42")
        }
    });
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    assert_eq!(AsRef::<str>::as_ref(&report.project.slug), project_slug);

    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1, "Expected exactly one job");
    let config: String = schema::job::table
        .filter(schema::job::uuid.eq(jobs[0].uuid))
        .select(schema::job::config)
        .first(&mut server.db_conn())
        .expect("Failed to get the job config");
    let config: JsonJobConfig = serde_json::from_str(&config).expect("Invalid job config");
    assert_eq!(config.project, project.uuid);
    assert_eq!(config.digest.to_string(), digest);

    // The runner pulls `<project-uuid>@<digest>` with the pull token minted for the job's project
    let runner_uuid: RunnerUuid = "00000000-0000-4000-8000-000000000003"
        .parse()
        .expect("valid UUID");
    let runner_token = server.oci_runner_pull_token(runner_uuid, &config.project.to_string());
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v2/{}/manifests/{}",
            config.project, config.digest
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&runner_token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let manifest = resp.bytes().await.expect("Failed to read the manifest");
    assert_eq!(compute_digest(&manifest), digest);
}

// POST /v0/run with an unqualified job image derives the project from the image repository
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_project_from_unqualified_image() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjobimgunq@example.com").await;
    let org = server.create_org(&user, "Job Unqualified Org").await;
    let project = server
        .create_project(&user, &org, "Job Unqualified Project")
        .await;

    let _spec = create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let body = serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    assert_eq!(
        AsRef::<str>::as_ref(&report.project.slug),
        project_slug,
        "Project should be derived from the unqualified image repository"
    );
}

// POST /v0/run with both a context and a job image derives the project from the image
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_project_from_image_overrides_context() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjobimgctx@example.com").await;
    let org = server.create_org(&user, "Job Context Org").await;
    let project = server
        .create_project(&user, &org, "Job Context Project")
        .await;

    let _spec = create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Without the image, this context would get-or-create a context-derived project
    let body = serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "context": {
            "bencher.dev/v0/repo/name": "context-repo",
            "bencher.dev/v0/repo/hash": "0123456789abcdef0123456789abcdef01234567",
            "bencher.dev/v0/testbed/fingerprint": "0123456789ABCDEF"
        },
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    assert_eq!(
        AsRef::<str>::as_ref(&report.project.slug),
        project_slug,
        "Image-derived project should take precedence over the run context"
    );
}

// POST /v0/run with a project key or a CI token rejects a job image that references a different
// project
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_project_key_job_image_other_project() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjobkeyother@example.com")
        .await;
    let org = server.create_org(&user, "Key Image Org").await;
    let key_project = server.create_project(&user, &org, "Key Project").await;
    let image_project = server.create_project(&user, &org, "Image Project").await;

    let _spec = create_fallback_spec(&server, &user).await;

    let image_project_slug: &str = image_project.slug.as_ref();
    push_test_image(&server, &image_project, &user, "v1").await;

    let project_key = server
        .create_project_key(&user, &key_project, "Run Key")
        .await;

    let ci_token = seed_ci_token(&server, key_project.uuid, user.uuid);

    let body = serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{image_project_slug}:v1")
        }
    });

    for (credential, token) in [
        ("project key", project_key.key.as_ref()),
        ("CI token", ci_token.as_ref()),
    ] {
        let resp = server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .json(&body)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "A {credential} must not run a job image for a different project"
        );
    }
}

// POST /v0/run with a project key skips verification when the job image repository is not a project
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_project_key_job_image_unknown_project() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjobkeyunknown@example.com")
        .await;
    let org = server.create_org(&user, "Key Unknown Org").await;
    let project = server
        .create_project(&user, &org, "Key Unknown Project")
        .await;

    let _spec = create_fallback_spec(&server, &user).await;

    let project_key = server.create_project_key(&user, &project, "Run Key").await;

    // The image repository parses as a valid project slug, but no such project exists
    let body = serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": "localhost/no-such-project:v1"
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(project_key.key.as_ref()),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    // The unresolvable derived project must not 404; image digest resolution fails instead
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// POST /v0/run with job + explicit spec creates a job using that spec
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_explicit_spec() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob2@example.com").await;
    let org = server.create_org(&user, "Job Spec Org").await;
    let project = server.create_project(&user, &org, "Job Spec Project").await;

    // Create two specs: one fallback, one non-fallback
    let _fallback = create_fallback_spec(&server, &user).await;

    let explicit_spec = create_spec(&server, &user, "Explicit Spec").await;

    // Push OCI image
    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v2").await;

    // Submit run with job referencing explicit spec by slug
    let explicit_slug: &str = explicit_spec.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v2"),
            "spec": explicit_slug
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Verify job uses the explicit spec, not the fallback
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(AsRef::<str>::as_ref(&jobs[0].spec.slug), explicit_slug,);
}

// POST /v0/run with job but no spec and no fallback fails
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_no_spec_fails() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob3@example.com").await;
    let org = server.create_org(&user, "No Spec Org").await;
    let project = server.create_project(&user, &org, "No Spec Project").await;

    // Push OCI image (no spec created)
    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // Should fail because no spec is available
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// POST /v0/run with job referencing unsupported external registry fails
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_unsupported_registry() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob4@example.com").await;
    let org = server.create_org(&user, "Bad Reg Org").await;
    let project = server.create_project(&user, &org, "Bad Reg Project").await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    // Use an external registry that is not docker.io or localhost
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": "ghcr.io/some-user/some-image:v1"
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// POST /v0/run without job field creates report but no job
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_without_job_no_job_created() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob5@example.com").await;
    let org = server.create_org(&user, "No Job Org").await;
    let project = server
        .create_v0_project(&user, &org, "No Job Project")
        .await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()]
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // No job should be created
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert!(jobs.is_empty(), "Expected no jobs, got {}", jobs.len());
}

// POST /v0/run with job using docker.io image (default registry) passes validation
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_docker_io_image() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob6@example.com").await;
    let org = server.create_org(&user, "Docker Org").await;
    let project = server.create_project(&user, &org, "Docker Project").await;

    create_fallback_spec(&server, &user).await;

    // Push OCI image with tag "v1"
    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Use a bare docker.io image reference. Registry validation passes because
    // docker.io is always allowed. Tag resolution ignores the repository path
    // in the image reference and uses only the project UUID and tag name, so
    // the "v1" tag pushed above (under this project) will resolve regardless
    // of the "alpine" repository path.
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": "alpine:v1"
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // docker.io is allowed, and the tag "v1" resolves because tag lookup
    // is scoped to the project UUID, not the image repository path
    assert_eq!(resp.status(), StatusCode::CREATED);

    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status, bencher_json::JobStatus::Pending);
}

// POST /v0/run with job using image digest directly
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_digest_reference() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob7@example.com").await;
    let org = server.create_org(&user, "Digest Org").await;
    let project = server.create_project(&user, &org, "Digest Project").await;

    create_fallback_spec(&server, &user).await;

    // Push OCI image and get the manifest digest
    let project_slug: &str = project.slug.as_ref();
    let manifest_digest = push_test_image(&server, &project, &user, "v1").await;

    // Use the digest directly instead of a tag
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}@{manifest_digest}")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status, bencher_json::JobStatus::Pending);
}

/// Create a non-fallback spec with the given name and return it.
#[cfg(feature = "plus")]
async fn create_spec(
    server: &TestServer,
    admin: &bencher_api_tests::TestUser,
    name: &str,
) -> JsonSpec {
    let body = serde_json::json!({
        "name": name,
        "os": "linux",
        "architecture": "x86_64",
        "cpu": 2,
        "memory": 4_294_967_296i64,
        "disk": 10_737_418_240i64,
    });
    let resp = server
        .client
        .post(server.api_url("/v0/specs"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Failed to create spec");
    assert_eq!(resp.status(), StatusCode::CREATED, "Failed to create spec");
    resp.json().await.expect("Failed to parse spec response")
}

// POST /v0/run with job + no testbed + fallback spec → testbed named after spec
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_derived_testbed_uses_spec_name() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_derived1@example.com")
        .await;
    let org = server.create_org(&user, "Derived TB Org").await;
    let project = server
        .create_project(&user, &org, "Derived TB Project")
        .await;

    let spec = create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Submit run WITHOUT "testbed" field, WITH "job"
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");

    // Testbed name should be derived from the spec's name
    assert_eq!(
        AsRef::<str>::as_ref(&report.testbed.name),
        AsRef::<str>::as_ref(&spec.name),
        "Testbed name should match the fallback spec's name"
    );
}

// POST /v0/run with job + explicit testbed + fallback spec → testbed keeps user's name
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_explicit_testbed_keeps_name() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_explicit1@example.com")
        .await;
    let org = server.create_org(&user, "Explicit TB Org").await;
    let project = server
        .create_project(&user, &org, "Explicit TB Project")
        .await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Submit run WITH "testbed" field, WITH "job"
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "my-custom-testbed",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");

    assert_eq!(
        AsRef::<str>::as_ref(&report.testbed.name),
        "my-custom-testbed",
        "Testbed name should be the user's explicit value"
    );
}

// POST /v0/run with job + no testbed + explicit spec → testbed named after explicit spec
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_derived_testbed_explicit_spec() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_derived2@example.com")
        .await;
    let org = server.create_org(&user, "Derived Explicit Org").await;
    let project = server
        .create_project(&user, &org, "Derived Explicit Project")
        .await;

    create_fallback_spec(&server, &user).await;
    let explicit_spec = create_spec(&server, &user, "Explicit Spec").await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let explicit_slug: &str = explicit_spec.slug.as_ref();
    // Submit run WITHOUT "testbed" field, WITH "job" referencing explicit spec
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1"),
            "spec": explicit_slug
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");

    assert_eq!(
        AsRef::<str>::as_ref(&report.testbed.name),
        AsRef::<str>::as_ref(&explicit_spec.name),
        "Testbed name should match the explicit spec's name"
    );
}

// POST /v0/run with job + explicit testbed with existing spec → uses testbed's spec
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_explicit_testbed_existing_spec() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_existing1@example.com")
        .await;
    let org = server.create_org(&user, "Existing Spec Org").await;
    let project = server
        .create_project(&user, &org, "Existing Spec Project")
        .await;

    let spec_a = create_spec(&server, &user, "Spec A").await;
    let _spec_b = create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let spec_a_slug: &str = spec_a.slug.as_ref();
    // First run: create testbed "my-tb" with spec A assigned via explicit --spec
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "my-tb",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1"),
            "spec": spec_a_slug
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Verify first job uses spec A
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(AsRef::<str>::as_ref(&jobs[0].spec.slug), spec_a_slug,);

    // Second run: same testbed "my-tb", no --spec
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "my-tb",
        "start_time": "2024-01-01T00:02:00Z",
        "end_time": "2024-01-01T00:03:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Second run should use spec A (from testbed), not spec B (fallback)
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 2);
    assert_eq!(
        AsRef::<str>::as_ref(&jobs[1].spec.slug),
        spec_a_slug,
        "Second run should use testbed's existing spec A, not fallback"
    );
}

// POST /v0/run - a testbed that a delete takes after the run read it is not found
//
// Kills: a run that unarchives a testbed, or sets or clears its spec, by the ID of the deleted row,
// touches no row, and goes on with it.
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_to_a_testbed_deleted_since_its_read_is_not_found() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runtestbedgone@example.com")
        .await;
    let org = server.create_org(&user, "Testbed Gone Org").await;
    let project = server
        .create_v0_project(&user, &org, "Testbed Gone Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let spec = create_spec(&server, &user, "Testbed Gone Spec").await;
    push_test_image(&server, &project, &user, "v1").await;
    let image = format!("localhost/{project_slug}:v1");
    let post = |path: &str, body: &serde_json::Value| {
        server
            .client
            .post(server.api_url(path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(body)
            .send()
    };

    for (label, testbed_spec, archived, field, value) in [
        (
            "the run clears its spec",
            Some(&spec.slug),
            "NULL",
            "spec_reset",
            serde_json::json!(true),
        ),
        (
            "the job takes its spec and unarchives it",
            Some(&spec.slug),
            "1",
            "job",
            serde_json::json!({ "image": image }),
        ),
        (
            "the job gives it a spec",
            None,
            "NULL",
            "job",
            serde_json::json!({ "image": image, "spec": spec.slug }),
        ),
    ] {
        let created = post(
            &format!("/v0/projects/{project_slug}/testbeds"),
            &serde_json::json!({ "name": "gone", "spec": testbed_spec }),
        )
        .await
        .expect("Request failed");
        assert_eq!(created.status(), StatusCode::CREATED, "{label}");
        server
            .db_conn()
            .batch_execute(&format!(
                "UPDATE testbed SET archived = {archived};
                CREATE TRIGGER deletes BEFORE UPDATE ON testbed
                BEGIN DELETE FROM testbed WHERE id = OLD.id; END"
            ))
            .expect("Failed to create the trigger");
        let mut run = serde_json::json!({
            "project": project_slug,
            "branch": "main",
            "testbed": "gone",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [bmf_results().to_string()],
        });
        run[field] = value;

        let resp = post("/v0/run", &run).await.expect("Request failed");

        let status = resp.status();
        let body: serde_json::Value = resp.json().await.expect("Failed to parse the error");
        assert_eq!(status, StatusCode::NOT_FOUND, "{label}: {body}");
        assert_eq!(body["error_code"], "testbed_not_found", "{label}: {body}");
        server
            .db_conn()
            .batch_execute("DROP TRIGGER deletes")
            .expect("Failed to drop the trigger");
    }
}

// POST /v0/run with a job timeout: kept under the free maximum, and clamped to it above
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_timeout() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob8@example.com").await;
    let org = server.create_org(&user, "Timeout Org").await;
    let project = server.create_project(&user, &org, "Timeout Project").await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // The organization is claimed and has no plan, so the free maximum applies.
    for (requested, stored) in [
        (120, bencher_json::Timeout::try_from(120).unwrap()),
        (1200, bencher_json::Timeout::FREE_MAX),
    ] {
        let body = serde_json::json!({
            "project": project_slug,
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [bmf_results().to_string()],
            "job": {
                "image": format!("localhost/{project_slug}:v1"),
                "timeout": requested
            }
        });
        let resp = server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&body)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED);
        let report: JsonReport = resp.json().await.expect("Failed to parse response");

        let jobs = list_project_jobs(&server, &user, project_slug).await;
        let job = jobs
            .iter()
            .find(|job| job.report == report.uuid)
            .expect("No job for the report");
        assert_eq!(job.timeout, stored, "requested {requested}");
    }
}

// POST /v0/run with explicit testbed, no job, with fallback spec → OK, no job created
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_explicit_testbed_no_job_with_fallback_spec() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "run_explicit_nojob_fb@example.com")
        .await;
    let org = server.create_org(&user, "Explicit NoJob FB Org").await;
    let project = server
        .create_v0_project(&user, &org, "Explicit NoJob FB Project")
        .await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()]
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // No job should be created even though a fallback spec exists
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert!(jobs.is_empty(), "Expected no jobs, got {}", jobs.len());
}

// POST /v0/run with derived testbed (no --testbed), no job, no fallback → OK, no job
// This is the regression test for the bug where RunTestbed::Derived incorrectly
// entered the job resolution path even without a job being requested.
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_no_testbed_no_job_succeeds() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "run_derived_nojob@example.com")
        .await;
    let org = server.create_org(&user, "Derived NoJob Org").await;
    let project = server
        .create_v0_project(&user, &org, "Derived NoJob Project")
        .await;

    // No spec, no fallback — just a plain run without --testbed and without --job
    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()]
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert!(jobs.is_empty(), "Expected no jobs, got {}", jobs.len());
}

// POST /v0/run with derived testbed (no --testbed), no job, with fallback → OK, no job
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_no_testbed_no_job_with_fallback_spec_succeeds() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "run_derived_nojob_fb@example.com")
        .await;
    let org = server.create_org(&user, "Derived NoJob FB Org").await;
    let project = server
        .create_v0_project(&user, &org, "Derived NoJob FB Project")
        .await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()]
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // No job should be created even though a fallback spec exists
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert!(jobs.is_empty(), "Expected no jobs, got {}", jobs.len());
}

// POST /v0/run with derived testbed (no --testbed), with job, no spec, no fallback → 400
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_derived_no_spec_fails() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "run_derived_job_nospec@example.com")
        .await;
    let org = server.create_org(&user, "Derived Job NoSpec Org").await;
    let project = server
        .create_project(&user, &org, "Derived Job NoSpec Project")
        .await;

    // Push OCI image (no spec created)
    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Submit run WITHOUT testbed, WITH job, no spec and no fallback
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // Should fail because no spec is available
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// POST /v0/run with job when no runners exist — job stays Pending
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_no_runners_stays_pending() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_norunners@example.com")
        .await;
    let org = server.create_org(&user, "No Runners Org").await;
    let project = server
        .create_project(&user, &org, "No Runners Project")
        .await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Submit run with job
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Verify no runners exist
    let resp = server
        .client
        .get(server.api_url("/v0/runners"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Failed to list runners");
    assert_eq!(resp.status(), StatusCode::OK);
    let runners: JsonRunners = resp.json().await.expect("Failed to parse runners response");
    assert!(runners.0.is_empty(), "Expected no runners");

    // Verify job is still Pending (not claimed, not failed)
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1, "Expected exactly one job");
    assert_eq!(
        jobs[0].status,
        bencher_json::JobStatus::Pending,
        "Job should remain Pending with no runners"
    );
}

// POST /v0/run with invalid image reference fails
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_invalid_image_fails() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_invalid_img@example.com")
        .await;
    let org = server.create_org(&user, "Invalid Img Org").await;
    let project = server
        .create_project(&user, &org, "Invalid Img Project")
        .await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    // Submit run with an invalid image reference (empty string)
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": ""
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// POST /v0/run with unsupported registry — validation fails before report creation
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_validation_failure_no_report() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_val_fail@example.com")
        .await;
    let org = server.create_org(&user, "Val Fail Org").await;
    let project = server.create_project(&user, &org, "Val Fail Project").await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    // Use an external registry that is not supported
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": "ghcr.io/some-user/some-image:v1"
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // Verify no report was created
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/reports")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Failed to list reports");
    assert_eq!(resp.status(), StatusCode::OK);
    let reports: JsonReports = resp.json().await.expect("Failed to parse reports response");
    assert!(
        reports.0.is_empty(),
        "Expected no reports after validation failure, got {}",
        reports.0.len()
    );
}

// POST /v0/run with job but no authentication on a claimed project — fails
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_unauthenticated_with_job_fails() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob_unauth@example.com").await;
    let org = server.create_org(&user, "Unauth Job Org").await;
    let project = server
        .create_project(&user, &org, "Unauth Job Project")
        .await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Submit run with job but NO Authorization header
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // Organization is claimed (has members), so unauthenticated requests are rejected
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Verify no jobs were created
    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert!(jobs.is_empty(), "Expected no jobs, got {}", jobs.len());
}

// POST /v0/run with job referencing an archived spec — fails
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_archived_spec_fails() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_archived@example.com")
        .await;
    let org = server.create_org(&user, "Archived Spec Org").await;
    let project = server
        .create_project(&user, &org, "Archived Spec Project")
        .await;

    // Create a spec then archive it
    let spec = create_spec(&server, &user, "Archived Spec").await;
    let body = serde_json::json!({"archived": true});
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/specs/{}", spec.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Failed to archive spec");
    assert_eq!(resp.status(), StatusCode::OK);

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    // Submit run with job referencing the archived spec
    let archived_slug: &str = spec.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1"),
            "spec": archived_slug
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // from_active_resource_id filters archived specs, so this should 404
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// POST /v0/run with job — verify priority is Free for a claimed org with no billing plan
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_priority_free() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_priority@example.com")
        .await;
    let org = server.create_org(&user, "Priority Org").await;
    let project = server.create_project(&user, &org, "Priority Project").await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Verify priority is Free (org is claimed, no billing plan)
    {
        use bencher_schema::schema;
        use diesel::{QueryDsl as _, RunQueryDsl as _};
        let mut conn = server.db_conn();
        let stored_priority: bencher_json::Priority = schema::job::table
            .select(schema::job::priority)
            .first(&mut conn)
            .expect("Failed to query job priority");
        assert_eq!(
            stored_priority,
            bencher_json::Priority::Free,
            "Priority should be Free for a claimed org with no billing plan"
        );
    }
}

// POST /v0/run with job config fields (entrypoint, cmd, env, profile): verify round-trip
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_config_fields() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob_config@example.com").await;
    let org = server.create_org(&user, "Config Org").await;
    let project = server.create_project(&user, &org, "Config Project").await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1"),
            "entrypoint": ["/bin/sh", "-c"],
            "cmd": ["echo", "hello"],
            "env": {"MY_VAR": "my_value", "OTHER": "123"},
            "profile": true
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Query config from DB and verify entrypoint, cmd, env round-trip
    {
        use bencher_schema::schema;
        use diesel::{QueryDsl as _, RunQueryDsl as _};
        let mut conn = server.db_conn();
        let stored_config: String = schema::job::table
            .select(schema::job::config)
            .first(&mut conn)
            .expect("Failed to query job config");
        let config: bencher_json::JsonJobConfig =
            serde_json::from_str(&stored_config).expect("Failed to parse job config");

        assert_eq!(
            config.entrypoint.as_deref(),
            Some(["/bin/sh".to_owned(), "-c".to_owned()].as_slice()),
            "Entrypoint should round-trip"
        );
        assert_eq!(
            config.cmd.as_deref(),
            Some(["echo".to_owned(), "hello".to_owned()].as_slice()),
            "Cmd should round-trip"
        );
        let env = config.env.as_ref().expect("env should be present");
        assert_eq!(env.get("MY_VAR").map(String::as_str), Some("my_value"));
        assert_eq!(env.get("OTHER").map(String::as_str), Some("123"));
        assert_eq!(config.profile, Some(true));
    }
}

/// The resolved `bmf_version` rides into the job config beside `average` and
/// `fold`: the version the payload declared, or the project's when it declared none.
///
/// The user is the server's first signup, which makes them its admin, so they can
/// put the project at `project_version` before the run.
#[cfg(feature = "plus")]
async fn stored_job_bmf_version(
    project_version: BmfVersion,
    bmf_version: Option<u8>,
    label: &str,
) -> Option<BmfVersion> {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", &format!("runjob_bmf_{label}@example.com"))
        .await;
    let org = server
        .create_org(&user, &format!("Bmf Job Org {label}"))
        .await;
    let project = server
        .create_project(&user, &org, &format!("Bmf Job Project {label}"))
        .await;
    set_project_bmf_version(&server, &user, &project, project_version).await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let mut body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v1"),
        }
    });
    if let Some(bmf_version) = bmf_version
        && let Some(object) = body.as_object_mut()
    {
        object.insert("bmf_version".to_owned(), serde_json::json!(bmf_version));
    }

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "POST run with a job");

    // A pending job's config is not listed, so it is read from the row.
    {
        use bencher_json::project::report::{Adapter, ParseOutcome};
        use bencher_schema::schema;
        use diesel::{QueryDsl as _, RunQueryDsl as _};
        let mut conn = server.db_conn();
        let stored_config: String = schema::job::table
            .select(schema::job::config)
            .first(&mut conn)
            .expect("Failed to query job config");
        let config: bencher_json::JsonJobConfig =
            serde_json::from_str(&stored_config).expect("Failed to parse job config");
        // The job's report is read at the job's version, and nothing is parsed yet.
        let report: (Option<BmfVersion>, Option<Adapter>, Option<ParseOutcome>) =
            schema::report::table
                .select((
                    schema::report::bmf_version,
                    schema::report::resolved_adapter,
                    schema::report::parse_outcome,
                ))
                .first(&mut conn)
                .expect("Failed to query the job's report");
        assert_eq!(report, (config.bmf_version, None, None), "{label}");
        config.bmf_version
    }
}

// POST /v0/run with job and bmf_version stores the declared version on the job config
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_stores_bmf_version() {
    assert_eq!(
        stored_job_bmf_version(BmfVersion::V0, Some(1), "declared").await,
        Some(BmfVersion::V1),
        "a job declared at version 1 carries version 1"
    );
}

// POST /v0/run with job and an explicit bmf_version 0 on a project at 1 stores 0
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_stores_explicit_bmf_version_0_on_a_project_at_1() {
    assert_eq!(
        stored_job_bmf_version(BmfVersion::V1, Some(0), "declared0").await,
        Some(BmfVersion::V0),
        "a job declared at version 0 carries version 0 whatever the project says"
    );
}

// POST /v0/run with job and no bmf_version stores the project's version on the job config
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_stores_the_projects_bmf_version_when_absent() {
    assert_eq!(
        stored_job_bmf_version(BmfVersion::V0, None, "absent0").await,
        Some(BmfVersion::V0),
        "a job posted without the key on a project at 0 carries version 0"
    );
    assert_eq!(
        stored_job_bmf_version(BmfVersion::V1, None, "absent1").await,
        Some(BmfVersion::V1),
        "a job posted without the key on a project at 1 carries version 1"
    );
}

// POST /v0/run with job stores the first 64 measures the run keeps on the job config, where the
// job's results are processed, and the report warns of the entries cut when the run is posted
//
// Kills: a job config that loses the kept measures or keeps them uncut, and a cut that warns of
// nothing for a job, whose stored list has nothing left to cut, or warns of a count other than
// the entries cut.
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_stores_the_first_64_kept_measures() {
    use bencher_schema::schema;
    use diesel::QueryDsl as _;

    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob_keep@example.com").await;
    let org = server.create_org(&user, "Keep Job Org").await;
    let project = server.create_project(&user, &org, "Keep Job Project").await;
    create_fallback_spec(&server, &user).await;
    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let measures = ["latency".to_owned(), "Throughput".to_owned()]
        .into_iter()
        .chain((2..66).map(|n| format!("m{n}")))
        .collect::<Vec<_>>();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [],
        "settings": { "measures": measures },
        "job": {
            "image": format!("localhost/{project_slug}:v1"),
        }
    });
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "POST run with a job");
    let report: JsonReport = resp.json().await.expect("Failed to parse the report");
    assert_eq!(
        report.warnings,
        Some(vec![JsonReportWarning {
            resource: ReportWarningResource::Measure,
            action: ReportWarningAction::Ignore,
            count: 2,
        }])
    );

    let stored_config: String = schema::job::table
        .select(schema::job::config)
        .first(&mut server.db_conn())
        .expect("Failed to query job config");
    let config: serde_json::Value =
        serde_json::from_str(&stored_config).expect("Failed to parse job config");
    assert_eq!(
        config.get("measures"),
        Some(&serde_json::json!(measures[..64]))
    );
}

// POST /v0/run with job stores the run's benchmark prefix on the job config, where the job's
// results are processed
//
// Kills: a job config built from the run without the prefix.
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_stores_the_benchmark_prefix() {
    use bencher_schema::schema;
    use diesel::QueryDsl as _;

    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob_prefix@example.com").await;
    let org = server.create_org(&user, "Prefix Job Org").await;
    let project = server
        .create_project(&user, &org, "Prefix Job Project")
        .await;
    create_fallback_spec(&server, &user).await;
    let project_slug: &str = project.slug.as_ref();
    push_test_image(&server, &project, &user, "v1").await;

    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [],
        "settings": { "benchmark_prefix": "api " },
        "job": {
            "image": format!("localhost/{project_slug}:v1"),
        }
    });
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "POST run with a job");

    let stored_config: String = schema::job::table
        .select(schema::job::config)
        .first(&mut server.db_conn())
        .expect("Failed to query job config");
    let config: serde_json::Value =
        serde_json::from_str(&stored_config).expect("Failed to parse job config");
    assert_eq!(
        config.get("benchmark_prefix"),
        Some(&serde_json::json!("api "))
    );
}

// POST /v0/run with job referencing a nonexistent tag — fails
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_nonexistent_tag_fails() {
    let server = TestServer::new().await;
    let user = server.signup("Job User", "runjob_notag@example.com").await;
    let org = server.create_org(&user, "No Tag Org").await;
    let project = server.create_project(&user, &org, "No Tag Project").await;

    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    // Do NOT push any image — reference a tag that does not exist
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()],
        "job": {
            "image": format!("localhost/{project_slug}:v999")
        }
    });

    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // OCI digest resolution should fail for nonexistent tag
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// POST /v0/run - idempotency key returns same report on retry
#[tokio::test]
async fn run_post_idempotency_key_returns_same_report() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "idempotency@example.com").await;
    let org = server.create_org(&user, "Idempotency Org").await;
    let project = server
        .create_v0_project(&user, &org, "Idempotency Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let idempotency_key = uuid::Uuid::new_v4().to_string();
    let body = serde_json::json!({
        "project": project_slug,
        "idempotency_key": idempotency_key,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()]
    });

    // First submission
    let resp1 = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("First request failed");
    assert_eq!(resp1.status(), StatusCode::CREATED);
    let report1: JsonReport = resp1.json().await.expect("Failed to parse first response");

    // Second submission with same idempotency key returns same report
    let resp2 = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Second request failed");
    assert_eq!(resp2.status(), StatusCode::CREATED);
    let report2: JsonReport = resp2.json().await.expect("Failed to parse second response");

    assert_eq!(report1.uuid, report2.uuid);
}

// POST /v0/run - a retry with the same idempotency key returns the warnings of the stored report
#[tokio::test]
async fn run_post_idempotency_key_returns_the_same_warnings() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "idempotencywarn@example.com")
        .await;
    let org = server.create_org(&user, "Idempotency Warn Org").await;
    let project = server
        .create_project(&user, &org, "Idempotency Warn Project")
        .await;

    // 34 metric names on one measure, two past the per measure cap of 32.
    let names = (1..=34)
        .map(|n| (format!("p{n}"), serde_json::json!(n)))
        .collect::<serde_json::Map<_, _>>();
    let results = serde_json::json!({ "bench": [{ "measures": { "latency": names } }] });
    let body = serde_json::json!({
        "project": project.slug,
        "idempotency_key": uuid::Uuid::new_v4().to_string(),
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [results.to_string()],
        "bmf_version": 1,
    });
    let skipped = Some(vec![JsonReportWarning {
        resource: ReportWarningResource::Metric,
        action: ReportWarningAction::Skip,
        count: 2,
    }]);

    for attempt in ["first", "retry"] {
        let resp = server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&body)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED, "{attempt}");
        let report: JsonReport = resp.json().await.expect("Failed to parse the report");
        assert_eq!(report.warnings, skipped, "{attempt}");
    }
}

// POST /v0/run - parallel runs that reset a new branch with one key share its first head
#[tokio::test]
async fn run_post_resets_with_one_start_point_idempotency_key_share_one_head() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "start_point_idempotency@example.com")
        .await;
    let org = server
        .create_org(&user, "Start Point Idempotency Org")
        .await;
    let project = server
        .create_v0_project(&user, &org, "Start Point Idempotency Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let run = |branch: &str, start_point: serde_json::Value| {
        serde_json::json!({
            "project": project_slug,
            "branch": branch,
            "start_point": start_point,
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [bmf_results().to_string()]
        })
    };
    let post = async |body: &serde_json::Value| -> JsonReport {
        let resp = server
            .client
            .post(server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(body)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED);
        resp.json().await.expect("Failed to parse the report")
    };

    post(&run("main", serde_json::Value::Null)).await;
    let key = HeadIdempotencyKey::new();
    let reset = |key: HeadIdempotencyKey| {
        run(
            "feature",
            serde_json::json!({ "branch": "main", "reset": true, "idempotency_key": key }),
        )
    };

    let first = post(&reset(key)).await;
    let second = post(&reset(key)).await;
    assert_eq!(first.branch.head.uuid, second.branch.head.uuid);
    assert!(first.branch.head.start_point.is_some());

    let other = post(&reset(HeadIdempotencyKey::new())).await;
    assert_ne!(other.branch.head.uuid, first.branch.head.uuid);

    // A key without a reset is not kept on a new branch, so a later reset with it makes a new head.
    let unkept = HeadIdempotencyKey::new();
    let created = post(&run(
        "unkept",
        serde_json::json!({ "branch": "main", "idempotency_key": unkept }),
    ))
    .await;
    let reset = post(&run(
        "unkept",
        serde_json::json!({ "branch": "main", "reset": true, "idempotency_key": unkept }),
    ))
    .await;
    assert_ne!(created.branch.head.uuid, reset.branch.head.uuid);
}

// POST /v0/run - different idempotency keys create different reports
#[tokio::test]
async fn run_post_different_idempotency_keys_create_different_reports() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "idempotency_diff@example.com")
        .await;
    let org = server.create_org(&user, "Idempotency Diff Org").await;
    let project = server
        .create_v0_project(&user, &org, "Idempotency Diff Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let bmf = bmf_results().to_string();

    let body1 = serde_json::json!({
        "project": project_slug,
        "idempotency_key": uuid::Uuid::new_v4().to_string(),
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf]
    });

    let body2 = serde_json::json!({
        "project": project_slug,
        "idempotency_key": uuid::Uuid::new_v4().to_string(),
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf]
    });

    let resp1 = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body1)
        .send()
        .await
        .expect("First request failed");
    assert_eq!(resp1.status(), StatusCode::CREATED);
    let report1: JsonReport = resp1.json().await.expect("Failed to parse first response");

    let resp2 = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body2)
        .send()
        .await
        .expect("Second request failed");
    assert_eq!(resp2.status(), StatusCode::CREATED);
    let report2: JsonReport = resp2.json().await.expect("Failed to parse second response");

    assert_ne!(report1.uuid, report2.uuid);
}

// POST /v0/run - no idempotency key always creates new reports
#[tokio::test]
async fn run_post_no_idempotency_key_creates_new_reports() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "no_idempotency@example.com")
        .await;
    let org = server.create_org(&user, "No Idempotency Org").await;
    let project = server
        .create_v0_project(&user, &org, "No Idempotency Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [bmf_results().to_string()]
    });

    let resp1 = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("First request failed");
    assert_eq!(resp1.status(), StatusCode::CREATED);
    let report1: JsonReport = resp1.json().await.expect("Failed to parse first response");

    let resp2 = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Second request failed");
    assert_eq!(resp2.status(), StatusCode::CREATED);
    let report2: JsonReport = resp2.json().await.expect("Failed to parse second response");

    // Without idempotency key, each submission creates a new report
    assert_ne!(report1.uuid, report2.uuid);
}

// --- Job callbacks ---

#[cfg(feature = "plus")]
const URL_PATH_MARKER: &str = "URLPATH-7c1d";
#[cfg(feature = "plus")]
const URL_QUERY_MARKER: &str = "URLQUERY-2b9e";
#[cfg(feature = "plus")]
const HEADER_MARKER: &str = "HEADERVALUE-5e3a";
#[cfg(feature = "plus")]
const BODY_MARKER: &str = "BODYTEXT-8f04";
#[cfg(feature = "plus")]
const CALLBACK_MARKERS: [&str; 4] = [
    URL_PATH_MARKER,
    URL_QUERY_MARKER,
    HEADER_MARKER,
    BODY_MARKER,
];

/// A callback whose URL path, URL query, header value, and body each carry a distinct marker.
#[cfg(feature = "plus")]
fn marked_callback() -> serde_json::Value {
    serde_json::json!({
        "url": format!("https://receiver.example/hooks/{URL_PATH_MARKER}?key={URL_QUERY_MARKER}"),
        "headers": { "Authorization": format!("Bearer {HEADER_MARKER}") },
        "body": { "note": BODY_MARKER, "job": "{{ job.uuid }}", "status": "{{ job.status }}" },
    })
}

/// The GitHub Actions dispatch that `bencher run` composed with `--ci-callback-token`.
#[cfg(feature = "plus")]
fn bencher_run_dispatch() -> serde_json::Value {
    serde_json::json!({
        "url": "https://api.github.com/repos/owner/repo/dispatches",
        "headers": {
            "Accept": "application/vnd.github+json",
            "Authorization": format!("Bearer {HEADER_MARKER}"),
            "X-GitHub-Api-Version": "2022-11-28",
        },
        "body": {
            "event_type": "bencher_run",
            "client_payload": { "bencher": { "project": "{{ project.slug }}", "job": "{{ job.uuid }}" } },
        },
    })
}

/// A job on an image named by digest, which the registry resolves without a push.
#[cfg(feature = "plus")]
fn digest_job(project_slug: &str, callback: Option<serde_json::Value>) -> serde_json::Value {
    let image = format!("localhost/{project_slug}@sha256:{}", "a".repeat(64));
    match callback {
        Some(callback) => serde_json::json!({ "image": image, "callback": callback }),
        None => serde_json::json!({ "image": image }),
    }
}

/// Submit a run of `job` and return the response status and body.
#[cfg(feature = "plus")]
async fn post_job_run(
    server: &TestServer,
    user: &bencher_api_tests::TestUser,
    project_slug: &str,
    job: serde_json::Value,
) -> (StatusCode, String) {
    let body = format!(
        r#"{{"project":"{project_slug}","branch":"main","testbed":"localhost","start_time":"2024-01-01T00:00:00Z","end_time":"2024-01-01T00:01:00Z","results":[],"job":{job}}}"#
    );
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    (
        status,
        resp.text().await.expect("Failed to read the response"),
    )
}

/// GET a path as `user` and return the raw body.
#[cfg(feature = "plus")]
async fn get_text(server: &TestServer, user: &bencher_api_tests::TestUser, path: &str) -> String {
    let resp = server
        .client
        .get(server.api_url(path))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "GET {path}");
    resp.text().await.expect("Failed to read the response")
}

#[cfg(feature = "plus")]
fn job_count(server: &TestServer) -> i64 {
    use bencher_schema::schema;
    use diesel::{QueryDsl as _, RunQueryDsl as _};
    schema::job::table
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count jobs")
}

#[cfg(feature = "plus")]
fn job_callback_count(server: &TestServer) -> i64 {
    use bencher_schema::schema;
    use diesel::{QueryDsl as _, RunQueryDsl as _};
    schema::job_callback::table
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count job callbacks")
}

/// The stored callback of a job.
#[cfg(feature = "plus")]
fn stored_callback(server: &TestServer, job_uuid: bencher_json::JobUuid) -> QueryJobCallback {
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    let mut conn = server.db_conn();
    let job_id = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::id)
        .first(&mut conn)
        .expect("Failed to get the job");
    QueryJobCallback::get(&mut conn, job_id).expect("Failed to get the job's callback")
}

#[cfg(feature = "plus")]
fn assert_no_marker(text: &str, what: &str) {
    for marker in CALLBACK_MARKERS {
        assert!(!text.contains(marker), "{what} holds {marker}: {text}");
    }
}

// A licensed organization's plan resolves through the production path, so its jobs run at Plus priority
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_priority_plus_for_a_licensed_org() {
    use bencher_schema::schema;
    use diesel::{QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_licensed@example.com")
        .await;
    let org = server.create_org(&user, "Licensed Org").await;
    server.license_org(&user, &org).await;
    let project = server.create_project(&user, &org, "Licensed Project").await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let (status, body) =
        post_job_run(&server, &user, project_slug, digest_job(project_slug, None)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1, "one job");
    let priority: bencher_json::Priority = schema::job::table
        .select(schema::job::priority)
        .first(&mut server.db_conn())
        .expect("Failed to query job priority");
    assert_eq!(priority, bencher_json::Priority::Plus, "a licensed plan");
}

// The response to a job run for an organization whose license is in its grace warns with the
// term end and the expiration, though the job's results come later
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_warns_of_a_license_in_its_grace() {
    use bencher_api_tests::license::{DAY, TEST_LICENSE_SERIES, after, sign_license};
    use bencher_json::organization::plan::{JsonLicenseGrace, JsonReportLicense};

    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_license_grace@example.com")
        .await;
    let org = server.create_org(&user, "Grace License Org").await;
    let now = server.now();
    let term_end = after(now, -DAY);
    server
        .license_org_with(
            &user,
            &org,
            &sign_license(
                org.uuid,
                TEST_LICENSE_SERIES,
                after(now, -40 * DAY),
                term_end,
            ),
        )
        .await;
    let project = server
        .create_project(&user, &org, "Grace License Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let (status, body) =
        post_job_run(&server, &user, project_slug, digest_job(project_slug, None)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert!(report.job.is_some(), "a job run");
    assert_eq!(
        report.license,
        Some(JsonReportLicense {
            over: None,
            grace: Some(JsonLicenseGrace {
                term_end,
                expiration: after(term_end, 30 * DAY),
            }),
        })
    );
}

// POST /v0/run with a callback for a paid organization seals it to the job
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_callback_is_sealed_for_a_paid_org() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_paid@example.com")
        .await;
    let org = server.create_org(&user, "Callback Paid Org").await;
    server.license_org(&user, &org).await;
    let project = server
        .create_project(&user, &org, "Callback Paid Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let (status, body) = post_job_run(
        &server,
        &user,
        project_slug,
        digest_job(project_slug, Some(marked_callback())),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1, "one job");
    let job = jobs.first().expect("one job");
    assert_eq!(
        serde_json::to_value(job.callback).expect("Failed to serialize the callback"),
        serde_json::json!({ "state": "pending", "status": null }),
        "the job shows its callback pending"
    );

    let stored = stored_callback(&server, job.uuid);
    let sealed = stored
        .request
        .expect("a pending callback holds its sealed request");
    let key = &server.context().callback_key;
    let expected: bencher_json::JsonNewCallback =
        serde_json::from_value(marked_callback()).expect("Invalid callback");
    assert_eq!(
        key.open(job.uuid, &sealed)
            .expect("It opens for its own job"),
        serde_json::to_vec(&expected).expect("Failed to serialize the callback"),
        "the sealed plaintext is the request as JSON"
    );
    assert!(
        key.open(bencher_json::JobUuid::new(), &sealed).is_err(),
        "the seal binds the job"
    );
}

// POST /v0/run with a callback and no plan accepts the run and skips the callback
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_callback_is_skipped_without_a_plan() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_skip@example.com")
        .await;
    let org = server.create_org(&user, "Callback Skip Org").await;
    let project = server
        .create_project(&user, &org, "Callback Skip Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let (status, body) = post_job_run(
        &server,
        &user,
        project_slug,
        digest_job(project_slug, Some(marked_callback())),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1, "one job");
    let job = jobs.first().expect("one job");
    assert_eq!(
        serde_json::to_value(job.callback).expect("Failed to serialize the callback"),
        serde_json::json!({ "state": "skipped", "status": null }),
        "the job shows its callback skipped"
    );
    let stored = stored_callback(&server, job.uuid);
    assert!(
        stored.request.is_none(),
        "nothing is sealed for a skipped callback"
    );
}

/// Submit a run of `job` without authentication, which creates `project_slug`, named from the
/// run's context, in an unclaimed organization, and return the run's job.
#[cfg(feature = "plus")]
async fn post_unclaimed_job_run(
    server: &TestServer,
    project_slug: &str,
    job: serde_json::Value,
) -> bencher_json::JobUuid {
    let run = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [],
        "context": { "bencher.dev/v0/repo/name": project_slug },
        "job": job,
    });
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .json(&run)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read the response");
    assert_eq!(status, StatusCode::CREATED, "the run is accepted: {body}");
    run_job(&body)
}

/// The job of a run, from the run's response body.
#[cfg(feature = "plus")]
fn run_job(body: &str) -> bencher_json::JobUuid {
    let report: JsonReport = serde_json::from_str(body).expect("Failed to parse the report");
    report.job.expect("the run has a job")
}

/// A job of a public project, read without authentication.
#[cfg(feature = "plus")]
async fn get_public_job(
    server: &TestServer,
    project_slug: &str,
    job_uuid: bencher_json::JobUuid,
) -> JsonJob {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/jobs/{job_uuid}")))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "the project is public");
    resp.json().await.expect("Failed to parse the job")
}

// POST /v0/run with the GitHub Actions dispatch, for a claimed project without a plan, skips it as
// any other callback is skipped
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_callback_skips_the_dispatch_for_a_free_claimed_project() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_dispatch@example.com")
        .await;
    let org = server.create_org(&user, "Callback Dispatch Org").await;
    let project = server
        .create_project(&user, &org, "Callback Dispatch Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let (status, body) = post_job_run(
        &server,
        &user,
        project_slug,
        digest_job(project_slug, Some(bencher_run_dispatch())),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let job_uuid = run_job(&body);
    let job = get_public_job(&server, project_slug, job_uuid).await;
    assert_eq!(
        serde_json::to_value(job.callback).expect("Failed to serialize the callback"),
        serde_json::json!({ "state": "skipped", "status": null }),
        "a claimed project skips the dispatch without a plan"
    );
    let stored = stored_callback(&server, job_uuid);
    assert!(
        stored.request.is_none(),
        "nothing is sealed for a skipped callback"
    );
}

// POST /v0/run with a callback for an unclaimed project accepts the run and skips the callback,
// even the GitHub Actions dispatch
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_callback_is_skipped_for_an_unclaimed_project() {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", "runjob_cb_unclaimed@example.com")
        .await;
    create_fallback_spec(&server, &admin).await;

    let project_slug = "callback-unclaimed-project";
    let job_uuid = post_unclaimed_job_run(
        &server,
        project_slug,
        digest_job(project_slug, Some(bencher_run_dispatch())),
    )
    .await;
    let job = get_public_job(&server, project_slug, job_uuid).await;
    assert_eq!(
        serde_json::to_value(job.callback).expect("Failed to serialize the callback"),
        serde_json::json!({ "state": "skipped", "status": null }),
        "an unclaimed project skips the dispatch"
    );
    let stored = stored_callback(&server, job_uuid);
    assert!(
        stored.request.is_none(),
        "nothing is sealed for a skipped callback"
    );
}

// POST /v0/run by an authenticated user on a project created without authentication claims its
// organization, and that run is claimed: its job runs at Free priority with the Free timeout
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_that_claims_its_project_runs_as_claimed() {
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_claiming@example.com")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug = "callback-claiming-project";
    post_unclaimed_job_run(&server, project_slug, digest_job(project_slug, None)).await;

    let (status, body) =
        post_job_run(&server, &user, project_slug, digest_job(project_slug, None)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let job_uuid = run_job(&body);
    let job = get_public_job(&server, project_slug, job_uuid).await;
    assert_eq!(
        job.timeout,
        bencher_json::Timeout::FREE_MAX,
        "the Free timeout"
    );
    let priority: bencher_json::Priority = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::priority)
        .first(&mut server.db_conn())
        .expect("Failed to query job priority");
    assert_eq!(priority, bencher_json::Priority::Free, "Free priority");
}

// POST /v0/run with a callback for an organization whose license has expired skips it, as its job
// runs at Free priority. An expired license is no license, so the project is public.
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_callback_is_skipped_for_an_expired_license() {
    use bencher_api_tests::license::{DAY, TEST_LICENSE_SERIES, after, sign_license};
    use bencher_schema::schema;
    use diesel::{QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_expired_license@example.com")
        .await;
    let org = server
        .create_org(&user, "Callback Expired License Org")
        .await;
    let now = server.now();
    server.store_license(
        &org,
        &sign_license(
            org.uuid,
            TEST_LICENSE_SERIES,
            after(now, -400 * DAY),
            after(now, -31 * DAY),
        ),
    );
    let project = server
        .create_project(&user, &org, "Callback Expired License Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let (status, body) = post_job_run(
        &server,
        &user,
        project_slug,
        digest_job(project_slug, Some(marked_callback())),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let jobs = list_project_jobs(&server, &user, project_slug).await;
    assert_eq!(jobs.len(), 1, "one job");
    let job = jobs.first().expect("one job");
    assert_eq!(
        serde_json::to_value(job.callback).expect("Failed to serialize the callback"),
        serde_json::json!({ "state": "skipped", "status": null }),
        "the job shows its callback skipped"
    );
    let stored = stored_callback(&server, job.uuid);
    assert!(
        stored.request.is_none(),
        "nothing is sealed for a skipped callback"
    );
    let priority: bencher_json::Priority = schema::job::table
        .select(schema::job::priority)
        .first(&mut server.db_conn())
        .expect("Failed to query job priority");
    assert_eq!(
        priority,
        bencher_json::Priority::Free,
        "the gate and the priority agree"
    );
}

// A callback row that fails to insert rolls back the report and the job with it
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_callback_row_failure_creates_nothing() {
    use diesel::RunQueryDsl as _;

    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_rollback@example.com")
        .await;
    let org = server.create_org(&user, "Callback Rollback Org").await;
    server.license_org(&user, &org).await;
    let project = server
        .create_project(&user, &org, "Callback Rollback Project")
        .await;
    create_fallback_spec(&server, &user).await;
    diesel::sql_query(
        "CREATE TRIGGER block_job_callback BEFORE INSERT ON job_callback \
         BEGIN SELECT RAISE(ABORT, 'blocked'); END",
    )
    .execute(&mut server.db_conn())
    .expect("Failed to create trigger");

    let project_slug: &str = project.slug.as_ref();
    let (status, body) = post_job_run(
        &server,
        &user,
        project_slug,
        digest_job(project_slug, Some(marked_callback())),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_no_marker(&body, "the conflict body");
    assert_eq!(
        report_count(&server, &user, project_slug).await,
        0,
        "no report"
    );
    assert_eq!(job_count(&server), 0, "no job");
    assert_eq!(job_callback_count(&server), 0, "no callback");
}

// POST /v0/run with an invalid callback is refused and creates nothing
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_invalid_callback_creates_nothing() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_invalid@example.com")
        .await;
    let org = server.create_org(&user, "Callback Invalid Org").await;
    server.license_org(&user, &org).await;
    let project = server
        .create_project(&user, &org, "Callback Invalid Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    for (callback, message) in [
        (
            serde_json::json!({ "url": "http://receiver.example/hooks" }),
            "callback URL must use https",
        ),
        (
            serde_json::json!({
                "url": "https://receiver.example/hooks",
                "body": { "job": "{{ job.id }}" },
            }),
            "names an unknown value",
        ),
    ] {
        let (status, body) = post_job_run(
            &server,
            &user,
            project_slug,
            digest_job(project_slug, Some(callback)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains(message), "{body}");
    }
    assert_eq!(
        report_count(&server, &user, project_slug).await,
        0,
        "no report"
    );
    assert_eq!(job_count(&server), 0, "no job");
    assert_eq!(job_callback_count(&server), 0, "no callback");
}

// POST /v0/run with an image and no callback stores no callback
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_without_callback_stores_none() {
    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_none@example.com")
        .await;
    let org = server.create_org(&user, "Callback None Org").await;
    server.license_org(&user, &org).await;
    let project = server
        .create_project(&user, &org, "Callback None Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let (status, body) =
        post_job_run(&server, &user, project_slug, digest_job(project_slug, None)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    assert_eq!(job_count(&server), 1, "one job");
    assert_eq!(job_callback_count(&server), 0, "no callback");
    let jobs: serde_json::Value = serde_json::from_str(
        &get_text(&server, &user, &format!("/v0/projects/{project_slug}/jobs")).await,
    )
    .expect("Failed to parse the jobs");
    let job = jobs.get(0).expect("one job");
    assert!(job.get("callback").is_none(), "no callback key: {job}");
}

// The stored callback holds no plaintext: not in its row, the job's config, or anywhere in the database
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_callback_stores_no_plaintext() {
    use bencher_schema::schema;
    use diesel::{QueryDsl as _, RunQueryDsl as _};

    type RawRow = (i32, Option<Vec<u8>>, i32, i32, Option<i32>, i64, i64);

    let server = TestServer::new().await;
    let user = server
        .signup("Job User", "runjob_cb_plain@example.com")
        .await;
    create_fallback_spec(&server, &user).await;
    // One organization seals its callback, the other skips it.
    for (name, licensed) in [("Plaintext Paid", true), ("Plaintext Free", false)] {
        let org = server.create_org(&user, &format!("{name} Org")).await;
        if licensed {
            server.license_org(&user, &org).await;
        }
        let project = server
            .create_project(&user, &org, &format!("{name} Project"))
            .await;
        let project_slug: &str = project.slug.as_ref();
        let (status, body) = post_job_run(
            &server,
            &user,
            project_slug,
            digest_job(project_slug, Some(marked_callback())),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    assert_eq!(job_callback_count(&server), 2, "a sealed and a skipped row");

    let mut conn = server.db_conn();
    let rows: Vec<RawRow> = schema::job_callback::table
        .select((
            schema::job_callback::job_id,
            schema::job_callback::request,
            schema::job_callback::state,
            schema::job_callback::attempts,
            schema::job_callback::status,
            schema::job_callback::created,
            schema::job_callback::modified,
        ))
        .load(&mut conn)
        .expect("Failed to read the raw rows");
    assert_eq!(rows.len(), 2, "two rows");
    for row in &rows {
        let (_, sealed, ..) = row;
        let text = format!("{row:?}");
        assert_no_marker(&text, "a job_callback row");
        if let Some(sealed) = sealed {
            assert_no_marker(&String::from_utf8_lossy(sealed), "the sealed bytes");
        }
    }
    let configs: Vec<String> = schema::job::table
        .select(schema::job::config)
        .load(&mut conn)
        .expect("Failed to read the job configs");
    for config in &configs {
        assert_no_marker(config, "a job config");
    }
    drop(conn);

    let db_path = server.db_path().to_owned();
    for suffix in ["", "-wal", "-journal"] {
        let mut path = db_path.clone().into_os_string();
        path.push(suffix);
        if let Ok(bytes) = std::fs::read(&path) {
            assert_no_marker(&String::from_utf8_lossy(&bytes), "the database file");
        }
    }
}

// A callback never reaches the run response, the job, the report, or the server log
#[cfg(feature = "plus")]
#[tokio::test]
async fn run_post_with_job_callback_is_never_echoed() {
    let capture = bencher_api_tests::LogCapture::default();
    let server = TestServer::new_with_log(capture.logger()).await;
    let user = server
        .signup("Job User", "runjob_cb_echo@example.com")
        .await;
    let org = server.create_org(&user, "Callback Echo Org").await;
    server.license_org(&user, &org).await;
    let project = server
        .create_project(&user, &org, "Callback Echo Project")
        .await;
    create_fallback_spec(&server, &user).await;

    let project_slug: &str = project.slug.as_ref();
    let (status, body) = post_job_run(
        &server,
        &user,
        project_slug,
        digest_job(project_slug, Some(marked_callback())),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_no_marker(&body, "the run response");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");

    let list_text = get_text(&server, &user, &format!("/v0/projects/{project_slug}/jobs")).await;
    assert_no_marker(&list_text, "the job list");
    let jobs: JsonJobs = serde_json::from_str(&list_text).expect("Failed to parse the jobs");
    let job = jobs.0.first().expect("one job");
    let job_text = get_text(
        &server,
        &user,
        &format!("/v0/projects/{project_slug}/jobs/{}", job.uuid),
    )
    .await;
    assert_no_marker(&job_text, "the job");
    let report_text = get_text(
        &server,
        &user,
        &format!("/v0/projects/{project_slug}/reports/{}", report.uuid),
    )
    .await;
    assert_no_marker(&report_text, "the report");

    let log = capture.lines().join("\n");
    assert!(
        log.contains("request completed") && log.contains("/v0/run"),
        "the capture holds the server's request log: {log}"
    );
    assert_no_marker(&log, "the server log");
}
