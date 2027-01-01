//! The data the console end-to-end suite runs against.
//!
//! Every report carries fixed start and end times, so a browser clock frozen at
//! [`NOW`] sees the same project on every run.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use bencher_json::{
    DateTime, Entitlements, JsonOrganization, JsonProject, JsonProjectKeyCreated, JsonUser,
    JsonUserKeyCreated, Secret,
};
use bencher_license::Licensor;
use camino::Utf8Path;
use serde::Serialize;

use super::{ISSUER, RELAY_SECRET, SECRET_KEY, jobs, profiles};

/// The cookies a console on `http://127.0.0.1` gets: the session, and the sign-in that proves it.
pub(super) const SESSION_COOKIE: &str = "__Host-bencher_session";
/// The `localStorage` key of the reader hint, which names who signed in and authenticates nothing.
const READER_KEY: &str = "BENCHER_READER";
const PENDING_COOKIE: &str = "__Host-bencher_pending";
/// The longest the seed waits for the API to log a sign-in's email.
const MAIL_TIMEOUT: Duration = Duration::from_secs(10);

const ADMIN: (&str, &str, &str) = (
    "Eustace Bagge",
    "eustace-bagge",
    "eustace.bagge@nowhere.com",
);
const MEMBER: (&str, &str, &str) = ("Muriel Bagge", "muriel-bagge", "muriel.bagge@nowhere.com");
/// Signed in, but a member of nothing: a reader of the public projects only.
const OUTSIDER: (&str, &str, &str) = ("Courage", "courage", "courage@nowhere.com");

const ORGANIZATION: &str = "Pompeii LLC";
const HASHBROWN: &str = "Hashbrown";
const VERSION_ZERO: &str = "Crinkle Cut";
const EMPTY: &str = "Tater Tot";
const PRIVATE: &str = "Home Fries";
const ITERATIONS: &str = "Waffle Fries";
const ADMIN_ORGANIZATION: &str = "Bagge Diner";
const ADMIN_NEWEST: &str = "Curly Fries";
const ADMIN_OLDER: &str = "Potato Wedges";

// Debug builds of the API trust this key's public half for self-hosted licenses.
const TEST_LICENSE_KEY: &str =
    include_str!("../../../../../plus/bencher_license/src/test/private.pem");
const TEST_LICENSE_SERIES: u32 = 1_000_000;
/// A year, the paid term of the seed's license.
const TEST_LICENSE_TERM: i64 = 365 * 24 * 60 * 60;

/// The time the browser clock is frozen at: 2026-09-14T00:00:00Z.
pub(super) const NOW: i64 = 1_789_344_000;
/// The newest report on `main`, which raises the one active alert: 2026-09-13T21:16:00Z.
const LAST_MAIN_REPORT: i64 = 1_789_334_160;
const MAIN_REPORTS: usize = 24;
/// Twenty four reports every 56 hours span a little under eight weeks.
const MAIN_INTERVAL: i64 = 56 * 60 * 60;
const FEATURE_REPORTS: usize = 3;
const FEATURE_INTERVAL: i64 = 20 * 60 * 60;
pub(super) const REPORT_DURATION: i64 = 2 * 60;

pub(super) const KIB_1: u32 = 1 << 10;
pub(super) const KIB_64: u32 = 1 << 16;

pub(super) const MAIN: &str = "main";
const FEATURE: &str = "feature-simd";
pub(super) const TESTBED: &str = "ubuntu-latest";

/// The project key that runs the newest report, on its own testbed so no threshold checks it.
const KEY: &str = "GitHub Actions";
const KEY_TESTBED: &str = "macos-latest";
const KEY_ADAPTER: &str = "magic";
/// Half an hour after the newest `main` report, on the same commit: 2026-09-13T21:46:00Z.
const KEY_REPORT: i64 = LAST_MAIN_REPORT + 30 * 60;
const KEY_DURATION: i64 = 4 * 60 + 12;
/// The short form of the newest `main` report's hash.
const LAST_MAIN_HASH: &str = "9c1f2e4";

/// A run split across reports, on `feature-simd` five weeks before the frozen
/// clock, so only windows longer than the default four weeks count it:
/// 2026-08-10T00:00:00Z.
const SPLIT_RUN: i64 = NOW - 5 * 7 * 24 * 60 * 60;
/// Each report's start, in seconds after the run's: three on [`TESTBED`] and one
/// on [`KEY_TESTBED`].
const SPLIT_STARTS: [(i64, &str); 4] = [(0, TESTBED), (2, TESTBED), (3, KEY_TESTBED), (4, TESTBED)];
/// The short form of the split run's hash.
const SPLIT_HASH: &str = "5917e00";
/// A report with no hash, a day after the split run.
const NO_HASH_REPORT: i64 = SPLIT_RUN + 24 * 60 * 60;

/// The control that opens the alerting line's full plot on its report.
const ALERTING_LINE: &str = "Expand blake3 input_bytes=65536 simd=avx2 threads=1 Latency";
/// A pinned plot's tile, drawn before its plot, which draws only on screen.
const PINNED: &str = "main section.plots-tile";
/// The card of Connections, drawn after its heading, once its reads are there.
const GITHUB_CARD: &str = "main section[aria-labelledby=\"sec-github\"] dl";
/// How each project's run list is named.
const RUNS: &str = "Runs, newest first";
/// The running run's second report, as its link is named.
const RUNNING_REPORT: &str = "report 2,";

/// The variant whose latency jumps in the newest `main` report.
const ALERTING: Variant = Variant::new("blake3", KIB_64, Some(1), "avx2");
const ALERTING_LATENCY: f64 = 20.6;
/// The variant whose latency jumps in an older `main` report, an alert the seed dismisses.
const DISMISSED: Variant = Variant::new("sha256", KIB_64, Some(4), "avx2");
const DISMISSED_REPORT: usize = 15;
const DISMISSED_JUMP: f64 = 1.3;

/// A subset of the cross product: blake3 has every combination, the rest fewer.
const VARIANTS: [Variant; 18] = [
    Variant::new("blake3", KIB_1, Some(1), "avx2"),
    Variant::new("blake3", KIB_1, Some(1), "sse4.2"),
    Variant::new("blake3", KIB_1, Some(4), "avx2"),
    Variant::new("blake3", KIB_1, Some(4), "sse4.2"),
    ALERTING,
    Variant::new("blake3", KIB_64, Some(1), "sse4.2"),
    Variant::new("blake3", KIB_64, Some(4), "avx2"),
    Variant::new("blake3", KIB_64, Some(4), "sse4.2"),
    Variant::new("sha256", KIB_1, Some(1), "avx2"),
    Variant::new("sha256", KIB_1, Some(4), "avx2"),
    Variant::new("sha256", KIB_64, Some(1), "avx2"),
    DISMISSED,
    Variant::new("xxh3", KIB_1, None, "avx2"),
    Variant::new("xxh3", KIB_1, None, "sse4.2"),
    Variant::new("xxh3", KIB_64, None, "avx2"),
    Variant::new("xxh3", KIB_64, None, "sse4.2"),
    Variant::new("crc32c", KIB_1, None, "sse4.2"),
    Variant::new("crc32c", KIB_64, None, "sse4.2"),
];

/// Small run to run noise, so a threshold has a spread to compute a limit from.
const JITTER: [f64; 8] = [0.0, 0.004, -0.003, 0.002, -0.004, 0.003, -0.002, 0.001];

/// Runs of three iterations each, a day apart, the newest two hours before [`NOW`].
const ITERATION_REPORTS: usize = 6;
const ITERATION_INTERVAL: i64 = 24 * 60 * 60;
const LAST_ITERATION_REPORT: i64 = NOW - 2 * 60 * 60;
/// Each iteration's latency against its run's, so every run's range bar has a length.
const ITERATION_SPREAD: [f64; 3] = [0.96, 1.0, 1.05];
/// The newest run's second iteration jumps, which raises the project's one alert.
const ITERATION_JUMP: f64 = 1.3;

