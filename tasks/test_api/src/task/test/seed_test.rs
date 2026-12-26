use std::process::Command;

use assert_cmd::{assert::OutputAssertExt as _, cargo::CommandCargoExt as _};
#[cfg(feature = "plus")]
use bencher_json::project::changepoint::ChangepointStatus;
use bencher_json::{Url, UserKey};
use pretty_assertions::assert_eq;

use crate::{
    parser::TaskSeedTest,
    task::{
        session::{ApiLog, BrowserSession, Readers},
        test::cli_read::CliRead,
        unwrap_url,
    },
};

pub(crate) const BENCHER_CMD: &str = "bencher";
pub(crate) const HOST_ARG: &str = "--host";
pub(crate) const KEY_ARG: &str = "--key";
pub(crate) const ORG_SLUG: &str = "muriel-bagge";
/// Muriel's personal org slug doubles as her user slug.
pub(crate) const USER_SLUG: &str = ORG_SLUG;
pub(crate) const ADMIN_SLUG: &str = "eustace-bagge";
pub(crate) const PROJECT_ARG: &str = "--project";
pub(crate) const PROJECT_SLUG: &str = "the-computer";
pub(crate) const BRANCH_ARG: &str = "--branch";
pub(crate) const BRANCH_SLUG: &str = "master";
const HASH_ARG: &str = "--hash";
pub(crate) const TESTBED_ARG: &str = "--testbed";
pub(crate) const TESTBED_SLUG: &str = "base";
const MEASURE_ARG: &str = "--measure";
const MEASURE_SLUG: &str = "screams";

pub(crate) const ADMIN_EMAIL: &str = "eustace.bagge@nowhere.com";
pub(crate) const ADMIN_NAME: &str = "Eustace Bagge";
pub(crate) const USER_EMAIL: &str = "muriel.bagge@nowhere.com";
pub(crate) const USER_NAME: &str = "Muriel Bagge";
const INVITEE_EMAIL: &str = "katz@nowhere.com";

const ACTIVE: &[&str] = &["--status", "active"];
const SILENCED: &[&str] = &["--status", "silenced"];
const SILENCED_AND_ARCHIVED: &[&str] = &["--status", "silenced", "--archived"];

const REPO_NAME: &str = "bencher";
const NO_GIT_NAME: &str = "Project";
const UNCLAIMED_SLUG: &str = "unclaimed";
const CLAIMED_SLUG: &str = "claimed";
#[cfg(feature = "plus")]
const CHANGEPOINT_PROJECT_SLUG: &str = "changepoints";
const PROJECT_KEY_NAME: &str = "seed-test-key";
const PROJECT_KEY_UPDATED_NAME: &str = "seed-test-key-updated";
const USER_KEY_NAME: &str = "seed-test-user-key";
const USER_KEY_UPDATED_NAME: &str = "seed-test-user-key-updated";

pub(crate) const CLI_DIR: &str = "./services/cli";

// https://courage.fandom.com/wiki/Perfect#Plot
const PERFECT_SEED: &str = "6";

// Each reset stands for its own CI run, so none takes the start point idempotency key
// of the GitHub Actions run that the test may run in.
const GITHUB_ACTIONS: &str = "GITHUB_ACTIONS";

#[derive(Debug)]
pub struct SeedTest {
    pub url: Url,
    pub is_bencher_cloud: bool,
    pub no_git: bool,
    pub api_log: ApiLog,
}

impl TryFrom<TaskSeedTest> for SeedTest {
    type Error = anyhow::Error;

    fn try_from(test: TaskSeedTest) -> Result<Self, Self::Error> {
        let TaskSeedTest {
            url,
            is_bencher_cloud,
            no_git,
            api_log,
        } = test;

        let url = unwrap_url(url);
        let api_log = ApiLog::new(&url, api_log)?;

        Ok(Self {
            url,
            is_bencher_cloud,
            no_git,
            api_log,
        })
    }
}

impl SeedTest {
    fn project_name(&self) -> &str {
        if self.no_git { NO_GIT_NAME } else { REPO_NAME }
    }

    /// Seed the server, and return its readers, each signed in with a key of their own.
    pub fn exec(&self) -> anyhow::Result<Readers> {
        if self.is_bencher_cloud {
            println!("Running seed test as Bencher Cloud: {}", self.url);
        } else {
            println!("Running seed test as Bencher Self-Hosted: {}", self.url);
        }

        // Eustace Bagge signs in first, so he is the server admin.
        let readers = Readers::sign_in(&self.url, &self.api_log)?;
        self.exec_with(&readers)?;
        Ok(readers)
    }

