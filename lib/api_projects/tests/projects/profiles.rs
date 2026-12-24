#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for the profiles of a report and of a changepoint, and what each is compared with.

use bencher_api_tests::{
    TestProject, TestServer, TestUser,
    helpers::set_visibility,
    profiles::{JOB_SECRET, Profiler},
};
use bencher_json::{
    ArtifactUuid, ChangepointUuid, DateTime, JsonChangepoint, JsonReport, ReportUuid,
    project::{
        Visibility,
        console::{JsonConsoleChangepointDetail, JsonConsoleReport},
        profile::{JsonReportProfile, MissingBaseReason, MissingStepProfileReason},
    },
};
use diesel::RunQueryDsl as _;
use http::StatusCode;

const BASE_HASH: &str = "1000000000000000000000000000000000000001";
const LATER_HASH: &str = "1000000000000000000000000000000000000002";
const CHANGE_HASH: &str = "2000000000000000000000000000000000000001";

struct Lab {
    server: TestServer,
    user: TestUser,
    project: TestProject,
    profiler: Profiler,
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
    let profiler = Profiler::new(&server);
    Lab {
        server,
        user,
        project,
        profiler,
    }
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

    fn profile(&self, report: ReportUuid) -> ArtifactUuid {
        self.profiler.take(&self.server, report)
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
        assert!(!body.contains(JOB_SECRET), "{body}");
        let profile = serde_json::from_str::<JsonReport>(&body)
            .expect("Failed to parse the report")
            .profile;
        let path = format!("/v0/console/projects/{slug}/reports/{report}");
        for (query, first) in [("", true), ("?page=2", false), ("?per_page=0", false)] {
            let (status, body) = self.get(token, &format!("{path}{query}")).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(!body.contains(JOB_SECRET), "{body}");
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

    /// A threshold on `main`'s latency with a changepoint model, set once the reports are in, so
    /// no scan of the line changes the changepoints.
    async fn threshold(&self) {
        let url = format!("/v0/projects/{}/thresholds", self.project.slug);
        let (status, body) = self
            .send(
                Some(&self.user.token),
                self.server
                    .client
                    .post(self.server.api_url(&url))
                    .json(&serde_json::json!({
                        "branch": "main",
                        "testbed": "localhost",
                        "measure": "latency",
                        "test": "t_test",
                        "upper_boundary": 0.99,
                        "changepoint_model": {
                            "test": "changepoint",
                            "max_sample_size": 50,
                            "upper_boundary": 0.05,
                            "significance": 0.001,
                        },
                    })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }

    /// An active changepoint at the report's version.
    fn changepoint(&self, report: ReportUuid) -> ChangepointUuid {
        let uuid = ChangepointUuid::new();
        let now = DateTime::now().timestamp();
        let inserted = diesel::sql_query(format!(
            "INSERT INTO changepoint (uuid, project_id, head_id, testbed_id, spec_id, \
             benchmark_id, variant_id, measure_id, metric, version_id, threshold_id, model_id, \
             mean_before, mean_after, stddev_before, stddev_after, pvalue, degrees_of_freedom, \
             status, created, modified) \
             SELECT '{uuid}', report.project_id, report.head_id, report.testbed_id, {spec_id}, \
             report_benchmark.benchmark_id, report_benchmark.variant_id, metric.measure_id, \
             metric.name, report.version_id, threshold.id, threshold.changepoint_model_id, \
             1, 2, 1, 1, 0.0001, 98, 0, {now}, {now} \
             FROM report \
             JOIN report_benchmark ON report_benchmark.report_id = report.id \
             JOIN metric ON metric.report_benchmark_id = report_benchmark.id \
             JOIN threshold ON threshold.project_id = report.project_id \
             WHERE report.uuid = '{report}'",
            spec_id = self.profiler.spec_id(),
        ))
        .execute(&mut self.server.db_conn())
        .expect("Failed to insert the changepoint");
        assert_eq!(inserted, 1, "one line at the report's version");
        uuid
    }

    /// The changepoint as the API and the console serve it, whose profiles are the same. A change
    /// of its status answers with its scans, and searches for no profile.
    async fn read_changepoint(&self, uuid: ChangepointUuid) -> JsonChangepoint {
        let slug = &self.project.slug;
        let token = Some(self.user.token.as_ref());
        let path = format!("/v0/projects/{slug}/changepoints/{uuid}");
        let (status, body) = self.get(token, &path).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.contains(JOB_SECRET), "{body}");
        let json: JsonChangepoint = serde_json::from_str(&body).expect("a changepoint");
        let (status, body) = self
            .get(
                token,
                &format!("/v0/console/projects/{slug}/changepoints/{uuid}"),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let detail: JsonConsoleChangepointDetail =
            serde_json::from_str(&body).expect("the console's changepoint");
        assert_eq!(
            serde_json::json!(json.profile),
            serde_json::json!(detail.changepoint.changepoint.profile),
            "{path}"
        );

        let request = self
            .server
            .client
            .patch(self.server.api_url(&path))
            .json(&serde_json::json!({ "status": "dismissed" }));
        let (status, body) = self.send(token, request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let changed: JsonChangepoint =
            serde_json::from_str(&body).expect("the changed changepoint");
        assert!(changed.scans.is_some(), "{body}");
        assert!(changed.profile.is_none(), "{body}");
        json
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

/// Kills an answer that leaves out a side of the step, its report, its version, its hash, or the
/// reason it has none, one that gives any of it where neither side has a profile, and a search for
/// a change of its status.
#[tokio::test]
async fn a_changepoint_names_the_profiles_on_both_sides_of_its_step() {
    let lab = lab("step").await;
    let before = lab.report("main", BASE_HASH, None).await;
    let step = lab.report("main", LATER_HASH, None).await;
    lab.threshold().await;
    let changepoint = lab.changepoint(step);
    assert!(lab.read_changepoint(changepoint).await.profile.is_none());

    let artifact = lab.profile(step);
    let profile = lab.read_changepoint(changepoint).await.profile;
    let profile = profile.expect("The profile from the step on");
    assert!(profile.before.is_none());
    assert_eq!(
        profile.missing_before,
        Some(MissingStepProfileReason::NeverTaken)
    );
    assert_eq!(profile.missing_after, None);
    let after = profile.after.expect("The profile from the step on");
    assert_eq!((after.report, after.artifact.uuid), (step, artifact));

    let artifact = lab.profile(before);
    let profile = lab.read_changepoint(changepoint).await.profile;
    let profile = profile.expect("The profiles");
    assert!(profile.after.is_some());
    assert_eq!(profile.missing_before, None);
    let found = profile.before.expect("The profile before");
    assert_eq!((found.report, found.artifact.uuid), (before, artifact));
    assert_eq!(found.artifact.profile, Some(true));
    assert_eq!(
        found.version.hash.as_ref().map(AsRef::as_ref),
        Some(BASE_HASH)
    );
}

/// The changepoints lists say nothing of a profile, and who may read a changepoint reads which
/// profiles it has.
///
/// Kills a search for each changepoint of a list, and a profile that reaches a reader with no
/// access to its project.
#[tokio::test]
async fn a_changepoints_profiles_follow_it() {
    let lab = lab("stepaccess").await;
    let report = lab.report("main", BASE_HASH, None).await;
    lab.threshold().await;
    lab.profile(report);
    let changepoint = lab.changepoint(report);
    let slug = &lab.project.slug;
    let list = format!("/v0/projects/{slug}/changepoints");
    for path in [
        list.clone(),
        format!("/v0/console/projects/{slug}/changepoints"),
    ] {
        let (status, body) = lab.get(Some(&lab.user.token), &path).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(&changepoint.to_string()), "{body}");
        assert!(!body.contains("pprof"), "{path}: {body}");
    }

    let path = format!("{list}/{changepoint}");
    let (status, body) = lab.get(None, &path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("pprof"), "{body}");

    set_visibility(&lab.server, &lab.project, Visibility::Private);
    let stranger = lab
        .server
        .signup("Stranger", "profiles-stepstranger@example.com")
        .await;
    for token in [None, Some(stranger.token.as_ref())] {
        let (status, body) = lab.get(token, &path).await;
        assert_ne!(status, StatusCode::OK, "{body}");
        assert!(!body.contains("pprof"), "{body}");
    }
}