/// The title of the iterations project's one pin.
const FORMULA_PIN: &str = "blake3, Latency and Hash rate on main";

/// Version 0 runs a day apart, the newest three hours before [`NOW`], each
/// with a latency and its bounds and a throughput.
const V0_REPORTS: usize = 6;
const V0_INTERVAL: i64 = 24 * 60 * 60;
const LAST_V0_REPORT: i64 = NOW - 3 * 60 * 60;
/// The benchmark whose latency jumps in the newest version 0 run, which raises the project's one alert.
const V0_ALERTING: &str = "blake3";
/// Each version 0 benchmark with its steady latency.
const V0_BENCHMARKS: [(&str, f64); 2] = [(V0_ALERTING, 19.4), ("sha256", 49.6)];
const V0_JUMP: f64 = 1.3;
/// Each version 0 run's hash starts with its own seven digits, counting up from these.
const V0_HASH: u64 = 0x00c0_de00;
/// The spread of each latency's bounds around its value.
const V0_BOUND: f64 = 0.03;
/// The title of the version 0 project's one pin, made as the classic console makes one.
const V0_PIN: &str = "blake3, Latency on main";

/// The admin's two reports, a day apart, the newer an hour before [`NOW`].
const ADMIN_NEWEST_REPORT: i64 = NOW - 60 * 60;
const ADMIN_OLDER_REPORT: i64 = ADMIN_NEWEST_REPORT - 24 * 60 * 60;

/// What the suite reads: who to sign in as and which projects to open.
#[derive(Debug, Serialize)]
pub struct Seed {
    api_url: String,
    console_url: String,
    /// A second console, whose relay secret is not the API's, and which reaches the API only
    /// through `INTERNAL_API_URL`.
    wrong_secret_console_url: String,
    /// The API's log, which holds every email it sends.
    api_log: String,
    /// The API's database, where the suite sets when a session last proved its reader.
    db: String,
    /// The API's token issuer and key, which sign the unsubscribe links the suite makes.
    token_issuer: &'static str,
    token_key: &'static str,
    now: DateTime,
    admin: SeedReader,
    member: SeedReader,
    outsider: SeedReader,
    organization: SeedOrganization,
    projects: SeedProjects,
    /// A version 1 project whose jobs took profiles.
    profiles: profiles::SeedProfiles,
    /// The admin's version 1 project with the newest report, in an organization no test changes.
    admin_newest: SeedProject,
    /// The admin's organization, which has no license.
    #[serde(skip)]
    admin_organization: String,
    /// Explore's query for the pinned formula in the stacked layout.
    #[serde(skip)]
    formula_query: String,
    last_main_hash: &'static str,
    split_hash: &'static str,
    /// The short form of the newest version 0 run's hash.
    version_zero_hash: String,
    jobs_hash: &'static str,
    held_hash: &'static str,
}

/// A reader the suite signs in as: a real session for the browser, and a user key for the
/// suite's own requests, as a script would send them.
#[derive(Debug, Serialize)]
struct SeedReader {
    user: JsonUser,
    /// The value of the session cookie a sign-in by email set.
    session: String,
    key: String,
}

#[derive(Debug, Serialize)]
struct SeedOrganization {
    uuid: String,
    name: String,
    slug: String,
}

#[derive(Debug, Serialize)]
struct SeedProjects {
    /// Version 1 and public, with reports, thresholds, and one active alert.
    hashbrown: SeedProject,
    /// Still on version 0, with runs that send bounds, a bare threshold with one alert, and a
    /// classic pin.
    version_zero: SeedProject,
    /// Version 1 with no reports.
    empty: SeedProject,
    /// Version 1 and private.
    private: SeedProject,
    /// Version 1, with runs of three iterations on one line, one alert on a second iteration, and
    /// a pin of a formula.
    iterations: SeedProject,
    /// Version 1, with runner jobs that wait, run, failed, and were canceled.
    runner: SeedProject,
    /// Version 1, each with one run that alerted and still runs, which the suite adds an alerting
    /// report to: one for each repeat.
    held: Vec<SeedProject>,
}

#[derive(Debug, Serialize)]
pub(super) struct SeedProject {
    uuid: String,
    name: String,
    slug: String,
}

impl Seed {
    pub async fn new(
        api_url: &str,
        console_url: &str,
        wrong_secret_console_url: &str,
        db: &Utf8Path,
        api_log: &str,
    ) -> anyhow::Result<Self> {
        let api = Api::new(api_url, Utf8Path::new(api_log));

        // The first user to sign up is the server admin.
        let admin = api.sign_up(ADMIN).await?;
        let member = api.sign_up(MEMBER).await?;
        let outsider = api.sign_up(OUTSIDER).await?;
        let admin_token = admin.key.as_ref();
        let token = member.key.as_ref();

        let organization: JsonOrganization = api
            .send(
                Method::Post,
                "/v0/organizations",
                token,
                &serde_json::json!({ "name": ORGANIZATION }),
            )
            .await?;
        license(&api, &organization, token).await?;

        let hashbrown = api
            .project(&organization, HASHBROWN, "public", token)
            .await?;
        let version_zero = api
            .project(&organization, VERSION_ZERO, "public", token)
            .await?;
        let empty = api.project(&organization, EMPTY, "public", token).await?;
        let private = api
            .project(&organization, PRIVATE, "private", token)
            .await?;
        let iterations = api
            .project(&organization, ITERATIONS, "public", token)
            .await?;
        let path = format!("/v0/projects/{}", version_zero.slug);
        let _project: JsonProject = api
            .send(
                Method::Patch,
                &path,
                admin_token,
                &serde_json::json!({ "bmf_version": 0 }),
            )
            .await?;

        report_history(&api, &hashbrown, token).await?;
        key_report(&api, &hashbrown, &member.session).await?;
        split_run(&api, &hashbrown, token).await?;
        check_alerts(&api, &hashbrown, token).await?;
        pins(&api, &hashbrown, token).await?;
        iteration_history(&api, &iterations, token).await?;
        let formula_query = formula_pin(&api, &iterations, token).await?;
        version_zero_history(&api, &version_zero, token).await?;
        version_zero_pin(&api, &version_zero, token).await?;
        let jobs = jobs::seed(&api, db, &organization, token, admin_token).await?;
        let profiles = profiles::seed(&api, db, &organization, token).await?;
        let (admin_organization, admin_newest) = admin_projects(&api, admin_token).await?;

        Ok(Self {
            api_url: api_url.to_owned(),
            console_url: console_url.to_owned(),
            wrong_secret_console_url: wrong_secret_console_url.to_owned(),
            api_log: api_log.to_owned(),
            db: db.to_string(),
            token_issuer: ISSUER,
            token_key: SECRET_KEY,
            now: DateTime::try_from(NOW)?,
            admin,
            member,
            outsider,
            organization: SeedOrganization {
                uuid: organization.uuid.to_string(),
                name: organization.name.to_string(),
                slug: organization.slug.to_string(),
            },
            projects: SeedProjects {
                hashbrown: hashbrown.into(),
                version_zero: version_zero.into(),
                empty: empty.into(),
                private: private.into(),
                iterations: iterations.into(),
                runner: jobs.runner.into(),
                held: jobs.held.into_iter().map(Into::into).collect(),
            },
            profiles,
            admin_newest,
            admin_organization,
            formula_query,
            last_main_hash: LAST_MAIN_HASH,
            split_hash: SPLIT_HASH,
            version_zero_hash: format!("{:07x}", V0_HASH + u64::try_from(V0_REPORTS - 1)?),
            jobs_hash: jobs::JOBS_HASH,
            held_hash: jobs::HELD_HASH,
        })
    }