    #[expect(
        clippy::cognitive_complexity,
        clippy::panic_in_result_fn,
        clippy::too_many_lines,
        reason = "seed test exercises full API workflow"
    )]
    fn exec_with(&self, readers: &Readers) -> anyhow::Result<()> {
        let host = self.url.as_ref();
        let admin_key = readers.admin.key.as_ref();
        let key = readers.user.key.as_ref();
        let bencher_cmd = Command::cargo_bin(BENCHER_CMD)?
            .get_program()
            .to_string_lossy()
            .to_string();

        let organizations = self.read(Some(key), &["org", "ls"])?;
        let as_admin = self.read(Some(admin_key), &["org", "view", ORG_SLUG])?;
        let as_user = self.read(Some(key), &["org", "view", ORG_SLUG])?;
        let organizations: bencher_json::JsonOrganizations = organizations.json()?;
        assert_eq!(organizations.0.len(), 1);
        let as_admin: bencher_json::JsonOrganization = as_admin.json()?;
        let as_user: bencher_json::JsonOrganization = as_user.json()?;
        let muriel_bagge_org_uuid = as_user.uuid;
        assert_eq!(as_admin.uuid, muriel_bagge_org_uuid);

        // An invitation needs a browser session signed in within the last 10 minutes, and the
        // invitee accepts it with a session of their own, signed in by the emailed code.
        let secret = readers
            .user
            .session
            .invite(ORG_SLUG, INVITEE_EMAIL, "Katz")?;
        let organization = BrowserSession::sign_in(&self.url, INVITEE_EMAIL, &self.api_log)?
            .accept_invite(&secret)?;
        assert_eq!(organization.slug.to_string(), ORG_SLUG);

        let projects = self.read(Some(key), &["project", "ls", ORG_SLUG])?;
        assert_eq!(projects.json::<bencher_json::JsonProjects>()?.0.len(), 0);

        // cargo run -- project create --host http://localhost:6610 --key $BENCHER_API_KEY --name "The Computer" --slug the-computer muriel-bagge
        let json = self.create_project(&readers.user.key)?;
        assert_eq!(json.bmf_version, bencher_json::BmfVersion::V1);

        let projects = self.read(Some(key), &["project", "ls", ORG_SLUG])?;
        let views = self.read_with_and_without(key, &["project", "view", PROJECT_SLUG])?;
        let branches = self.read_with_and_without(key, &["branch", "ls", PROJECT_SLUG])?;
        let testbeds = self.read_with_and_without(key, &["testbed", "ls", PROJECT_SLUG])?;
        let measures = self.read_with_and_without(key, &["measure", "ls", PROJECT_SLUG])?;
        assert_eq!(projects.json::<bencher_json::JsonProjects>()?.0.len(), 1);
        for view in views {
            view.json::<bencher_json::JsonProject>()?;
        }
        for branches in branches {
            assert_eq!(branches.json::<bencher_json::JsonBranches>()?.0.len(), 0);
        }
        for testbeds in testbeds {
            assert_eq!(testbeds.json::<bencher_json::JsonTestbeds>()?.0.len(), 0);
        }
        for measures in measures {
            assert_eq!(measures.json::<bencher_json::JsonMeasures>()?.0.len(), 0);
        }

        // cargo run -- branch create --host http://localhost:6610 --key $BENCHER_API_KEY --name master --slug master the-computer
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "branch",
            "create",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            "--name",
            "master",
            "--slug",
            BRANCH_SLUG,
            PROJECT_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonBranch =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        // cargo run -- testbed create --host http://localhost:6610  --name Base --slug base the-computer
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "testbed",
            "create",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            "--name",
            "Base",
            "--slug",
            TESTBED_SLUG,
            PROJECT_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonTestbed =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        // cargo run -- measure create --host http://localhost:6610 --key $BENCHER_API_KEY --name Screams --slug screams --units "Decibels (dB)" the-computer
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "measure",
            "create",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            "--name",
            "Screams",
            "--slug",
            MEASURE_SLUG,
            "--units",
            "Decibels (dB)",
            PROJECT_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonMeasure =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        let branches = self.read_with_and_without(key, &["branch", "ls", PROJECT_SLUG])?;
        let branch =
            self.read_with_and_without(key, &["branch", "view", PROJECT_SLUG, BRANCH_SLUG])?;
        let testbeds = self.read_with_and_without(key, &["testbed", "ls", PROJECT_SLUG])?;
        let testbed =
            self.read_with_and_without(key, &["testbed", "view", PROJECT_SLUG, TESTBED_SLUG])?;
        let measures = self.read_with_and_without(key, &["measure", "ls", PROJECT_SLUG])?;
        let measure =
            self.read_with_and_without(key, &["measure", "view", PROJECT_SLUG, MEASURE_SLUG])?;
        for branches in branches {
            assert_eq!(branches.json::<bencher_json::JsonBranches>()?.0.len(), 1);
        }
        for view in branch {
            view.json::<bencher_json::JsonBranch>()?;
        }
        for testbeds in testbeds {
            assert_eq!(testbeds.json::<bencher_json::JsonTestbeds>()?.0.len(), 1);
        }
        for view in testbed {
            view.json::<bencher_json::JsonTestbed>()?;
        }
        for measures in measures {
            assert_eq!(measures.json::<bencher_json::JsonMeasures>()?.0.len(), 1);
        }
        for view in measure {
            view.json::<bencher_json::JsonMeasure>()?;
        }

        // A new key needs a browser session signed in within the last 10 minutes.
        let project_key_created = readers
            .user
            .session
            .create_project_key(PROJECT_SLUG, PROJECT_KEY_NAME)?;
        let project_key = project_key_created.key.as_ref().to_owned();
        let project_key_uuid_str = project_key_created.uuid.to_string();

        // cargo run -- run --host http://localhost:6610 --key $PROJECT_KEY --project the-computer --quiet bencher mock --seed 6
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            project_key.as_str(),
            PROJECT_ARG,
            PROJECT_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        // bencher mock --seed 6 | bencher run --host http://localhost:6610 --key $PROJECT_KEY --project the-computer --format json --quiet
        let mock_output = Command::cargo_bin(BENCHER_CMD)?
            .args(["mock", "--seed", PERFECT_SEED])
            .current_dir(CLI_DIR)
            .output()?;
        assert!(mock_output.status.success(), "{mock_output:?}");
        let output = Command::cargo_bin(BENCHER_CMD)?
            .args([
                "run",
                HOST_ARG,
                host,
                KEY_ARG,
                project_key.as_str(),
                PROJECT_ARG,
                PROJECT_SLUG,
                "--format",
                "json",
                "--quiet",
            ])
            .current_dir(CLI_DIR)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write as _;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(&mock_output.stdout)?;
                }
                child.wait_with_output()
            })?;
        assert!(
            output.status.success(),
            "piped bencher run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let _json: bencher_json::JsonReport = serde_json::from_slice(&output.stdout).unwrap();

        for thresholds in self.read_with_and_without(key, &["threshold", "ls", PROJECT_SLUG])? {
            assert_eq!(
                thresholds.json::<bencher_json::JsonThresholds>()?.0.len(),
                0
            );
        }

        // cargo run -- threshold create --host http://localhost:6610 --key $BENCHER_API_KEY --branch master --testbed base --measure latency --test t --upper-boundary 0.99 the-computer
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "threshold",
            "create",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            BRANCH_ARG,
            BRANCH_SLUG,
            TESTBED_ARG,
            TESTBED_SLUG,
            MEASURE_ARG,
            "latency",
            "--test",
            "t_test",
            "--upper-boundary",
            "0.99",
            PROJECT_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let threshold: bencher_json::JsonThreshold =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        let threshold_uuid = threshold.uuid.to_string();
        let thresholds = self.read_with_and_without(key, &["threshold", "ls", PROJECT_SLUG])?;
        let threshold =
            self.read_with_and_without(key, &["threshold", "view", PROJECT_SLUG, &threshold_uuid])?;
        let alerts = self.read_with_and_without(key, &["alert", "ls", PROJECT_SLUG])?;
        for thresholds in thresholds {
            assert_eq!(
                thresholds.json::<bencher_json::JsonThresholds>()?.0.len(),
                1
            );
        }
        for view in threshold {
            view.json::<bencher_json::JsonThreshold>()?;
        }
        for alerts in alerts {
            assert_eq!(alerts.json::<bencher_json::JsonAlerts>()?.0.len(), 0);
        }

        let mut hash = Hash::new();
        for i in 0..30i32 {
            let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
            if i.rem_euclid(4) == 0 {
                // Project key + hash + single-string command
                cmd.args([
                    "run",
                    HOST_ARG,
                    host,
                    KEY_ARG,
                    project_key.as_str(),
                    PROJECT_ARG,
                    PROJECT_SLUG,
                    BRANCH_ARG,
                    BRANCH_SLUG,
                    HASH_ARG,
                    &hash.next(),
                    TESTBED_ARG,
                    TESTBED_SLUG,
                    "--format",
                    "json",
                    "--quiet",
                    &format!("{bencher_cmd} mock --seed {PERFECT_SEED} --measure latency --measure {MEASURE_SLUG}"),
                ])
            } else if i.rem_euclid(4) == 1 {
                // Token + no hash + separate args
                cmd.args([
                    "run",
                    HOST_ARG,
                    host,
                    KEY_ARG,
                    key,
                    PROJECT_ARG,
                    PROJECT_SLUG,
                    BRANCH_ARG,
                    BRANCH_SLUG,
                    TESTBED_ARG,
                    TESTBED_SLUG,
                    "--format",
                    "json",
                    "--quiet",
                    &bencher_cmd,
                    "mock",
                    "--seed",
                    PERFECT_SEED,
                    "--measure",
                    "latency",
                    "--measure",
                    MEASURE_SLUG,
                ])
            } else if i.rem_euclid(4) == 2 {
                // Token + hash + single-string command
                cmd.args([
                    "run",
                    HOST_ARG,
                    host,
                    KEY_ARG,
                    key,
                    PROJECT_ARG,
                    PROJECT_SLUG,
                    BRANCH_ARG,
                    BRANCH_SLUG,
                    HASH_ARG,
                    &hash.next(),
                    TESTBED_ARG,
                    TESTBED_SLUG,
                    "--format",
                    "json",
                    "--quiet",
                    &format!("{bencher_cmd} mock --seed {PERFECT_SEED} --measure latency --measure {MEASURE_SLUG}"),
                ])
            } else {
                // Project key + no hash + separate args
                cmd.args([
                    "run",
                    HOST_ARG,
                    host,
                    KEY_ARG,
                    project_key.as_str(),
                    PROJECT_ARG,
                    PROJECT_SLUG,
                    BRANCH_ARG,
                    BRANCH_SLUG,
                    TESTBED_ARG,
                    TESTBED_SLUG,
                    "--format",
                    "json",
                    "--quiet",
                    &bencher_cmd,
                    "mock",
                    "--seed",
                    PERFECT_SEED,
                    "--measure",
                    "latency",
                    "--measure",
                    MEASURE_SLUG,
                ])
            }
            .current_dir(CLI_DIR);
            let assert = cmd.assert().success();
            let _json: bencher_json::JsonReport =
                serde_json::from_slice(&assert.get_output().stdout).unwrap();
        }

        assert_eq!(self.alert_counts([&[]])?, [0]);

        // cargo run -- run --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --branch master --branch-reset --testbed base --quiet bencher mock
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            BRANCH_SLUG,
            HASH_ARG,
            &hash.next(),
            TESTBED_ARG,
            TESTBED_SLUG,
            "--threshold-measure",
            MEASURE_SLUG,
            "--threshold-metric",
            "value",
            "--threshold-test",
            "t_test",
            "--threshold-upper-boundary",
            "0.98",
            "--thresholds-reset",
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
            "--measure",
            "latency",
            "--measure",
            MEASURE_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        assert_eq!(self.alert_counts([&[]])?, [0]);

        // cargo run -- run --host http://localhost:6610 --key $PROJECT_KEY --project the-computer --branch feature-branch --branch-start-point master --testbed base --quiet bencher mock
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            project_key.as_str(),
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-branch",
            HASH_ARG,
            &hash.next(),
            "--start-point",
            BRANCH_SLUG,
            "--start-point-clone-thresholds",
            "--start-point-reset",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
            "--measure",
            "latency",
            "--measure",
            MEASURE_SLUG,
        ])
        .env_remove(GITHUB_ACTIONS)
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        assert_eq!(self.alert_counts([&[]])?, [0]);

        // This shouldn't generate any alerts because we reset the thresholds on the start point branch
        // cargo run -- run --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --branch feature-branch --branch-start-point master --testbed base --quiet bencher mock
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-branch",
            HASH_ARG,
            &hash.next(),
            "--start-point",
            BRANCH_SLUG,
            "--start-point-clone-thresholds",
            "--start-point-reset",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
            "--pow",
            "10",
        ])
        .env_remove(GITHUB_ACTIONS)
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        assert_eq!(self.alert_counts([&[]])?, [0]);

        // The list of reports orders them by the second they start in, and this one must be the first.
        std::thread::sleep(std::time::Duration::from_secs(1));

        // This should generate alerts because we are using the measure that has a thresholds set for it on the start point branch
        // cargo run -- run --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --branch feature-branch --branch-start-point master --testbed base --quiet bencher mock
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-branch",
            HASH_ARG,
            &hash.next(),
            "--start-point",
            BRANCH_SLUG,
            "--start-point-clone-thresholds",
            "--start-point-reset",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
            "--measure",
            MEASURE_SLUG,
            "--pow",
            "10",
        ])
        .env_remove(GITHUB_ACTIONS)
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        assert_eq!(self.alert_counts([&[]])?, [5]);

        let reports = self.read(None, &["report", "ls", PROJECT_SLUG])?;
        let expanded = self.read(None, &["report", "ls", "--expand", PROJECT_SLUG])?;
        let reports: bencher_json::JsonReports = reports.json()?;
        // The reports list collapses the results and alerts by default
        for report in &reports.0 {
            assert!(
                report.results.is_none(),
                "Report results should be collapsed by default"
            );
            assert!(
                report.alerts.is_none(),
                "Report alerts should be collapsed by default"
            );
            assert!(
                !report.counts.results.is_empty(),
                "Report counts should always be included"
            );
        }
        // The reports are in reverse chronological order,
        // so the first report is the one that generated the alerts
        let first_report = reports.0.first().unwrap();
        assert_eq!(first_report.counts.alerts.total, 5);
        assert_eq!(first_report.counts.alerts.active, 5);

        let reports: bencher_json::JsonReports = expanded.json()?;
        // Expanded reports include the full results and alerts,
        // and the counts are consistent with them
        for report in &reports.0 {
            let results = report.results.as_ref().unwrap();
            assert_eq!(results.len(), report.counts.results.len());
            let alerts = report.alerts.as_ref().unwrap();
            assert_eq!(
                u32::try_from(alerts.len()).unwrap(),
                report.counts.alerts.total
            );
        }
        let first_report = reports.0.first().unwrap();
        assert_eq!(first_report.counts.alerts.total, 5);

        // Reset the feature branch
        // cargo run -- run --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --branch master --branch-reset --testbed base --quiet bencher mock
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-branch",
            HASH_ARG,
            &hash.next(),
            "--start-point-reset",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .env_remove(GITHUB_ACTIONS)
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        // These alerts should be silenced
        assert_eq!(self.alert_counts([&[], ACTIVE, SILENCED])?, [5, 0, 5]);

        // Archive the `feature-branch` branch
        // cargo run -- archive --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --branch feature-branch
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "archive",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-branch",
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        assert_eq!(
            String::from_utf8_lossy(&assert.get_output().stdout),
            "Successfully archived the branch (feature-branch).\n"
        );

        assert_eq!(
            self.alert_counts([&[], ACTIVE, SILENCED, SILENCED_AND_ARCHIVED])?,
            [0, 0, 0, 5]
        );

        // Unarchive the `feature-branch` branch
        // cargo run -- archive --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --branch feature-branch
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "unarchive",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-branch",
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        assert_eq!(
            String::from_utf8_lossy(&assert.get_output().stdout),
            "Successfully unarchived the branch (feature-branch).\n"
        );

        assert_eq!(
            self.alert_counts([&[], ACTIVE, SILENCED, SILENCED_AND_ARCHIVED])?,
            [5, 0, 5, 0]
        );
        // Generate alerts on the master branch using already defined Thresholds
        // cargo run -- run --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --branch master --testbed base --quiet bencher mock --pow 10
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            BRANCH_SLUG,
            HASH_ARG,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
            "--measure",
            MEASURE_SLUG,
            "--pow",
            "10",
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        assert_eq!(self.alert_counts([&[], ACTIVE])?, [10, 5]);
        let silenced = self.read(None, &["alert", "ls", PROJECT_SLUG, "--status", "silenced"])?;
        let alerts: bencher_json::JsonAlerts = silenced.json()?;
        assert_eq!(alerts.0.len(), 5);

        let alert = alerts.0.first().expect("test asserts alerts exist above");
        self.read(
            Some(key),
            &["alert", "view", PROJECT_SLUG, &alert.uuid.to_string()],
        )?
        .json::<bencher_json::JsonAlert>()?;

        // If the start point hash is missing, fall back to the start point branch's latest version
        // https://github.com/bencherdev/bencher/issues/450
        // https://github.com/bencherdev/bencher/issues/774
        // cargo run -- run --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --branch feature-hash --branch-start-point master --branch-start-point-hash badbadbadbadbadbadbadbadbadbadbadbadbad1 --testbed base --quiet bencher mock
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-hash",
            HASH_ARG,
            &hash.next(),
            "--start-point",
            BRANCH_SLUG,
            "--start-point-hash",
            "badbadbadbadbadbadbadbadbadbadbadbadbad1",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        // The hash doesn't exist, so it falls back to the start point branch's latest version
        assert!(json.branch.head.start_point.is_some(), "{json:?}");

        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-hash",
            HASH_ARG,
            &hash.next(),
            "--start-point",
            BRANCH_SLUG,
            "--start-point-hash",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(
            json.branch
                .head
                .start_point
                .unwrap()
                .version
                .hash
                .unwrap()
                .as_ref(),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );

        // If the start point hash does not exist, fall back to the start point branch's latest version
        // https://github.com/bencherdev/bencher/issues/774
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-hash",
            HASH_ARG,
            &hash.next(),
            "--start-point",
            BRANCH_SLUG,
            "--start-point-hash",
            "badbadbadbadbadbadbadbadbadbadbadbadbad2",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        // The hash doesn't exist, so it falls back to the start point branch's latest version
        assert!(json.branch.head.start_point.is_some(), "{json:?}");

        // If the start point branch does not exist, fall back to no start point
        // https://github.com/bencherdev/bencher/issues/774
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            BRANCH_ARG,
            "feature-hash-no-sp",
            HASH_ARG,
            &hash.next(),
            "--start-point",
            "non-existent-branch",
            "--start-point-hash",
            "badbadbadbadbadbadbadbadbadbadbadbadbad3",
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        // The start point branch doesn't exist, so there is no start point
        assert!(json.branch.head.start_point.is_none(), "{json:?}");

        // Anonymous report
        // It should use the same on-the-fly project across multiple runs
        let mut anonymous_project: Option<bencher_json::JsonProject> = None;
        for _ in 0..3 {
            let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
            cmd.args([
                "run",
                HOST_ARG,
                host,
                // This is needed to run in CI
                "--ci-on-the-fly",
                "--format",
                "json",
                "--quiet",
                &bencher_cmd,
                "mock",
                "--seed",
                PERFECT_SEED,
            ])
            .current_dir(CLI_DIR);
            let assert = cmd.assert().success();
            let json: bencher_json::JsonReport =
                serde_json::from_slice(&assert.get_output().stdout).unwrap();

            if let Some(project) = &anonymous_project {
                assert_eq!(json.project.uuid, project.uuid);
                assert_eq!(json.project.organization, project.organization);
                assert_eq!(json.project.name, project.name);
                assert_eq!(json.project.slug, project.slug);
                assert_eq!(json.project.claimed, project.claimed);
            } else {
                assert_eq!(
                    json.project.uuid.as_ref(),
                    json.project.organization.as_ref()
                );
                assert_eq!(json.project.name.as_ref(), self.project_name());
                if self.no_git {
                    // Without git, there is no repo name or hash in the slug
                    // The slug is just the testbed fingerprint
                    assert_eq!(json.project.slug.to_string().len(), 13, "{json:?}");
                } else {
                    assert!(
                        json.project.slug.to_string().starts_with(REPO_NAME),
                        "{json:?}"
                    );
                    assert_eq!(
                        json.project.slug.to_string().len(),
                        REPO_NAME.len() + 1 + 7 + 1 + 13,
                        "{json:?}"
                    );
                }
                assert_eq!(json.project.claimed, None);
                anonymous_project.replace(json.project);
            }
        }

        // Anonymous report with project slug
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            PROJECT_ARG,
            UNCLAIMED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(json.project.name.as_ref(), self.project_name());
        assert_eq!(json.project.slug.to_string(), UNCLAIMED_SLUG);
        assert_eq!(json.project.claimed, None);
        let organization_uuid = json.project.organization;
        let organization_uuid_str = organization_uuid.to_string();

        // Claim the organization
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "organization",
            "claim",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            &organization_uuid_str,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonOrganization =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(json.uuid, organization_uuid);
        assert_eq!(json.name.as_ref(), self.project_name());
        assert_eq!(json.slug.to_string(), UNCLAIMED_SLUG);
        assert!(json.claimed.is_some(), "{json:?}");

        // Claimed report with project slug
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            UNCLAIMED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(json.project.organization, organization_uuid);
        assert_eq!(json.project.name.as_ref(), self.project_name());
        assert_eq!(json.project.slug.to_string(), UNCLAIMED_SLUG);
        assert!(json.project.claimed.is_some(), "{json:?}");

        // On-the-fly project for user
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            // This is needed to run in CI
            "--ci-on-the-fly",
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        let anonymous_project = anonymous_project.unwrap();
        assert_eq!(json.project.organization, anonymous_project.organization);
        assert_eq!(json.project.name, anonymous_project.name);
        assert_eq!(json.project.slug, anonymous_project.slug);
        assert!(json.project.claimed.is_some(), "{json:?}");

        // On-the-fly project for user with project slug
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            CLAIMED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(json.project.organization, muriel_bagge_org_uuid);
        assert_eq!(json.project.name.as_ref(), self.project_name());
        assert_eq!(json.project.slug.to_string(), CLAIMED_SLUG);
        assert!(json.project.claimed.is_some(), "{json:?}");

        // Another on-the-fly project for user with project slug
        let bencher_one = "bencher-one";
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            bencher_one,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(json.project.organization, muriel_bagge_org_uuid);
        let project_name = self.project_name();
        assert_eq!(json.project.name.as_ref(), format!("{project_name} (1)"));
        assert_eq!(json.project.slug.to_string(), bencher_one);
        assert!(json.project.claimed.is_some(), "{json:?}");

        // Yet another on-the-fly project for user with project slug
        let bencher_two = "bencher-two";
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            bencher_two,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(json.project.organization, muriel_bagge_org_uuid);
        assert_eq!(json.project.name.as_ref(), format!("{project_name} (2)"));
        assert_eq!(json.project.slug.to_string(), bencher_two);
        assert!(json.project.claimed.is_some(), "{json:?}");

        // ========== Project Key CRUD Lifecycle ==========
        // Only a browser session lists, views, renames, or revokes a key.
        let session = &readers.user.session;
        let project_keys_path = format!("/v0/projects/{PROJECT_SLUG}/keys");
        let project_key_path = format!("{project_keys_path}/{project_key_uuid_str}");

        let keys: bencher_json::JsonProjectKeys =
            serde_json::from_str(&session.get(&project_keys_path)?)?;
        assert_eq!(
            keys.0.len(),
            1,
            "should have exactly one active key: {keys:?}"
        );
        #[expect(
            clippy::indexing_slicing,
            reason = "test asserts exactly one key above"
        )]
        {
            assert_eq!(keys.0[0].uuid, project_key_created.uuid);
            assert!(
                keys.0[0].revoked.is_none(),
                "key should not be revoked: {keys:?}"
            );
        }

        let key_view: bencher_json::JsonProjectKey =
            serde_json::from_str(&session.get(&project_key_path)?)?;
        assert_eq!(key_view.uuid, project_key_created.uuid);
        assert_eq!(key_view.name.as_ref(), PROJECT_KEY_NAME);
        assert!(
            key_view.revoked.is_none(),
            "key should not be revoked: {key_view:?}"
        );

        let key_updated: bencher_json::JsonProjectKey = serde_json::from_str(&session.send_json(
            "PATCH",
            &project_key_path,
            &serde_json::json!({ "name": PROJECT_KEY_UPDATED_NAME }),
        )?)?;
        assert_eq!(key_updated.uuid, project_key_created.uuid);
        assert_eq!(key_updated.name.as_ref(), PROJECT_KEY_UPDATED_NAME);

        // Verify the key still works after rename
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            project_key.as_str(),
            PROJECT_ARG,
            PROJECT_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        assert_eq!(session.delete(&project_key_path)?, 204);

        // The revoked key must NOT authenticate a bencher run
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            project_key.as_str(),
            PROJECT_ARG,
            PROJECT_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().failure();
        let output = assert.get_output();
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Status: 401"),
            "revoked project key should 401: {output:?}"
        );

        // Default list must hide the revoked key
        let keys: bencher_json::JsonProjectKeys =
            serde_json::from_str(&session.get(&project_keys_path)?)?;
        assert!(
            keys.0.iter().all(|k| k.uuid != project_key_created.uuid),
            "default list should hide revoked keys: {keys:?}"
        );

        // `revoked=true` must surface the revoked key
        let keys: bencher_json::JsonProjectKeys =
            serde_json::from_str(&session.get(&format!("{project_keys_path}?revoked=true"))?)?;
        let revoked_entry = keys
            .0
            .iter()
            .find(|k| k.uuid == project_key_created.uuid)
            .expect("revoked key should appear when revoked keys are asked for");
        assert!(
            revoked_entry.revoked.is_some(),
            "revoked key must carry a revoked timestamp: {revoked_entry:?}"
        );

        // Revoking the same key again should fail (already revoked)
        assert_eq!(
            session.delete(&project_key_path)?,
            409,
            "a revoked project key should not be revoked again"
        );

        // A project key without `--project` must fail fast in the CLI,
        // before any request is made (so the revoked state above is irrelevant).
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            project_key.as_str(),
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().failure();
        let output = assert.get_output();
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("requires `--project`"),
            "project key without --project should fail fast: {output:?}"
        );

        // ========== User Key CRUD Lifecycle ==========

        let user_key_created = session.create_user_key(ORG_SLUG, USER_KEY_NAME)?;
        let user_key = user_key_created.key.as_ref().to_owned();
        let user_key_uuid_str = user_key_created.uuid.to_string();
        let user_keys_path = format!("/v0/users/{ORG_SLUG}/keys");
        let user_key_path = format!("{user_keys_path}/{user_key_uuid_str}");

        // cargo run -- run --host http://localhost:6610 --key $USER_KEY --project the-computer --quiet bencher mock --seed 6
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            user_key.as_str(),
            PROJECT_ARG,
            PROJECT_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        // A user key is a drop-in JWT replacement on user endpoints too:
        // cargo run -- user view --host http://localhost:6610 --key $USER_KEY muriel-bagge
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "user",
            "view",
            HOST_ARG,
            host,
            KEY_ARG,
            user_key.as_str(),
            ORG_SLUG,
        ])
        .current_dir(CLI_DIR);
        cmd.assert().success();

        // A user key must NOT be able to create another user key
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "user",
            "key",
            "create",
            HOST_ARG,
            host,
            KEY_ARG,
            user_key.as_str(),
            "--name",
            "minted-by-key",
            ORG_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().failure();
        let output = assert.get_output();
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Status: 403"),
            "user key creating a user key should 403: {output:?}"
        );

        // Muriel's own key, which the seed's requests send, and the new one.
        let keys: bencher_json::JsonUserKeys =
            serde_json::from_str(&session.get(&user_keys_path)?)?;
        assert_eq!(
            keys.0.len(),
            2,
            "should have two active user keys: {keys:?}"
        );
        let listed = keys
            .0
            .iter()
            .find(|k| k.uuid == user_key_created.uuid)
            .expect("the new user key should be listed");
        assert!(
            listed.revoked.is_none(),
            "key should not be revoked: {keys:?}"
        );

        let key_view: bencher_json::JsonUserKey =
            serde_json::from_str(&session.get(&user_key_path)?)?;
        assert_eq!(key_view.uuid, user_key_created.uuid);
        assert_eq!(key_view.name.as_ref(), USER_KEY_NAME);
        assert!(
            key_view.revoked.is_none(),
            "key should not be revoked: {key_view:?}"
        );

        let key_updated: bencher_json::JsonUserKey = serde_json::from_str(&session.send_json(
            "PATCH",
            &user_key_path,
            &serde_json::json!({ "name": USER_KEY_UPDATED_NAME }),
        )?)?;
        assert_eq!(key_updated.uuid, user_key_created.uuid);
        assert_eq!(key_updated.name.as_ref(), USER_KEY_UPDATED_NAME);

        // Verify the key still works after rename
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            user_key.as_str(),
            PROJECT_ARG,
            PROJECT_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        // A user key cannot revoke itself: only a user session manages keys.
        // cargo run -- user key revoke --host http://localhost:6610 --key $USER_KEY muriel-bagge <uuid>
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "user",
            "key",
            "revoke",
            HOST_ARG,
            host,
            KEY_ARG,
            user_key.as_str(),
            ORG_SLUG,
            user_key_uuid_str.as_str(),
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().failure();
        let output = assert.get_output();
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Status: 403"),
            "user key revoking itself should 403: {output:?}"
        );

        assert_eq!(session.delete(&user_key_path)?, 204);

        // The revoked key must NOT authenticate a bencher run
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            user_key.as_str(),
            PROJECT_ARG,
            PROJECT_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().failure();
        let output = assert.get_output();
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Status: 401"),
            "revoked user key should 401: {output:?}"
        );

        // Default list must hide the revoked key
        let keys: bencher_json::JsonUserKeys =
            serde_json::from_str(&session.get(&user_keys_path)?)?;
        assert!(
            keys.0.iter().all(|k| k.uuid != user_key_created.uuid),
            "default list should hide revoked keys: {keys:?}"
        );

        // `revoked=true` must surface the revoked key
        let keys: bencher_json::JsonUserKeys =
            serde_json::from_str(&session.get(&format!("{user_keys_path}?revoked=true"))?)?;
        let revoked_entry = keys
            .0
            .iter()
            .find(|k| k.uuid == user_key_created.uuid)
            .expect("revoked key should appear when revoked keys are asked for");
        assert!(
            revoked_entry.revoked.is_some(),
            "revoked key must carry a revoked timestamp: {revoked_entry:?}"
        );

        // Revoking the same key again should fail (already revoked)
        assert_eq!(
            session.delete(&user_key_path)?,
            409,
            "a revoked user key should not be revoked again"
        );

        #[cfg(feature = "plus")]
        self.plus_exec(readers)?;

        Ok(())
    }

    /// Only what the runner test needs of the seed: its readers, its project, and its 2 runners,
    /// each with a spec.
    #[cfg(feature = "plus")]
    pub fn exec_runner_setup(&self) -> anyhow::Result<Readers> {
        println!("Setting up the runner test: {}", self.url);

        let readers = Readers::sign_in(&self.url, &self.api_log)?;
        self.runner_setup(&readers)?;
        Ok(readers)
    }

    /// Sign the readers in to Bencher Cloud, and check the caps on its sign-in emails.
    #[cfg(feature = "plus")]
    pub fn exec_cloud_sign_in(&self) -> anyhow::Result<Readers> {
        println!("Signing in to Bencher Cloud: {}", self.url);

        let readers = Readers::sign_in(&self.url, &self.api_log)?;
        self.sign_in_email_caps()?;
        Ok(readers)
    }

    /// Only what a deployed server can fail after a local one ran the whole seed: the limits and
    /// the plans that Bencher Cloud's config turns on, and what the runner test needs.
    #[cfg(feature = "plus")]
    pub fn exec_deployed(&self, readers: &Readers) -> anyhow::Result<()> {
        println!("Checking Bencher Cloud's limits and plans: {}", self.url);

        self.runner_setup(readers)?;
        self.unclaimed_limit()?;
        self.sso_needs_a_plan(readers)?;
        self.server_stats(readers)
    }

    #[cfg(feature = "plus")]
    fn runner_setup(&self, readers: &Readers) -> anyhow::Result<()> {
        let admin_key = &readers.admin.key;
        self.create_project(&readers.user.key)?;
        self.create_spec(admin_key, "Test Spec", &["--sandbox", "firecracker"])?;
        self.create_runner(admin_key, "Test Runner")?;
        self.add_runner_spec(admin_key, "test-spec", "test-runner")?;
        self.create_no_sandbox_runner(admin_key)
    }

    /// Start a CLI command that only reads, as the reader who holds `key` or as one with none.
    fn read(&self, key: Option<&str>, args: &[&str]) -> anyhow::Result<CliRead> {
        CliRead::start(&self.url, key, args)
    }

    /// Start a CLI command that only reads as 2 readers: one with no key, and one who holds `key`.
    fn read_with_and_without(&self, key: &str, args: &[&str]) -> anyhow::Result<[CliRead; 2]> {
        Ok([self.read(None, args)?, self.read(Some(key), args)?])
    }

    /// How many alerts of the project each of `filters` leaves, as a reader with no key sees them.
    fn alert_counts<const N: usize>(&self, filters: [&[&str]; N]) -> anyhow::Result<[usize; N]> {
        let list = ["alert", "ls", PROJECT_SLUG, "--per-page", "255"];
        let reads = filters.map(|filter| self.read(None, &[&list[..], filter].concat()));
        let mut counts = [0; N];
        for (count, read) in counts.iter_mut().zip(reads) {
            *count = read?.json::<bencher_json::JsonAlerts>()?.0.len();
        }
        Ok(counts)
    }

    fn create_project(&self, key: &UserKey) -> anyhow::Result<bencher_json::JsonProject> {
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "project",
            "create",
            HOST_ARG,
            self.url.as_ref(),
            KEY_ARG,
            key.as_ref(),
            "--name",
            "The Computer",
            "--slug",
            PROJECT_SLUG,
            ORG_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        Ok(serde_json::from_slice(&assert.get_output().stdout)?)
    }

    #[cfg(feature = "plus")]
    fn create_spec(
        &self,
        admin_key: &UserKey,
        name: &str,
        sandbox_args: &[&str],
    ) -> anyhow::Result<bencher_json::JsonSpec> {
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "spec",
            "create",
            HOST_ARG,
            self.url.as_ref(),
            KEY_ARG,
            admin_key.as_ref(),
            "--name",
            name,
            "--os",
            "linux",
            "--architecture",
            "x86_64",
            "--cpu",
            "4",
            "--memory",
            "8589934592",
            "--disk",
            "1073741824",
        ])
        .args(sandbox_args)
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        Ok(serde_json::from_slice(&assert.get_output().stdout)?)
    }

    #[cfg(feature = "plus")]
    fn create_runner(
        &self,
        admin_key: &UserKey,
        name: &str,
    ) -> anyhow::Result<bencher_json::JsonRunnerKey> {
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "runner",
            "create",
            HOST_ARG,
            self.url.as_ref(),
            KEY_ARG,
            admin_key.as_ref(),
            "--name",
            name,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        Ok(serde_json::from_slice(&assert.get_output().stdout)?)
    }

    #[cfg(feature = "plus")]
    fn add_runner_spec(
        &self,
        admin_key: &UserKey,
        spec: &str,
        runner: &str,
    ) -> anyhow::Result<bencher_json::JsonRunner> {
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "runner",
            "spec",
            "add",
            HOST_ARG,
            self.url.as_ref(),
            KEY_ARG,
            admin_key.as_ref(),
            "--spec",
            spec,
            runner,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        Ok(serde_json::from_slice(&assert.get_output().stdout)?)
    }

    /// The runner whose jobs run with no sandbox, and its spec.
    #[cfg(feature = "plus")]
    fn create_no_sandbox_runner(&self, admin_key: &UserKey) -> anyhow::Result<()> {
        self.create_spec(admin_key, "No Sandbox Spec", &[])?;
        self.create_runner(admin_key, "Test Runner No Sandbox")?;
        self.add_runner_spec(admin_key, "no-sandbox-spec", "test-runner-no-sandbox")?;
        Ok(())
    }

    #[cfg(feature = "plus")]
    fn plus_exec(&self, readers: &Readers) -> anyhow::Result<()> {
        if self.is_bencher_cloud {
            self.unclaimed_limit()?;
            self.sign_in_email_caps()?;
        }
        self.sso_needs_a_plan(readers)?;
        self.server_stats(readers)?;

        self.runner_spec_exec(readers)?;

        self.changepoints_exec(readers)?;

        Ok(())
    }

    #[cfg(feature = "plus")]
    #[expect(
        clippy::panic_in_result_fn,
        clippy::too_many_lines,
        reason = "integration test exercises full spec workflow"
    )]
    fn runner_spec_exec(&self, readers: &Readers) -> anyhow::Result<()> {
        let host = self.url.as_ref();
        let admin_key = readers.admin.key.as_ref();

        // Create a spec
        // cargo run -- spec create --host http://localhost:6610 --key $ADMIN_BENCHER_API_KEY --name "Test Spec" --architecture x86_64 --sandbox firecracker --cpu 4 --memory 8589934592 --disk 1073741824
        let spec = self.create_spec(
            &readers.admin.key,
            "Test Spec",
            &["--sandbox", "firecracker"],
        )?;
        assert_eq!(spec.name.as_ref(), "Test Spec");
        assert_eq!(AsRef::<str>::as_ref(&spec.slug), "test-spec");
        let spec_uuid = spec.uuid;

        let specs = self.read(Some(admin_key), &["spec", "list"])?;
        let spec = self.read(Some(admin_key), &["spec", "view", "test-spec"])?;
        assert_eq!(specs.json::<bencher_json::JsonSpecs>()?.0.len(), 1);
        assert_eq!(spec.json::<bencher_json::JsonSpec>()?.uuid, spec_uuid);

        // Create a runner
        // cargo run -- runner create --host http://localhost:6610 --key $ADMIN_BENCHER_API_KEY --name "Test Runner"
        let runner_key = self.create_runner(&readers.admin.key, "Test Runner")?;
        let runner_uuid = runner_key.uuid;

        let runners = self.read(Some(admin_key), &["runner", "list"])?;
        let runner = self.read(Some(admin_key), &["runner", "view", "test-runner"])?;
        assert_eq!(runners.json::<bencher_json::JsonRunners>()?.0.len(), 1);
        let runner: bencher_json::JsonRunner = runner.json()?;
        assert_eq!(runner.uuid, runner_uuid);
        assert_eq!(runner.name.as_ref(), "Test Runner");
        assert!(runner.specs.is_empty(), "Expected no specs for new runner");

        // Add spec to runner
        // cargo run -- runner spec add --host http://localhost:6610 --key $ADMIN_BENCHER_API_KEY --spec test-spec test-runner
        let runner = self.add_runner_spec(&readers.admin.key, "test-spec", "test-runner")?;
        assert_eq!(runner.uuid, runner_uuid);
        assert!(
            runner.specs.contains(&spec_uuid),
            "Expected spec to be assigned to runner"
        );

        let runner: bencher_json::JsonRunner = self
            .read(Some(admin_key), &["runner", "view", "test-runner"])?
            .json()?;
        assert_eq!(runner.specs.len(), 1, "Expected one spec for runner");
        assert_eq!(
            runner.specs.first().copied(),
            Some(spec_uuid),
            "Expected spec UUID to match"
        );

        self.create_no_sandbox_runner(&readers.admin.key)?;

        // Rotate runner key
        // cargo run -- runner key --host http://localhost:6610 --key $ADMIN_BENCHER_API_KEY test-runner
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "runner",
            "key",
            HOST_ARG,
            host,
            KEY_ARG,
            admin_key,
            "test-runner",
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let new_key: bencher_json::JsonRunnerKey =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(new_key.uuid, runner_uuid);

        // Update runner name
        // cargo run -- runner update --host http://localhost:6610 --key $ADMIN_BENCHER_API_KEY --name "Updated Runner" test-runner
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "runner",
            "update",
            HOST_ARG,
            host,
            KEY_ARG,
            admin_key,
            "--name",
            "Updated Runner",
            "test-runner",
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let runner: bencher_json::JsonRunner =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(runner.name.as_ref(), "Updated Runner");

        // Update spec name
        // cargo run -- spec update --host http://localhost:6610 --key $ADMIN_BENCHER_API_KEY --name "Updated Spec" test-spec
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "spec",
            "update",
            HOST_ARG,
            host,
            KEY_ARG,
            admin_key,
            "--name",
            "Updated Spec",
            "test-spec",
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let spec: bencher_json::JsonSpec =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(spec.name.as_ref(), "Updated Spec");

        // Assign spec to testbed via testbed update
        // cargo run -- testbed update --host http://localhost:6610 --key $BENCHER_API_KEY --spec test-spec the-computer base
        let key = readers.user.key.as_ref();
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "testbed",
            "update",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            "--spec",
            "test-spec",
            PROJECT_SLUG,
            "base",
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let testbed: bencher_json::JsonTestbed =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert!(
            testbed.spec.is_some(),
            "Expected spec on testbed after assigning"
        );

        // Run with --spec-reset to clear the spec
        // cargo run -- run --host http://localhost:6610 --key $BENCHER_API_KEY --project the-computer --testbed base --spec-reset --quiet bencher mock
        let bencher_cmd = Command::cargo_bin(BENCHER_CMD)?
            .get_program()
            .to_string_lossy()
            .to_string();
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            PROJECT_ARG,
            PROJECT_SLUG,
            "--testbed",
            "base",
            "--spec-reset",
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonReport =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        let testbed: bencher_json::JsonTestbed = self
            .read(Some(key), &["testbed", "view", PROJECT_SLUG, "base"])?
            .json()?;
        assert!(
            testbed.spec.is_none(),
            "Expected spec to be cleared after --spec-reset"
        );

        Ok(())
    }

    /// The changepoint detector, end to end: 2 benchmarks step at the same version, and a
    /// changepoint model that takes 1 confirmation confirms a changepoint on each line at the
    /// first scan after the step. The project is a public one of its own, so no count that the
    /// rest of the seed checks moves.
    #[cfg(feature = "plus")]
    #[expect(
        clippy::panic_in_result_fn,
        clippy::too_many_lines,
        reason = "integration test exercises full changepoint workflow"
    )]
    fn changepoints_exec(&self, readers: &Readers) -> anyhow::Result<()> {
        /// The longest the detector may take to confirm both steps after the report returns.
        const WAIT: std::time::Duration = std::time::Duration::from_secs(30);
        const POLL: std::time::Duration = std::time::Duration::from_millis(100);

        let host = self.url.as_ref();
        let key = readers.user.key.as_ref();

        // cargo run -- project create --host http://localhost:6610 --key $BENCHER_API_KEY --name Changepoints --slug changepoints muriel-bagge
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "project",
            "create",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            "--name",
            "Changepoints",
            "--slug",
            CHANGEPOINT_PROJECT_SLUG,
            ORG_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let _json: bencher_json::JsonProject =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        // Each mock run with the same seed gives each benchmark the same value at each run, so each
        // line is flat until the step, and the step multiplies each value by 100.
        let mut hash = Hash::new();
        for _ in 0..2 {
            self.changepoint_run(key, &hash.next(), "1")?;
        }

        // cargo run -- threshold create --host http://localhost:6610 --key $BENCHER_API_KEY --branch master --testbed base --measure latency --test t_test --upper-boundary 0.99 --changepoint-test changepoint --changepoint-min-sample-size 2 --changepoint-max-sample-size 3 --changepoint-upper-boundary 0.5 --changepoint-significance 0.001 --changepoint-confirmations 1 changepoints
        // A window of 2 points is valid, but no step is ever found in it.
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "threshold",
            "create",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            BRANCH_ARG,
            BRANCH_SLUG,
            TESTBED_ARG,
            TESTBED_SLUG,
            MEASURE_ARG,
            "latency",
            "--test",
            "t_test",
            "--upper-boundary",
            "0.99",
            "--changepoint-test",
            "changepoint",
            "--changepoint-min-sample-size",
            "2",
            "--changepoint-max-sample-size",
            "3",
            "--changepoint-upper-boundary",
            "0.5",
            "--changepoint-significance",
            "0.001",
            "--changepoint-confirmations",
            "1",
            CHANGEPOINT_PROJECT_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let threshold: bencher_json::JsonThreshold =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();

        // Only the changepoint model stays, so the step raises no alert.
        // cargo run -- threshold update --host http://localhost:6610 --key $BENCHER_API_KEY --remove-model changepoints [threshold.uuid]
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "threshold",
            "update",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            "--remove-model",
            CHANGEPOINT_PROJECT_SLUG,
            &threshold.uuid.to_string(),
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let threshold: bencher_json::JsonThreshold =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert!(threshold.model.is_none(), "{threshold:?}");
        let changepoint_model = threshold
            .changepoint_model
            .as_ref()
            .expect("the threshold keeps its changepoint model");
        assert_eq!(
            changepoint_model.confirmations.map(u32::from),
            Some(1),
            "{threshold:?}"
        );

        let step = self.changepoint_run(key, &hash.next(), "3")?;
        let step_version = step
            .branch
            .head
            .version
            .expect("a report is on a version")
            .number;

        // The detector scans the lines after the report returns.
        let started = std::time::Instant::now();
        let changepoints = loop {
            let changepoints = self
                .changepoint_list(None, None)?
                .json::<bencher_json::JsonChangepoints>()?;
            anyhow::ensure!(
                changepoints.0.len() <= 2,
                "More than 2 changepoints: {changepoints:?}"
            );
            if changepoints.0.len() == 2 {
                break changepoints;
            }
            anyhow::ensure!(
                started.elapsed() < WAIT,
                "The detector confirmed {} of 2 changepoints in {WAIT:?}",
                changepoints.0.len()
            );
            std::thread::sleep(POLL);
        };
        println!(
            "The detector confirmed 2 changepoints in {:?}",
            started.elapsed()
        );
        let mut benchmarks = changepoints
            .0
            .iter()
            .map(|changepoint| changepoint.benchmark.name.as_ref())
            .collect::<Vec<_>>();
        benchmarks.sort_unstable();
        assert_eq!(benchmarks, ["bencher::mock_0", "bencher::mock_1"]);
        let dismissed_uuid = changepoints
            .0
            .iter()
            .find(|changepoint| changepoint.benchmark.name.as_ref() == "bencher::mock_0")
            .expect("a changepoint on bencher::mock_0")
            .uuid;

        let changepoints_with_key = self.changepoint_list(Some(key), None)?;
        let changepoint = self.read(
            Some(key),
            &[
                "changepoint",
                "view",
                CHANGEPOINT_PROJECT_SLUG,
                &dismissed_uuid.to_string(),
            ],
        )?;
        assert_eq!(
            changepoints_with_key
                .json::<bencher_json::JsonChangepoints>()?
                .0
                .len(),
            2
        );
        let changepoint: bencher_json::JsonChangepoint = changepoint.json()?;
        assert_eq!(changepoint.status, ChangepointStatus::Active);
        assert_eq!(
            changepoint
                .threshold
                .branch
                .head
                .version
                .as_ref()
                .map(|version| version.number),
            Some(step_version)
        );
        assert_eq!(changepoint.benchmark.name.as_ref(), "bencher::mock_0");
        assert!(
            changepoint.mean_after > changepoint.mean_before,
            "{changepoint:?}"
        );
        assert_eq!(
            changepoint.scans.as_ref().map(Vec::len),
            Some(1),
            "{changepoint:?}"
        );

        // cargo run -- changepoint update --host http://localhost:6610 --key $BENCHER_API_KEY --status dismissed changepoints [changepoint.uuid]
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "changepoint",
            "update",
            HOST_ARG,
            host,
            KEY_ARG,
            key,
            "--status",
            "dismissed",
            CHANGEPOINT_PROJECT_SLUG,
            &dismissed_uuid.to_string(),
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        let changepoint: bencher_json::JsonChangepoint =
            serde_json::from_slice(&assert.get_output().stdout).unwrap();
        assert_eq!(changepoint.status, ChangepointStatus::Dismissed);

        let active = [None, Some(key)].map(|key| self.changepoint_list(key, Some("active")));
        let dismissed = [None, Some(key)].map(|key| self.changepoint_list(key, Some("dismissed")));
        for active in active {
            let active = active?.json::<bencher_json::JsonChangepoints>()?;
            assert_eq!(active.0.len(), 1, "{active:?}");
            assert!(
                active
                    .0
                    .iter()
                    .all(|changepoint| changepoint.uuid != dismissed_uuid),
                "{active:?}"
            );
        }
        for dismissed in dismissed {
            let dismissed = dismissed?.json::<bencher_json::JsonChangepoints>()?;
            assert_eq!(dismissed.0.len(), 1, "{dismissed:?}");
            assert!(
                dismissed
                    .0
                    .iter()
                    .all(|changepoint| changepoint.uuid == dismissed_uuid),
                "{dismissed:?}"
            );
        }

        Ok(())
    }

    /// A mock report of 2 benchmarks on the changepoint project, with each value in a band of
    /// 10^`pow`.
    #[cfg(feature = "plus")]
    fn changepoint_run(
        &self,
        key: &str,
        hash: &str,
        pow: &str,
    ) -> anyhow::Result<bencher_json::JsonReport> {
        let bencher_cmd = Command::cargo_bin(BENCHER_CMD)?
            .get_program()
            .to_string_lossy()
            .to_string();
        // cargo run -- run --host http://localhost:6610 --key $BENCHER_API_KEY --project changepoints --branch master --hash [hash] --testbed base --format json --quiet bencher mock --seed 6 --count 2 --pow [pow]
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "run",
            HOST_ARG,
            self.url.as_ref(),
            KEY_ARG,
            key,
            PROJECT_ARG,
            CHANGEPOINT_PROJECT_SLUG,
            BRANCH_ARG,
            BRANCH_SLUG,
            HASH_ARG,
            hash,
            TESTBED_ARG,
            TESTBED_SLUG,
            "--format",
            "json",
            "--quiet",
            &bencher_cmd,
            "mock",
            "--seed",
            PERFECT_SEED,
            "--count",
            "2",
            "--pow",
            pow,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().success();
        Ok(serde_json::from_slice(&assert.get_output().stdout)?)
    }

    /// Read the changepoints of the changepoint project, as a reader with `key` or with none sees
    /// them, with `status` or the list's default.
    #[cfg(feature = "plus")]
    fn changepoint_list(&self, key: Option<&str>, status: Option<&str>) -> anyhow::Result<CliRead> {
        let list = ["changepoint", "list", CHANGEPOINT_PROJECT_SLUG];
        match status {
            Some(status) => self.read(key, &[&list[..], &["--status", status]].concat()),
            None => self.read(key, &list),
        }
    }

    #[cfg(feature = "plus")]
    fn server_stats(&self, readers: &Readers) -> anyhow::Result<()> {
        self.read(Some(readers.admin.key.as_ref()), &["server", "stats"])?
            .json::<bencher_json::JsonServerStats>()?;
        Ok(())
    }

    /// An unclaimed organization may have 255 metrics a day: a run that finds 250 is taken, and one
    /// that finds 255 is refused.
    #[cfg(feature = "plus")]
    #[expect(
        clippy::panic_in_result_fn,
        reason = "integration test exercises the limit of an unclaimed organization"
    )]
    fn unclaimed_limit(&self) -> anyhow::Result<()> {
        const UNCLAIMED_MAX: &str = "unclaimed-max";
        const MOCK: [&str; 3] = ["mock", "--seed", PERFECT_SEED];
        const FIFTY_BY_FIVE: [&str; 12] = [
            "--count",
            "50",
            "--measure",
            "one",
            "--measure",
            "two",
            "--measure",
            "three",
            "--measure",
            "four",
            "--measure",
            "five",
        ];

        let bencher_cmd = Command::cargo_bin(BENCHER_CMD)?
            .get_program()
            .to_string_lossy()
            .to_string();
        let run = |mock_args: &[&str]| -> anyhow::Result<Command> {
            let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
            cmd.args([
                "run",
                HOST_ARG,
                self.url.as_ref(),
                PROJECT_ARG,
                UNCLAIMED_MAX,
                "--format",
                "json",
                "--quiet",
                &bencher_cmd,
            ])
            .args(MOCK)
            .args(mock_args)
            .current_dir(CLI_DIR);
            Ok(cmd)
        };

        for (mock_args, metrics) in [(&FIFTY_BY_FIVE[..], 250), (&[], 5)] {
            let assert = run(mock_args)?.assert().success();
            let json: bencher_json::JsonReport =
                serde_json::from_slice(&assert.get_output().stdout)?;
            assert_eq!(json.project.slug.to_string(), UNCLAIMED_MAX);
            assert!(json.project.claimed.is_none(), "{json:?}");
            let lines: u32 = json.counts.results.iter().map(|counts| counts.lines).sum();
            assert_eq!(lines, metrics);
        }

        let assert = run(&[])?.assert().failure();
        let output = assert.get_output();
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Status: 429 Too Many Requests"),
            "{output:?}"
        );
        Ok(())
    }

    /// The admin cannot add SSO to an organization with no Enterprise plan on Bencher Cloud, or no
    /// valid license on Bencher Self-Hosted.
    #[cfg(feature = "plus")]
    #[expect(
        clippy::panic_in_result_fn,
        reason = "integration test exercises SSO without a plan"
    )]
    fn sso_needs_a_plan(&self, readers: &Readers) -> anyhow::Result<()> {
        // cargo run -- sso create --host http://localhost:6610 --key $ADMIN_BENCHER_API_KEY --domain nowhere.com muriel-bagge
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args([
            "sso",
            "create",
            HOST_ARG,
            self.url.as_ref(),
            KEY_ARG,
            readers.admin.key.as_ref(),
            "--domain",
            "nowhere.com",
            ORG_SLUG,
        ])
        .current_dir(CLI_DIR);
        let assert = cmd.assert().failure();
        let output = assert.get_output();
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Status: 402 Payment Required"),
            "{output:?}"
        );

        let ssos: bencher_json::JsonSsos = self
            .read(Some(readers.user.key.as_ref()), &["sso", "list", ORG_SLUG])?
            .json()?;
        assert_eq!(ssos.0.len(), 0);
        Ok(())
    }

    /// Start sign-ins for an address back to back until it is at its cap, which must be its
    /// cap for the minute, since that is the lowest: the start at the cap answers with the minute's
    /// wait, and only the starts before it email the address.
    ///
    /// On Fly.io, no other request may run beside this: each one logs a line, and `flyctl` gives only the
    /// newest 100, so they could push an email out of the log before it is counted.
    #[cfg(feature = "plus")]
    fn sign_in_email_caps(&self) -> anyhow::Result<()> {
        const EMAIL: &str = "courage@nowhere.com";
        /// More sign-ins than the default daily cap of an address allows.
        const ATTEMPTS: usize = 13;
        /// The longest wait the cap for the minute gives, in seconds: an email counts for the
        /// minute and at most a twelfth of a minute longer.
        const MINUTE_CAP_WAIT: u32 = 65;
        /// An address emailed after the start at the cap, so that its email shows that the log
        /// reaches past that start.
        const AFTER_THE_CAP: &str = "shirley@nowhere.com";
        let mark = self.api_log.mark()?;
        let mut sent = 0;
        let wait = loop {
            anyhow::ensure!(
                sent < ATTEMPTS,
                "{EMAIL} never reached its cap of sign-in emails in {ATTEMPTS} sign-ins"
            );
            let started = BrowserSession::start_sign_in(&self.url, EMAIL).map_err(|e| {
                anyhow::anyhow!(
                    "Sign-in {sent} for {EMAIL} was refused before the address reached its cap: \
                     {e}"
                )
            })?;
            match started.wait {
                Some(wait) => break wait,
                None => sent += 1,
            }
        };
        anyhow::ensure!(sent > 0, "{EMAIL} was at a cap before any email");
        anyhow::ensure!(
            (1..=MINUTE_CAP_WAIT).contains(&wait),
            "{EMAIL} reached a cap other than the minute's after {sent} emails: it waits {wait} \
             seconds"
        );
        let after = BrowserSession::start_sign_in(&self.url, AFTER_THE_CAP)?;
        anyhow::ensure!(after.wait.is_none(), "{AFTER_THE_CAP} was at its cap");
        self.api_log
            .check_sign_in_emails(&mark, EMAIL, sent, AFTER_THE_CAP)
    }
}

struct Hash {
    count: u8,
}

impl Hash {
    fn new() -> Self {
        Self { count: 0 }
    }

    fn next(&mut self) -> String {
        let mock_hash = self
            .count
            .to_string()
            .repeat(if self.count > 9 { 20 } else { 40 });
        self.count += 1;
        mock_hash
    }
}
