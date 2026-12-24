#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for a report's profile, and the one to compare it with.

use bencher_api_tests::{TestProject, TestServer, TestUser, helpers::set_visibility};
use bencher_json::{
    ArtifactUuid, DateTime, JobStatus, JobUuid, JsonReport, Priority, ReportUuid,
    project::{
        Visibility,
        console::JsonConsoleReport,
        profile::{JsonReportProfile, MissingBaseReason},
    },
};
use bencher_schema::{macros::sql::last_insert_rowid, schema};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;

const BASE_HASH: &str = "1000000000000000000000000000000000000001";
const LATER_HASH: &str = "1000000000000000000000000000000000000002";
const CHANGE_HASH: &str = "2000000000000000000000000000000000000001";
/// A value of the job's environment, which no answer may hold.
const SECRET: &str = "hunter2";

struct Lab {
    server: TestServer,
    user: TestUser,
    project: TestProject,
    spec_id: i32,
    runner_id: i32,
}

async fn lab(label: &str) -> Lab {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", &format!("profiles-{label}@example.com"))
        .await;
    let org = server.create_org(&user, &format!("Profiles {label}")).await;
    let project = server
        .create_project(&user, &org, &format!("Profiles {label} Project"))
        .await;
    let mut conn = server.db_conn();
    diesel::insert_into(schema::spec::table)
        .values((
            schema::spec::uuid.eq("00000000-0000-0000-0000-000000000050"),
            schema::spec::name.eq("spec"),
            schema::spec::slug.eq("spec"),
            schema::spec::os.eq("linux"),
            schema::spec::architecture.eq("x86_64"),
            schema::spec::cpu.eq(2),
            schema::spec::memory.eq(1i64),
            schema::spec::disk.eq(1i64),
            schema::spec::network.eq(false),
            schema::spec::created.eq(DateTime::now()),
            schema::spec::modified.eq(DateTime::now()),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the spec");
    let spec_id = last_id(&mut conn);
    diesel::insert_into(schema::runner::table)
        .values((
            schema::runner::uuid.eq("00000000-0000-0000-0000-000000000060"),
            schema::runner::name.eq("runner"),
            schema::runner::slug.eq("runner"),
            schema::runner::key_hash.eq("0".repeat(64)),
            schema::runner::created.eq(DateTime::now()),
            schema::runner::modified.eq(DateTime::now()),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the runner");
    let runner_id = last_id(&mut conn);
    drop(conn);
    Lab {
        server,
        user,
        project,
        spec_id,
        runner_id,
    }
}

fn last_id(conn: &mut diesel::SqliteConnection) -> i32 {
    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get the row's id")
}

impl Lab {
    async fn send(
        &self,
        token: Option<&str>,
        request: reqwest::RequestBuilder,
    ) -> (StatusCode, String) {
        let request = if let Some(token) = token {
            request.header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
        } else {
            request
        };
        let response = request.send().await.expect("Request failed");
        let status = response.status();
        (
            status,
            response.text().await.expect("Failed to read the response"),
        )
    }

    /// A report on `branch`, started from `main` at `start_point`.
    async fn report(&self, branch: &str, hash: &str, start_point: Option<&str>) -> ReportUuid {
        let now = DateTime::now();
        let (status, body) = self
            .send(
                Some(&self.user.token),
                self.server
                    .client
                    .post(
                        self.server
                            .api_url(&format!("/v0/projects/{}/reports", self.project.slug)),
                    )
                    .json(&serde_json::json!({
                        "branch": branch,
                        "hash": hash,
                        "start_point": start_point.map(|hash| serde_json::json!({
                            "branch": "main",
                            "hash": hash,
                        })),
                        "testbed": "localhost",
                        "start_time": now,
                        "end_time": now,
                        "bmf_version": 0,
                        "results": [r#"{"bench": {"latency": {"value": 1.0}}}"#],
                        "settings": { "adapter": "json" },
                    })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        serde_json::from_str::<JsonReport>(&body)
            .expect("Failed to parse the report")
            .uuid
    }

    /// Give the report a job that ran 1 iteration and then took its profile.
    fn profile(&self, report: ReportUuid) -> ArtifactUuid {
        let mut conn = self.server.db_conn();
        let (report_id, project_id): (i32, i32) = schema::report::table
            .filter(schema::report::uuid.eq(report))
            .select((schema::report::id, schema::report::project_id))
            .first(&mut conn)
            .expect("Failed to get the report");
        let organization_id: i32 = schema::project::table
            .filter(schema::project::id.eq(project_id))
            .select(schema::project::organization_id)
            .first(&mut conn)
            .expect("Failed to get the organization");
        diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
            .set(schema::report::spec_id.eq(self.spec_id))
            .execute(&mut conn)
            .expect("Failed to set the report's spec");
        let config = serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": self.project.uuid,
            "digest": format!("sha256:{}", "0".repeat(64)),
            "image": "shop/bench:v1",
            "env": { "TOKEN": SECRET },
            "timeout": 3600,
            "profile": true,
        });
        let now = DateTime::now();
        diesel::insert_into(schema::job::table)
            .values((
                schema::job::uuid.eq(JobUuid::new()),
                schema::job::report_id.eq(report_id),
                schema::job::project_id.eq(project_id),
                schema::job::organization_id.eq(organization_id),
                schema::job::source_ip.eq("127.0.0.1"),
                schema::job::status.eq(JobStatus::Processed),
                schema::job::spec_id.eq(self.spec_id),
                schema::job::config.eq(config.to_string()),
                schema::job::timeout.eq(3600),
                schema::job::priority.eq(Priority::Plus),
                schema::job::created.eq(now),
                schema::job::modified.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the job");
        let job_id = last_id(&mut conn);
        diesel::insert_into(schema::job_execution::table)
            .values((
                schema::job_execution::uuid.eq(JobUuid::new()),
                schema::job_execution::job_id.eq(job_id),
                schema::job_execution::report_id.eq(report_id),
                schema::job_execution::iteration.eq(1),
                schema::job_execution::runner_id.eq(self.runner_id),
                schema::job_execution::timeout.eq(3600),
                schema::job_execution::status.eq(2),
                schema::job_execution::sent.eq(now),
                schema::job_execution::last_heartbeat.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the execution");
        let execution_id = last_id(&mut conn);
        let artifact = ArtifactUuid::new();
        diesel::insert_into(schema::artifact::table)
            .values((
                schema::artifact::uuid.eq(artifact),
                schema::artifact::report_id.eq(report_id),
                schema::artifact::job_execution_id.eq(execution_id),
                schema::artifact::iteration.eq(1),
                schema::artifact::path.eq("profile.pprof"),
                schema::artifact::kind.eq("pprof"),
                schema::artifact::digest.eq(format!("sha256:{}", "0".repeat(64))),
                schema::artifact::size.eq(1i64),
                schema::artifact::created.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the artifact");
        artifact
    }

    async fn get(&self, token: Option<&str>, path: &str) -> (StatusCode, String) {
        let url = self.server.api_url(path);
        self.send(token, self.server.client.get(url)).await
    }

    /// The report's profile as the API and the console answer it, which is the same.
    async fn read(&self, report: ReportUuid) -> Option<JsonReportProfile> {
        let slug = &self.project.slug;
        let token = Some(self.user.token.as_ref());
        let (status, body) = self
            .get(token, &format!("/v0/projects/{slug}/reports/{report}"))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.contains(SECRET), "{body}");
        let profile = serde_json::from_str::<JsonReport>(&body)
            .expect("Failed to parse the report")
            .profile;
        let path = format!("/v0/console/projects/{slug}/reports/{report}");
        for (query, first) in [("", true), ("?page=2", false), ("?per_page=0", false)] {
            let (status, body) = self.get(token, &format!("{path}{query}")).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(!body.contains(SECRET), "{body}");
            let console = serde_json::from_str::<JsonConsoleReport>(&body)
                .expect("Failed to parse the console's report")
                .profile;
            assert_eq!(
                serde_json::json!(console),
                serde_json::json!(profile.as_ref().filter(|_| first)),
                "{query}"
            );
        }
        profile
    }
}

/// Kills an answer that leaves out the profile, its base, or the reason, names a base past the
/// start point or without its branch, version, or hash, repeats it on every page, gives any of
/// it for a report with none, or lets out what the job's config holds.
#[tokio::test]
async fn a_report_names_its_profile_and_the_base() {
    let lab = lab("base").await;
    let base = lab.report("main", BASE_HASH, None).await;
    let base_artifact = lab.profile(base);
    let later = lab.report("main", LATER_HASH, None).await;
    lab.profile(later);
    let change = lab.report("change", CHANGE_HASH, Some(BASE_HASH)).await;
    assert!(lab.read(change).await.is_none(), "no profile yet");
    let artifact = lab.profile(change);

    let profile = lab.read(change).await.expect("The profile");
    assert_eq!(profile.artifact.uuid, artifact);
    assert_eq!(profile.missing_base, None);
    let found = profile.base.expect("The base");
    assert_eq!((found.report, found.artifact.uuid), (base, base_artifact));
    assert_eq!(found.artifact.profile, Some(true));
    assert_eq!(found.branch.name.as_ref(), "main");
    let version = found.branch.head.version.expect("The base's version");
    assert_eq!(
        version.hash.as_ref().map(AsRef::as_ref),
        Some(BASE_HASH),
        "the start point's"
    );

    let first = lab.read(base).await.expect("The profile");
    assert!(first.base.is_none());
    assert_eq!(first.missing_base, Some(MissingBaseReason::NoneBefore));
}

/// The reports list says nothing of a profile, and who may read a report reads which profile it
/// has.
///
/// Kills a base search for each report of a list, and a profile that reaches a reader with no
/// access to its project.
#[tokio::test]
async fn a_profile_follows_its_report() {
    let lab = lab("access").await;
    let report = lab.report("main", BASE_HASH, None).await;
    lab.profile(report);
    let reports = format!("/v0/projects/{}/reports", lab.project.slug);
    let path = format!("{reports}/{report}");
    for query in ["", "?expand=true"] {
        let (status, body) = lab
            .get(Some(&lab.user.token), &format!("{reports}{query}"))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(&report.to_string()), "{body}");
        assert!(!body.contains("missing_base"), "{query}: {body}");
    }

    let (status, body) = lab.get(None, &path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("missing_base"), "{body}");

    set_visibility(&lab.server, &lab.project, Visibility::Private);
    let stranger = lab
        .server
        .signup("Stranger", "profiles-stranger@example.com")
        .await;
    for token in [None, Some(stranger.token.as_ref())] {
        let (status, body) = lab.get(token, &path).await;
        assert_ne!(status, StatusCode::OK, "{body}");
        assert!(!body.contains("pprof"), "{body}");
    }
}