    /// Every route the member visits: each tab and page of its projects, its organization's, and its own.
    fn member_routes(&self) -> Vec<Route> {
        let project = |slug: &str, rest: &str| format!("/console/projects/{slug}/{rest}");
        let projects = &self.projects;
        let hashbrown = projects.hashbrown.slug.as_str();
        let mut routes = [
            ("", Marker::table(RUNS)),
            ("explore", Marker::labeled("section", "Query")),
            ("runs", Marker::table(RUNS)),
            (
                "alerts?status=all",
                Marker::table("Alerts, grouped by the report that raised them"),
            ),
            ("alerts/changepoints", Marker::heading("No changepoints")),
            (
                "thresholds",
                Marker::table("Thresholds, with the alerts each raised in the last 4 weeks"),
            ),
            ("plots", Marker::element(PINNED)),
            ("settings", Marker::element("main input#f-url")),
            ("branches", Marker::table("Active branches")),
            ("branches/main", Marker::heading("Head")),
            ("testbeds", Marker::table("Active testbeds")),
            ("testbeds/ubuntu-latest", Marker::heading("Spec")),
            ("benchmarks", Marker::table("Active benchmarks")),
            ("benchmarks/blake3", Marker::table("Active variants")),
            ("measures", Marker::table("Active measures")),
            ("keys", Marker::table("Active keys")),
            ("connections", Marker::element(GITHUB_CARD)),
        ]
        .into_iter()
        .map(|(rest, marker)| Route::new(project(hashbrown, rest), marker))
        .collect::<Vec<_>>();
        // An active alert first, as the seed raises one, then any once exploring dismissed it.
        for (kind, filters, marker) in [
            (
                "alerts",
                ["status=active&", ""].as_slice(),
                Marker::labeled("section", "The alert"),
            ),
            (
                "reports",
                [""].as_slice(),
                Marker::element("main table[aria-label^=\"Lines in report \"]"),
            ),
            (
                "thresholds",
                [""].as_slice(),
                Marker::table("Alerts this threshold raised"),
            ),
        ] {
            routes.push(Route {
                lookup: filters
                    .iter()
                    .map(|filter| format!("/api/v0/projects/{hashbrown}/{kind}?{filter}per_page=1"))
                    .collect(),
                ..Route::new(project(hashbrown, &format!("{kind}/{{uuid}}")), marker)
            });
        }
        // The newest run on main opened in place, then its page, which lists the alert it raised.
        let newest = format!("run {LAST_MAIN_HASH}");
        routes.push(Route::following(
            project(hashbrown, ""),
            &[&newest],
            Marker::element("main [aria-expanded=\"true\"]"),
        ));
        routes.push(Route::following(
            project(hashbrown, ""),
            &[LAST_MAIN_HASH],
            Marker::table(&format!("Alerts in run {LAST_MAIN_HASH}, by report")),
        ));
        // The newest report on main, with the line that alerted opened to its full plot.
        routes.push(Route {
            lookup: vec![format!(
                "/api/v0/projects/{hashbrown}/reports?branch={MAIN}&testbed={TESTBED}&per_page=1"
            )],
            ..Route::following(
                project(hashbrown, "reports/{uuid}"),
                &[ALERTING_LINE],
                Marker::element("main section[aria-label$=\", full plot\"]"),
            )
        });
        // The runner project's running run, the running report in it, and Explore with the run opened.
        let runner = projects.runner.slug.as_str();
        let running = format!("run {}", jobs::JOBS_HASH);
        routes.extend([
            Route::following(
                project(runner, "runs"),
                &[jobs::JOBS_HASH],
                Marker::table(&format!("Alerts in run {}, by report", jobs::JOBS_HASH)),
            ),
            Route::following(
                project(runner, "runs"),
                &[jobs::JOBS_HASH, RUNNING_REPORT],
                Marker::element("main .rp-titlerow .rn-st[data-status=\"running\"]"),
            ),
            Route::following(
                project(runner, "explore"),
                &[&running],
                Marker::labeled("section", &format!("Reports in run {}", jobs::JOBS_HASH)),
            ),
        ]);
        routes.extend(self.other_project_routes());
        routes.extend(self.account_routes());
        routes
    }

    /// The other projects' pages: a project of the version zero format, one with no report,
    /// a private one, one of iterations with a pin of a formula, the runner's runs with no pin,
    /// and a report's profile against its base, and a changepoint's, across its step.
    fn other_project_routes(&self) -> Vec<Route> {
        let projects = &self.projects;
        let setup = || Marker::heading("Set up Bencher");
        let (profiled, change) = self.profiles.change();
        let profile = format!("reports/{change}#profile");
        let step = format!(
            "alerts/changepoints/{}#profile",
            self.profiles.changepoint()
        );
        let mut routes = [
            (&projects.version_zero.slug, "", Marker::table(RUNS)),
            (
                &projects.version_zero.slug,
                "explore",
                Marker::labeled("section", "Query"),
            ),
            (&projects.empty.slug, "", setup()),
            (&projects.empty.slug, "setup", setup()),
            (&projects.private.slug, "", setup()),
            (&projects.iterations.slug, "", Marker::table(RUNS)),
            (
                &projects.iterations.slug,
                "explore",
                Marker::labeled("section", "Query"),
            ),
            (&projects.iterations.slug, "plots", Marker::element(PINNED)),
            (&projects.runner.slug, "runs", Marker::table(RUNS)),
            // Reports, and no pin.
            (
                &projects.runner.slug,
                "plots",
                Marker::element("main .plots-empty"),
            ),
            (
                &profiled.slug,
                &profile,
                Marker::element("main #profile [role=\"application\"]"),
            ),
            (
                &profiled.slug,
                &step,
                Marker::element("main #profile [role=\"application\"]"),
            ),
        ]
        .into_iter()
        .map(|(slug, rest, marker)| Route::new(format!("/console/projects/{slug}/{rest}"), marker))
        .collect::<Vec<_>>();
        // The pinned formula, opened in Explore.
        routes.push(Route::following(
            format!("/console/projects/{}/plots", projects.iterations.slug),
            &[&format!("Open {FORMULA_PIN} in Explore")],
            Marker::labeled("section", "Plot"),
        ));
        // A finished formula and a layout, which wandering seldom makes and then reloads.
        routes.push(Route {
            reload: true,
            ..Route::new(
                format!(
                    "/console/projects/{}/explore?{}",
                    projects.iterations.slug, self.formula_query
                ),
                Marker::element("main figure[data-layout=\"stacked\"]"),
            )
        });
        routes
    }

    /// The member's organization's pages and its own, and the public perf page.
    fn account_routes(&self) -> Vec<Route> {
        let hashbrown = self.projects.hashbrown.slug.as_str();
        let pompeii = &self.organization.slug;
        let member_slug = &self.member.user.slug;
        [
            (
                "/console/setup".to_owned(),
                Marker::heading("Set up Bencher"),
            ),
            (
                format!("/console/users/{member_slug}/organizations"),
                Marker::rows("Organizations"),
            ),
            (
                format!("/console/organizations/{pompeii}/settings"),
                Marker::element("main input#f-slug"),
            ),
            (
                format!("/console/organizations/{pompeii}/members"),
                Marker::rows("Members"),
            ),
            (
                format!("/console/organizations/{pompeii}/projects"),
                Marker::rows("Projects"),
            ),
            (
                format!("/console/organizations/{pompeii}/projects/add"),
                Marker::element("main input#np-name"),
            ),
            (
                format!("/console/organizations/{pompeii}/billing"),
                Marker::element("main input#f-license"),
            ),
            (
                format!("/console/users/{member_slug}/settings"),
                Marker::element("main input#f-email"),
            ),
            (
                format!("/console/users/{member_slug}/keys"),
                Marker::table("Active keys"),
            ),
            (
                format!("/console/users/{member_slug}/tokens"),
                Marker::table("Legacy API tokens"),
            ),
            (
                format!("/console/users/{member_slug}/apps"),
                Marker::text("main .keys-empty", "No connected apps"),
            ),
            (
                format!("/perf/{hashbrown}"),
                Marker::labeled("section", "Query, read only"),
            ),
        ]
        .into_iter()
        .map(|(path, marker)| Route::new(path, marker))
        .collect()
    }

    /// Each reader Bombadil explores as, in turn, with the routes its pages are reached by.
    pub(super) fn explorations(&self) -> Vec<Explorer<'_>> {
        let Self {
            now,
            admin,
            member,
            outsider,
            ..
        } = self;
        let routes = |list: Vec<(String, Marker)>| -> Vec<Route> {
            list.into_iter()
                .map(|(path, marker)| Route::new(path, marker))
                .collect()
        };
        let mut signed_out = routes(self.signed_out_routes());
        // The docs home's search box opens the bar's search.
        signed_out.push(Route::following(
            "/docs/".to_owned(),
            &["Search…"],
            Marker::element("dialog.dz-search[open]"),
        ));
        // A guide's actions, with the menu of its prompt open.
        signed_out.push(Route::following(
            "/docs/guides/github-actions/".to_owned(),
            &["More prompt actions"],
            Marker::element("[role=\"menu\"][aria-label=\"Copy prompt\"]:popover-open"),
        ));
        // A page's actions, with the menu that views it as Markdown open.
        signed_out.push(Route::following(
            "/docs/concepts/thresholds/".to_owned(),
            &["More page actions"],
            Marker::element("[role=\"menu\"][aria-label=\"Page actions\"]:popover-open"),
        ));
        // A reader goes after every reader whose routes its clicks can break. The
        // outsider and the signed-out reader go first, since neither can break
        // another's. The member follows them: it can make hashbrown private, which
        // both of them read. The admin goes last: the switches on another reader's
        // Profile would lock out, or make an admin of, a reader explored after it.
        vec![
            Explorer::signed_in("outsider", outsider, *now, routes(self.outsider_routes())),
            Explorer {
                name: "signed-out",
                session: None,
                exploration: Exploration {
                    now: *now,
                    reader: None,
                    routes: signed_out,
                },
            },
            Explorer::signed_in("member", member, *now, self.member_routes()),
            Explorer::signed_in("admin", admin, *now, routes(self.admin_routes())),
        ]
    }

    /// The server admin's pages: the users, another reader's Profile with its switches, and its
    /// organization with no license.
    fn admin_routes(&self) -> Vec<(String, Marker)> {
        let member_slug = &self.member.user.slug;
        let diner = &self.admin_organization;
        vec![
            ("/console/server/users".to_owned(), Marker::rows("Users")),
            (
                format!("/console/users/{member_slug}/settings"),
                Marker::heading("Server"),
            ),
            (
                format!("/console/users/{}/organizations", self.admin.user.slug),
                Marker::rows("Organizations"),
            ),
            (
                format!("/console/organizations/{diner}/settings"),
                Marker::element("main input#f-slug"),
            ),
            (
                format!("/console/organizations/{diner}/members"),
                Marker::rows("Members"),
            ),
            (
                format!("/console/organizations/{diner}/projects"),
                Marker::rows("Projects"),
            ),
            // With no license, its usage this month.
            (
                format!("/console/organizations/{diner}/billing"),
                Marker::heading("This month"),
            ),
            (
                format!("/console/projects/{}/", self.admin_newest.slug),
                Marker::table(RUNS),
            ),
        ]
    }

    /// An organization the reader is no member of, and a public project it may only read.
    fn outsider_routes(&self) -> Vec<(String, Marker)> {
        let pompeii = &self.organization.slug;
        let hashbrown = &self.projects.hashbrown.slug;
        let not_found = || Marker::text("main .keys-empty", "Organization not found");
        vec![
            (
                format!("/console/organizations/{pompeii}/projects"),
                not_found(),
            ),
            (
                format!("/console/organizations/{pompeii}/settings"),
                not_found(),
            ),
            (
                format!("/console/organizations/{pompeii}/members"),
                not_found(),
            ),
            (
                format!("/console/organizations/{pompeii}/billing"),
                not_found(),
            ),
            (
                format!("/console/projects/{hashbrown}/"),
                Marker::table(RUNS),
            ),
            (
                format!("/console/projects/{hashbrown}/plots"),
                Marker::element(PINNED),
            ),
            (
                format!("/console/projects/{hashbrown}/settings"),
                Marker::heading("Project"),
            ),
            (
                format!("/console/projects/{hashbrown}/keys"),
                Marker::heading("Keys"),
            ),
            (
                format!("/console/projects/{}/", self.projects.empty.slug),
                Marker::heading("No reports yet"),
            ),
        ]
    }

    /// The door, a provider's refusal, a public project's page, Explore's directory, and the docs.
    fn signed_out_routes(&self) -> Vec<(String, Marker)> {
        vec![
            (
                "/auth/signup".to_owned(),
                Marker::heading("Sign up for Bencher"),
            ),
            (
                "/auth/login".to_owned(),
                Marker::heading("Sign in to Bencher"),
            ),
            (
                "/auth/google?error=access_denied&state=s7a7e".to_owned(),
                Marker::text("[role=\"alert\"]", "Refused by Google"),
            ),
            (
                format!("/perf/{}", self.projects.hashbrown.slug),
                Marker::labeled("section", "Query, read only"),
            ),
            ("/explore/".to_owned(), Marker::element("main .dir-card")),
            (
                "/docs/".to_owned(),
                Marker::element("#docs[data-layout=\"home\"] .dz-map"),
            ),
            // A tip, a disclosure, and the closers.
            (
                "/docs/concepts/thresholds/".to_owned(),
                Marker::heading("Thresholds & Alerts with bencher run"),
            ),
            // An API group, with its request and response samples.
            (
                "/docs/api/thresholds/".to_owned(),
                Marker::text("main h1", "Thresholds"),
            ),
            // The CLI: its index, then a command.
            (
                "/docs/reference/cli/".to_owned(),
                Marker::text("main h1", "bencher CLI"),
            ),
            (
                "/docs/reference/cli/run/".to_owned(),
                Marker::text("main h1", "bencher run"),
            ),
            // The error codes: their index, with its filter, then a code.
            (
                "/docs/reference/errors/".to_owned(),
                Marker::element("main #dz-errors"),
            ),
            (
                "/docs/reference/errors/project_not_found/".to_owned(),
                Marker::text("main h1", "project_not_found"),
            ),
            // The harnesses: their index, then a harness, with its workflows.
            (
                "/docs/harnesses/".to_owned(),
                Marker::element("main .dz-hcard"),
            ),
            (
                "/docs/harnesses/rust/criterion/".to_owned(),
                Marker::text("main h1", "Criterion"),
            ),
            // A learn post, with its code blocks, its callouts, and its author.
            (
                "/learn/benchmarking/rust/criterion/".to_owned(),
                Marker::text("main h1", "How to benchmark Rust code with Criterion"),
            ),
            // The tabs of each operating system, and the harness picker.
            (
                "/docs/start/bencher-cloud/".to_owned(),
                Marker::heading("Quickstart"),
            ),
            // A warning.
            (
                "/docs/guides/claim/".to_owned(),
                Marker::heading("How to Claim Benchmark Results with Bencher"),
            ),
            // The field tables.
            (
                "/docs/reference/server-config/".to_owned(),
                Marker::heading("API Server Config"),
            ),
        ]
    }
}

impl<'seed> Explorer<'seed> {
    fn signed_in(
        name: &'static str,
        reader: &'seed SeedReader,
        now: DateTime,
        routes: Vec<Route>,
    ) -> Self {
        Self {
            name,
            session: Some(reader.session.as_str()),
            exploration: Exploration {
                now,
                reader: Some(ReaderHint::of(&reader.user)),
                routes,
            },
        }
    }
}

/// A reader Bombadil explores as: its session, and what it reads.
#[derive(Debug)]
pub(super) struct Explorer<'seed> {
    pub name: &'static str,
    /// The session cookie's value, or none for a reader who is not signed in.
    pub session: Option<&'seed str>,
    pub exploration: Exploration,
}

/// What a Bombadil run reads: when the seed's clock stands, who reads, and the routes to visit.
#[derive(Debug, Serialize)]
pub(super) struct Exploration {
    now: DateTime,
    reader: Option<ReaderHint>,
    routes: Vec<Route>,
}

impl Exploration {
    /// Each route as its path and the controls it presses, in the order the specification numbers them.
    pub(super) fn routes(&self) -> Vec<String> {
        self.routes
            .iter()
            .map(|Route { path, follow, .. }| {
                if follow.is_empty() {
                    path.clone()
                } else {
                    format!("{path} pressing {}", follow.join(", then "))
                }
            })
            .collect()
    }

    /// The docs pages and learn posts the routes name.
    pub(super) fn docs(&self) -> impl Iterator<Item = &str> {
        self.routes
            .iter()
            .map(|route| route.path.as_str())
            .filter(|path| path.starts_with("/docs/") || path.starts_with("/learn/"))
    }

    /// Where exploration starts: the first route, a page drawn on the design system.
    pub(super) fn start(&self) -> &str {
        self.routes
            .first()
            .map_or("/auth/login", |route| route.path.as_str())
    }
}

/// The reader hint the console keeps in `localStorage` for the signed in reader.
#[derive(Debug, Serialize)]
struct ReaderHint {
    key: &'static str,
    value: String,
}

impl ReaderHint {
    fn of(user: &JsonUser) -> Self {
        let JsonUser {
            uuid,
            slug,
            name,
            admin,
            ..
        } = user;
        let mut hint = serde_json::json!({ "uuid": uuid, "slug": slug, "name": name });
        if let (true, Some(fields)) = (*admin, hint.as_object_mut()) {
            fields.insert("admin".to_owned(), serde_json::Value::Bool(true));
        }
        Self {
            key: READER_KEY,
            value: hint.to_string(),
        }
    }
}

/// A page to visit: `path`, with `{uuid}` taken from the first item of the first `lookup` that lists one,
/// then each control named in `follow` pressed in turn, for a page or a state no path holds.
/// It counts as scanned only where `marker` shows: what only the state it is for draws.
#[derive(Debug, Serialize)]
struct Route {
    path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lookup: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    follow: Vec<String>,
    marker: Marker,
    /// Whether to reload the page once it is scanned.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    reload: bool,
}

impl Route {
    fn new(path: String, marker: Marker) -> Self {
        Self {
            path,
            lookup: Vec::new(),
            follow: Vec::new(),
            marker,
            reload: false,
        }
    }

    fn following(path: String, follow: &[&str], marker: Marker) -> Self {
        Self {
            follow: follow.iter().map(|name| (*name).to_owned()).collect(),
            ..Self::new(path, marker)
        }
    }
}

/// An element that only the state a route is for draws: one `selector` matches,
/// with exactly `text` as its text when it names one.
#[derive(Debug, Serialize)]
struct Marker {
    selector: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

impl Marker {
    fn element(selector: &str) -> Self {
        Self {
            selector: selector.to_owned(),
            text: None,
        }
    }

    fn text(selector: &str, text: &str) -> Self {
        Self {
            text: Some(text.to_owned()),
            ..Self::element(selector)
        }
    }

    /// The `tag` in `main` named `label`.
    fn labeled(tag: &str, label: &str) -> Self {
        Self::element(&format!("main {tag}[aria-label=\"{label}\"]"))
    }

    fn table(label: &str) -> Self {
        Self::labeled("table", label)
    }

    /// A row drawn in the table named `label`, whose header draws with no rows.
    fn rows(label: &str) -> Self {
        Self::element(&format!(
            "main table[aria-label=\"{label}\"] tbody tr[aria-rowindex]"
        ))
    }

    /// A title in `main` that reads `text`.
    fn heading(text: &str) -> Self {
        Self::text("main h1, main h2, main h3", text)
    }
}

impl From<JsonProject> for SeedProject {
    fn from(project: JsonProject) -> Self {
        Self {
            uuid: project.uuid.to_string(),
            name: project.name.to_string(),
            slug: project.slug.to_string(),
        }
    }
}

/// Two projects of the admin's, the newer report posted first so the newest is not
/// the last posted.
/// The admin's organization, with no license, and its newer project.
async fn admin_projects(api: &Api, token: &str) -> anyhow::Result<(String, SeedProject)> {
    let organization: JsonOrganization = api
        .send(
            Method::Post,
            "/v0/organizations",
            token,
            &serde_json::json!({ "name": ADMIN_ORGANIZATION }),
        )
        .await?;
    let newest =
        admin_project(api, &organization, ADMIN_NEWEST, ADMIN_NEWEST_REPORT, token).await?;
    admin_project(api, &organization, ADMIN_OLDER, ADMIN_OLDER_REPORT, token).await?;
    Ok((organization.slug.to_string(), newest))
}

/// A version 1 project with one report that starts at `start`.
async fn admin_project(
    api: &Api,
    organization: &JsonOrganization,
    name: &str,
    start: i64,
    token: &str,
) -> anyhow::Result<SeedProject> {
    let project = api.project(organization, name, "public", token).await?;
    let path = format!("/v0/projects/{}", project.slug);
    let report = report_body(MAIN, start, &main_hash(0), &results(0, |_| 1.0))?;
    let _json: serde_json::Value = api
        .send(Method::Post, &format!("{path}/reports"), token, &report)
        .await?;
    Ok(project.into())
}

/// A private project needs a plan, so the organization gets a self-hosted license.
async fn license(api: &Api, organization: &JsonOrganization, token: &str) -> anyhow::Result<()> {
    let key: Secret = TEST_LICENSE_KEY.parse()?;
    // Signed now, so the API takes it whatever time the browser clock is frozen at.
    let issued_at = DateTime::now();
    let license = Licensor::bencher_cloud(&key)?.new_license(
        organization.uuid,
        Entitlements::try_from(TEST_LICENSE_SERIES)?,
        issued_at,
        DateTime::try_from(issued_at.timestamp() + TEST_LICENSE_TERM)?,
    )?;
    let path = format!("/v0/organizations/{}", organization.slug);
    let _organization: JsonOrganization = api
        .send(
            Method::Patch,
            &path,
            token,
            &serde_json::json!({ "license": license }),
        )
        .await?;
    Ok(())
}

/// Eight weeks of `main` and a few days of `feature-simd`, with a latency threshold on `main`.
async fn report_history(api: &Api, project: &JsonProject, token: &str) -> anyhow::Result<()> {
    let path = format!("/v0/projects/{}/reports", project.slug);
    let mut last = 0;
    for index in 0..MAIN_REPORTS {
        let start = LAST_MAIN_REPORT - MAIN_INTERVAL * i64::try_from(MAIN_REPORTS - 1 - index)?;
        let mut report = report_body(MAIN, start, &main_hash(index), &main_results(index))?;
        // A run declares its thresholds, so the first run creates the one on Latency.
        if index == 0
            && let Some(object) = report.as_object_mut()
        {
            object.insert("thresholds".to_owned(), latency_threshold());
        }
        let json: serde_json::Value = api.send(Method::Post, &path, token, &report).await?;
        if index == DISMISSED_REPORT {
            dismiss_alerts(api, project, &json, token).await?;
        }
        last = start;
    }
    for index in 0..FEATURE_REPORTS {
        let start = last - FEATURE_INTERVAL * i64::try_from(FEATURE_REPORTS - index)?;
        let hash = format!("{:040x}", 0xfeed_0000u64 + u64::try_from(index)?);
        let report = report_body(FEATURE, start, &hash, &results(index, |_| 1.0))?;
        let _json: serde_json::Value = api.send(Method::Post, &path, token, &report).await?;
    }
    Ok(())
}

/// A run split across testbeds, then a report that names no commit.
async fn split_run(api: &Api, project: &JsonProject, token: &str) -> anyhow::Result<()> {
    let path = format!("/v0/projects/{}/reports", project.slug);
    let hash = format!("{SPLIT_HASH}{}", "0".repeat(33));
    for (index, (offset, testbed)) in SPLIT_STARTS.into_iter().enumerate() {
        let mut report = report_body(FEATURE, SPLIT_RUN + offset, &hash, &results(index, |_| 1.0))?;
        if let Some(object) = report.as_object_mut() {
            object.insert("testbed".to_owned(), testbed.into());
        }
        let _json: serde_json::Value = api.send(Method::Post, &path, token, &report).await?;
    }
    let mut report = report_body(FEATURE, NO_HASH_REPORT, "", &results(0, |_| 1.0))?;
    if let Some(object) = report.as_object_mut() {
        object.remove("hash");
    }
    let _json: serde_json::Value = api.send(Method::Post, &path, token, &report).await?;
    Ok(())
}

fn report_body(
    branch: &str,
    start: i64,
    hash: &str,
    results: &str,
) -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::json!({
        "branch": branch,
        "hash": hash,
        "testbed": TESTBED,
        "start_time": DateTime::try_from(start)?,
        "end_time": DateTime::try_from(start + REPORT_DURATION)?,
        "results": [results],
        "settings": { "adapter": "json" },
    }))
}

/// A run by a project key rather than a person: two variants with both measures, four lines.
async fn key_report(api: &Api, project: &JsonProject, session: &str) -> anyhow::Result<()> {
    let path = format!("/v0/projects/{}/keys", project.slug);
    // Only a browser's session makes a key.
    let key: JsonProjectKeyCreated = api
        .send_in_session(
            Method::Post,
            &path,
            session,
            &serde_json::json!({ "name": KEY }),
        )
        .await?;
    let results = serde_json::json!({
        "blake3": [{
            "parameters": ALERTING.parameters(),
            "measures": {
                "latency": { "value": 15.2 },
                "throughput": { "value": 4311.6 },
            },
        }],
        "xxh3": [{
            "parameters": { "input_bytes": KIB_64, "simd": "avx2" },
            "measures": {
                "latency": { "value": 2.9 },
                "throughput": { "value": 22_598.6 },
            },
        }],
    });
    let report = serde_json::json!({
        "branch": MAIN,
        "hash": main_hash(MAIN_REPORTS - 1),
        "testbed": KEY_TESTBED,
        "start_time": DateTime::try_from(KEY_REPORT)?,
        "end_time": DateTime::try_from(KEY_REPORT + KEY_DURATION)?,
        "results": [results.to_string()],
        "settings": { "adapter": KEY_ADAPTER },
    });
    let path = format!("/v0/projects/{}/reports", project.slug);
    let _json: serde_json::Value = api
        .send(Method::Post, &path, key.key.as_ref(), &report)
        .await?;
    Ok(())
}

fn latency_threshold() -> serde_json::Value {
    serde_json::json!({
        "models": [{
            "measure": "latency",
            "metric": "value",
            "model": {
                "test": "t_test",
                "min_sample_size": 4,
                "max_sample_size": 64,
                "upper_boundary": 0.99,
            },
        }]
    })
}

/// The newest hash starts with [`LAST_MAIN_HASH`]; the rest only have to differ.
fn main_hash(index: usize) -> String {
    if index == MAIN_REPORTS - 1 {
        format!("{LAST_MAIN_HASH}{:033x}", 0u8)
    } else {
        format!(
            "{:040x}",
            0xabcd_0000u64 + u64::try_from(index).unwrap_or_default()
        )
    }
}

fn main_results(index: usize) -> String {
    results(index, |variant| {
        if index == DISMISSED_REPORT && variant == &DISMISSED {
            DISMISSED_JUMP
        } else {
            1.0
        }
    })
}

/// Runs of blake3 at 64 KiB, three iterations each, with a percentage threshold
/// on latency that the newest run's second iteration crosses.
async fn iteration_history(api: &Api, project: &JsonProject, token: &str) -> anyhow::Result<()> {
    let path = format!("/v0/projects/{}/reports", project.slug);
    for index in 0..ITERATION_REPORTS {
        let start = LAST_ITERATION_REPORT
            - ITERATION_INTERVAL * i64::try_from(ITERATION_REPORTS - 1 - index)?;
        let noise = JITTER.get(index).copied().unwrap_or_default();
        let results = ITERATION_SPREAD
            .iter()
            .enumerate()
            .map(|(iteration, spread)| {
                let jump = if index == ITERATION_REPORTS - 1 && iteration == 1 {
                    ITERATION_JUMP
                } else {
                    1.0
                };
                let latency = ALERTING.latency() * spread * (1.0 + noise) * jump;
                serde_json::json!({
                    ALERTING.benchmark: [{
                        "parameters": { "input_bytes": KIB_64 },
                        "measures": {
                            "latency": { "value": latency },
                            "throughput": { "value": f64::from(KIB_64) / latency },
                        },
                    }],
                })
                .to_string()
            })
            .collect::<Vec<_>>();
        let mut report = serde_json::json!({
            "branch": MAIN,
            "hash": format!("{:040x}", 0x17e0_0000u64 + u64::try_from(index)?),
            "testbed": TESTBED,
            "start_time": DateTime::try_from(start)?,
            "end_time": DateTime::try_from(start + REPORT_DURATION)?,
            "results": results,
            "settings": { "adapter": "json" },
        });
        if index == 0
            && let Some(object) = report.as_object_mut()
        {
            object.insert(
                "thresholds".to_owned(),
                serde_json::json!({
                    "models": [{
                        "measure": "latency",
                        "metric": "value",
                        "model": { "test": "percentage", "upper_boundary": 0.1 },
                    }]
                }),
            );
        }
        let _json: serde_json::Value = api.send(Method::Post, &path, token, &report).await?;
    }
    let path = format!("/v0/projects/{}/alerts", project.slug);
    let alerts: Vec<serde_json::Value> = api.get(&path, token).await?;
    anyhow::ensure!(
        alerts.len() == 1,
        "Expected one alert in {ITERATIONS}, found {}",
        alerts.len()
    );
    Ok(())
}

/// A pin of a latency and of the bytes per second a formula calculates from it. Returns Explore's
/// query for the same 2, stacked.
async fn formula_pin(api: &Api, project: &JsonProject, token: &str) -> anyhow::Result<String> {
    let uuid = async |dimension: &str, field: &str, value: &str| {
        dimension_uuid(api, project, token, (dimension, field, value)).await
    };
    let branch = uuid("branches", "name", MAIN).await?;
    let testbed = uuid("testbeds", "name", TESTBED).await?;
    let benchmark = uuid("benchmarks", "name", ALERTING.benchmark).await?;
    let latency = uuid("measures", "slug", "latency").await?;
    let formula = serde_json::json!({
        "name": "Hash rate",
        "expression": "1e9 * input_bytes / latency",
        "units": "bytes / second (B/s)",
    });
    let body = serde_json::json!({
        "title": FORMULA_PIN,
        "lower_value": false,
        "upper_value": false,
        "lower_boundary": false,
        "upper_boundary": false,
        "x_axis": "date_time",
        "window": 28 * 24 * 60 * 60,
        "branches": [branch],
        "testbeds": [testbed],
        "benchmarks": [benchmark],
        "measures": [latency],
        "formulas": [formula],
    });
    let path = format!("/v0/projects/{}/plots", project.slug);
    let _plot: serde_json::Value = api.send(Method::Post, &path, token, &body).await?;
    let link = reqwest::Url::parse_with_params(
        &api.url,
        [
            ("branches", branch),
            ("testbeds", testbed),
            ("benchmarks", benchmark),
            ("measures", latency),
            ("formulas", formula.to_string()),
            ("metrics", "value".to_owned()),
            ("layout", "stacked".to_owned()),
        ],
    )?;
    Ok(link.query().context("No query")?.to_owned())
}

/// A version 1 payload: every variant with its latency and throughput.
fn results<F>(index: usize, jump: F) -> String
where
    F: Fn(&Variant) -> f64,
{
    let mut benchmarks = serde_json::Map::new();
    for (offset, variant) in VARIANTS.iter().enumerate() {
        let noise = JITTER
            .iter()
            .cycle()
            .nth(index + offset)
            .copied()
            .unwrap_or_default();
        let latency = if index == MAIN_REPORTS - 1 && variant == &ALERTING {
            ALERTING_LATENCY
        } else {
            variant.latency() * (1.0 + noise) * jump(variant)
        };
        let entry = serde_json::json!({
            "parameters": variant.parameters(),
            "measures": {
                "latency": { "value": latency },
                "throughput": { "value": f64::from(variant.input_bytes) / latency },
            },
        });
        if let serde_json::Value::Array(entries) = benchmarks
            .entry(variant.benchmark)
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
        {
            entries.push(entry);
        }
    }
    serde_json::Value::Object(benchmarks).to_string()
}

async fn dismiss_alerts(
    api: &Api,
    project: &JsonProject,
    report: &serde_json::Value,
    token: &str,
) -> anyhow::Result<()> {
    let alerts = report
        .get("alerts")
        .and_then(serde_json::Value::as_array)
        .context("The report lists no alerts")?;
    anyhow::ensure!(
        alerts.len() == 1,
        "Expected one alert to dismiss, found {}",
        alerts.len()
    );
    for alert in alerts {
        let uuid = alert
            .get("uuid")
            .and_then(serde_json::Value::as_str)
            .context("An alert has no UUID")?;
        let path = format!("/v0/projects/{}/alerts/{uuid}", project.slug);
        let _alert: serde_json::Value = api
            .send(
                Method::Patch,
                &path,
                token,
                &serde_json::json!({ "status": "dismissed" }),
            )
            .await?;
    }
    Ok(())
}

/// The suite counts on exactly one active alert, on the variant that jumped last.
async fn check_alerts(api: &Api, project: &JsonProject, token: &str) -> anyhow::Result<()> {
    let path = format!("/v0/projects/{}/alerts?status=active", project.slug);
    let alerts: Vec<serde_json::Value> = api.get(&path, token).await?;
    let [alert] = alerts.as_slice() else {
        anyhow::bail!("Expected one active alert, found {}", alerts.len());
    };
    let benchmark = alert
        .pointer("/benchmark/name")
        .and_then(serde_json::Value::as_str);
    let parameters = alert.pointer("/variant/parameters");
    anyhow::ensure!(
        benchmark == Some(ALERTING.benchmark) && parameters == Some(&ALERTING.parameters()),
        "The active alert is on {alert}"
    );
    let path = format!("/v0/projects/{}/alerts", project.slug);
    let all: Vec<serde_json::Value> = api.get(&path, token).await?;
    anyhow::ensure!(
        all.len() == 2,
        "Expected one dismissed alert beside it, found {}",
        all.len()
    );
    Ok(())
}

/// The UUID of the project's dimension whose `field` is `value`.
async fn dimension_uuid(
    api: &Api,
    project: &JsonProject,
    token: &str,
    (dimension, field, value): (&str, &str, &str),
) -> anyhow::Result<String> {
    let path = format!("/v0/projects/{}/{dimension}?per_page=64", project.slug);
    let list: Vec<serde_json::Value> = api.get(&path, token).await?;
    list.iter()
        .find(|entry| entry.get(field).and_then(serde_json::Value::as_str) == Some(value))
        .and_then(|entry| entry.get("uuid").and_then(serde_json::Value::as_str))
        .map(ToOwned::to_owned)
        .with_context(|| format!("No {dimension} with {field} {value}"))
}

/// Three pins on Plots, top first, each at its own window: the first holds the active alert.
async fn pins(api: &Api, project: &JsonProject, token: &str) -> anyhow::Result<()> {
    let uuid = async |dimension: &str, field: &str, value: &str| {
        dimension_uuid(api, project, token, (dimension, field, value)).await
    };
    let branch = uuid("branches", "name", MAIN).await?;
    let testbed = uuid("testbeds", "name", TESTBED).await?;
    let latency = uuid("measures", "slug", "latency").await?;
    let throughput = uuid("measures", "slug", "throughput").await?;
    let path = format!("/v0/projects/{}/plots", project.slug);
    // Each pin goes to the top, so the last pinned is first.
    for (title, benchmark, parameters, measures, days) in [
        (
            "crc32c, Latency and Throughput on main",
            "crc32c",
            None,
            vec![latency.clone(), throughput],
            92,
        ),
        (
            "xxh3, Latency on main",
            "xxh3",
            None,
            vec![latency.clone()],
            7,
        ),
        (
            "blake3 input_bytes=65536 threads=1, Latency on main",
            ALERTING.benchmark,
            Some(serde_json::json!([{ "input_bytes": KIB_64, "threads": 1 }])),
            vec![latency.clone()],
            28,
        ),
    ] {
        let mut body = serde_json::json!({
            "title": title,
            "lower_value": false,
            "upper_value": false,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "layout": "dual",
            "window": days * 24 * 60 * 60,
            "branches": [branch],
            "testbeds": [testbed],
            "benchmarks": [uuid("benchmarks", "name", benchmark).await?],
            "measures": measures,
            "metrics": ["value"],
        });
        if let (Some(parameters), Some(object)) = (parameters, body.as_object_mut()) {
            object.insert("parameters".to_owned(), parameters);
        }
        let _plot: serde_json::Value = api.send(Method::Post, &path, token, &body).await?;
    }
    Ok(())
}

/// Version 0 runs whose first declares a bare percentage threshold on latency,
/// which the newest run's jump on blake3 crosses.
async fn version_zero_history(api: &Api, project: &JsonProject, token: &str) -> anyhow::Result<()> {
    let path = format!("/v0/projects/{}/reports", project.slug);
    for index in 0..V0_REPORTS {
        let start = LAST_V0_REPORT - V0_INTERVAL * i64::try_from(V0_REPORTS - 1 - index)?;
        let noise = JITTER.get(index).copied().unwrap_or_default();
        let mut benchmarks = serde_json::Map::new();
        for (benchmark, steady) in V0_BENCHMARKS {
            let jump = if index == V0_REPORTS - 1 && benchmark == V0_ALERTING {
                V0_JUMP
            } else {
                1.0
            };
            let latency = steady * (1.0 + noise) * jump;
            benchmarks.insert(
                benchmark.to_owned(),
                serde_json::json!({
                    "latency": {
                        "value": latency,
                        "lower_value": latency * (1.0 - V0_BOUND),
                        "upper_value": latency * (1.0 + V0_BOUND),
                    },
                    "throughput": { "value": f64::from(KIB_64) / latency },
                }),
            );
        }
        let hash = format!("{:07x}{}", V0_HASH + u64::try_from(index)?, "0".repeat(33));
        let mut report = report_body(
            MAIN,
            start,
            &hash,
            &serde_json::Value::Object(benchmarks).to_string(),
        )?;
        if index == 0
            && let Some(object) = report.as_object_mut()
        {
            object.insert(
                "thresholds".to_owned(),
                serde_json::json!({
                    "models": { "latency": { "test": "percentage", "upper_boundary": 0.1 } }
                }),
            );
        }
        let _json: serde_json::Value = api.send(Method::Post, &path, token, &report).await?;
    }
    let path = format!("/v0/projects/{}/alerts", project.slug);
    let alerts: Vec<serde_json::Value> = api.get(&path, token).await?;
    anyhow::ensure!(
        alerts.len() == 1,
        "Expected one alert in {VERSION_ZERO}, found {}",
        alerts.len()
    );
    Ok(())
}

/// A pin as the classic console makes one, with no metrics and its lower bound shown.
async fn version_zero_pin(api: &Api, project: &JsonProject, token: &str) -> anyhow::Result<()> {
    let uuid = async |dimension: &str, field: &str, value: &str| {
        dimension_uuid(api, project, token, (dimension, field, value)).await
    };
    let body = serde_json::json!({
        "title": V0_PIN,
        "lower_value": true,
        "upper_value": false,
        "lower_boundary": false,
        "upper_boundary": true,
        "x_axis": "date_time",
        "window": 28 * 24 * 60 * 60,
        "branches": [uuid("branches", "name", MAIN).await?],
        "testbeds": [uuid("testbeds", "name", TESTBED).await?],
        "benchmarks": [uuid("benchmarks", "name", V0_ALERTING).await?],
        "measures": [uuid("measures", "slug", "latency").await?],
    });
    let path = format!("/v0/projects/{}/plots", project.slug);
    let _plot: serde_json::Value = api.send(Method::Post, &path, token, &body).await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Variant {
    benchmark: &'static str,
    input_bytes: u32,
    threads: Option<u32>,
    simd: &'static str,
}

impl Variant {
    const fn new(
        benchmark: &'static str,
        input_bytes: u32,
        threads: Option<u32>,
        simd: &'static str,
    ) -> Self {
        Self {
            benchmark,
            input_bytes,
            threads,
            simd,
        }
    }

    fn parameters(&self) -> serde_json::Value {
        let mut parameters = serde_json::json!({
            "input_bytes": self.input_bytes,
            "simd": self.simd,
        });
        if let (Some(threads), Some(object)) = (self.threads, parameters.as_object_mut()) {
            object.insert("threads".to_owned(), threads.into());
        }
        parameters
    }

    /// The steady latency in nanoseconds; blake3 at 64 KiB on one thread with AVX2 is 19.4.
    fn latency(&self) -> f64 {
        let benchmark = match self.benchmark {
            "blake3" => 1.2125,
            "sha256" => 3.1,
            "xxh3" => 0.21,
            _ => 0.48,
        };
        let size = if self.input_bytes == KIB_1 { 1.0 } else { 16.0 };
        let threads = if self.threads == Some(4) { 0.55 } else { 1.0 };
        let simd = if self.simd == "avx2" { 1.0 } else { 1.35 };
        benchmark * size * threads * simd
    }
}

/// A thin JSON client for the API under test.
pub(super) struct Api {
    client: reqwest::Client,
    url: String,
    /// The API's log, which holds every email it sends.
    log: camino::Utf8PathBuf,
}

#[derive(Clone, Copy)]
pub(super) enum Method {
    Post,
    Put,
    Patch,
}

impl Api {
    fn new(url: &str, log: &Utf8Path) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: url.to_owned(),
            log: log.to_owned(),
        }
    }

    /// Sign a user up as a browser does, by the email's code through the console's relay, then
    /// name them and make the key the suite's own requests send.
    async fn sign_up(&self, (name, slug, email): (&str, &str, &str)) -> anyhow::Result<SeedReader> {
        let path = "/v0/auth/email";
        let started = relayed(self.client.post(format!("{}{path}", self.url)), None)
            .json(&serde_json::json!({ "email": email }))
            .send()
            .await?;
        let pending = cookie(&started, PENDING_COOKIE)
            .with_context(|| format!("{path} answered {}", started.status()))?;
        let code = self.mailed_code(email).await?;
        let path = "/v0/auth/code";
        let proved = relayed(
            self.client.post(format!("{}{path}", self.url)),
            Some((PENDING_COOKIE, &pending)),
        )
        .json(&serde_json::json!({ "code": code }))
        .send()
        .await?;
        let session = cookie(&proved, SESSION_COOKIE)
            .with_context(|| format!("{path} answered {}", proved.status()))?;
        let signed_in: serde_json::Value = read_answer(proved, path).await?;
        let uuid = signed_in
            .get("user")
            .and_then(|user| user.get("uuid"))
            .and_then(serde_json::Value::as_str)
            .context("The sign-in named no user")?;
        let user: JsonUser = self
            .send_in_session(
                Method::Patch,
                &format!("/v0/users/{uuid}"),
                &session,
                &serde_json::json!({ "name": name, "slug": slug }),
            )
            .await?;
        let key: JsonUserKeyCreated = self
            .send_in_session(
                Method::Post,
                &format!("/v0/users/{slug}/keys"),
                &session,
                &serde_json::json!({ "name": "e2e" }),
            )
            .await?;
        Ok(SeedReader {
            user,
            session,
            key: key.key.into(),
        })
    }

    /// The code in the newest sign-in email the API logged for `email`.
    async fn mailed_code(&self, email: &str) -> anyhow::Result<String> {
        let deadline = Instant::now() + MAIL_TIMEOUT;
        loop {
            let log = std::fs::read_to_string(&self.log)?;
            if let Some(code) = log.lines().rev().find_map(|line| code_in(line, email)) {
                return Ok(code);
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "The API logged no sign-in email to {email}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub(super) async fn project(
        &self,
        organization: &JsonOrganization,
        name: &str,
        visibility: &str,
        token: &str,
    ) -> anyhow::Result<JsonProject> {
        let path = format!("/v0/organizations/{}/projects", organization.slug);
        let body = serde_json::json!({ "name": name, "visibility": visibility });
        self.send(Method::Post, &path, token, &body).await
    }

    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        token: &str,
    ) -> anyhow::Result<T> {
        let request = self
            .client
            .get(format!("{}{path}", self.url))
            .bearer_auth(token);
        read(request, path).await
    }

    pub(super) async fn send<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: &serde_json::Value,
    ) -> anyhow::Result<T> {
        read(
            self.request(method, path).bearer_auth(token).json(body),
            path,
        )
        .await
    }

    /// Send the bytes of a file.
    pub(super) async fn send_chunk(
        &self,
        path: &str,
        token: &str,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        let request = self
            .request(Method::Patch, path)
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec());
        read::<serde_json::Value>(request, path).await.map(drop)
    }

    /// [`Api::send`] in a browser's session, for what only a session may do.
    async fn send_in_session<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        session: &str,
        body: &serde_json::Value,
    ) -> anyhow::Result<T> {
        let request = relayed(self.request(method, path), Some((SESSION_COOKIE, session)));
        read(request.json(body), path).await
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let url = format!("{}{path}", self.url);
        match method {
            Method::Post => self.client.post(url),
            Method::Put => self.client.put(url),
            Method::Patch => self.client.patch(url),
        }
    }
}

/// The value of the cookie `name` that `response` sets.
/// `request` as the console's relay sends a page's own: from its origin, with the relay's
/// secret, and with `cookie` when given.
fn relayed(
    request: reqwest::RequestBuilder,
    cookie: Option<(&str, &str)>,
) -> reqwest::RequestBuilder {
    let request = request
        .header("Sec-Fetch-Site", "same-origin")
        .header(bencher_json::RELAY_SECRET, RELAY_SECRET);
    if let Some((name, value)) = cookie {
        request.header(reqwest::header::COOKIE, format!("{name}={value}"))
    } else {
        request
    }
}

fn cookie(response: &reqwest::Response, name: &str) -> anyhow::Result<String> {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| {
            value
                .split(';')
                .next()?
                .strip_prefix(name)?
                .strip_prefix('=')
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
        .with_context(|| format!("No {name} cookie was set"))
}

/// The code in a log line that holds the sign-in email to `email`.
fn code_in(line: &str, email: &str) -> Option<String> {
    const SUBJECT: &str = "Subject: Your Bencher code is ";
    let message: serde_json::Value = serde_json::from_str(line).ok()?;
    let message = message.get("msg")?.as_str()?;
    if !message.contains(&format!("<{email}>")) {
        return None;
    }
    let (_, rest) = message.split_once(SUBJECT)?;
    let code = rest.get(..6)?;
    code.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| code.to_owned())
}

async fn read<T: serde::de::DeserializeOwned>(
    request: reqwest::RequestBuilder,
    path: &str,
) -> anyhow::Result<T> {
    read_answer(request.send().await?, path).await
}

async fn read_answer<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
    path: &str,
) -> anyhow::Result<T> {
    let status = response.status();
    let text = response.text().await?;
    anyhow::ensure!(status.is_success(), "{path} answered {status}: {text}");
    serde_json::from_str(&text).with_context(|| format!("{path} answered {text}"))
}
