use std::{
    collections::BTreeSet,
    env, fs,
    fs::File,
    net::TcpStream,
    path::{Path, PathBuf},
    process::{self, Child, Command},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use assert_cmd::{assert::OutputAssertExt as _, cargo::CommandCargoExt as _};
use bencher_json::{
    BENCHER_API_PORT, BmfVersion, DEV_BENCHER_API_URL, JsonApiVersion, JsonProject, JsonReport,
    JsonReportIterationCounts, LOCALHOST_BENCHER_API_URL, PROD_BENCHER_API_URL,
    TEST_BENCHER_API_URL, Url, UserKey, project::report::ParseOutcome,
};
#[cfg(feature = "plus")]
use bencher_json::{
    DEV_BENCHER_REGISTRY_URL, LOCALHOST_BENCHER_REGISTRY_URL, PROD_BENCHER_REGISTRY_URL,
    TEST_BENCHER_REGISTRY_URL,
};

use crate::{
    API_VERSION,
    parser::{TaskExamples, TaskSeedTest, TaskSmokeTest, TaskTestEnvironment},
    task::{
        build_cli, cargo,
        session::Readers,
        test::{
            examples::Examples,
            seed_test::{
                BENCHER_CMD, BRANCH_ARG, BRANCH_SLUG, CLI_DIR, HOST_ARG, KEY_ARG, ORG_SLUG,
                PROJECT_ARG, SeedTest, TESTBED_ARG, TESTBED_SLUG,
            },
        },
    },
};
#[cfg(feature = "plus")]
use crate::{
    parser::TaskOci,
    task::{
        join,
        plus::{oci::Oci, runner},
    },
};

const API_DIR: &str = "./services/api";
const SMOKE_PROJECT_NAME: &str = "The Smoke Test";
const SMOKE_PROJECT_SLUG: &str = "the-smoke-test";

#[derive(Debug)]
pub struct SmokeTest {
    pub environment: Environment,
    #[cfg(feature = "plus")]
    pub docker_push: bool,
    #[cfg(feature = "plus")]
    pub skip_build: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    Ci,
    Localhost,
    Dev,
    Test,
    Prod,
}

impl TryFrom<TaskSmokeTest> for SmokeTest {
    type Error = anyhow::Error;

    fn try_from(test: TaskSmokeTest) -> Result<Self, Self::Error> {
        let TaskSmokeTest {
            environment,
            #[cfg(feature = "plus")]
            docker_push,
            #[cfg(feature = "plus")]
            skip_build,
        } = test;
        let environment = environment.unwrap_or_default().into();
        #[cfg(feature = "plus")]
        anyhow::ensure!(
            !docker_push || environment == Environment::Ci,
            "`--docker-push` runs with `ci` only"
        );
        #[cfg(feature = "plus")]
        anyhow::ensure!(
            !skip_build || environment == Environment::Dev,
            "`--skip-build` runs with `dev` only"
        );
        Ok(Self {
            environment,
            #[cfg(feature = "plus")]
            docker_push,
            #[cfg(feature = "plus")]
            skip_build,
        })
    }
}

impl From<TaskTestEnvironment> for Environment {
    fn from(environment: TaskTestEnvironment) -> Self {
        match environment {
            TaskTestEnvironment::Ci => Self::Ci,
            TaskTestEnvironment::Localhost => Self::Localhost,
            TaskTestEnvironment::Dev => Self::Dev,
            TaskTestEnvironment::Test => Self::Test,
            TaskTestEnvironment::Prod => Self::Prod,
        }
    }
}

impl SmokeTest {
    pub fn exec(&self) -> anyhow::Result<()> {
        match self.environment {
            Environment::Ci | Environment::Localhost => self.exec_local(),
            #[cfg(feature = "plus")]
            Environment::Dev => self.exec_dev(),
            #[cfg(not(feature = "plus"))]
            Environment::Dev => {
                anyhow::bail!("The smoke test of dev needs the `plus` feature")
            },
            Environment::Test | Environment::Prod => {
                build_cli()?;
                test_api_version(&self.environment.as_url())
            },
        }
    }

    /// Every test, against an API of its own.
    fn exec_local(&self) -> anyhow::Result<()> {
        let api_url = self.environment.as_url();
        #[cfg(feature = "plus")]
        self.build_local()?;
        #[cfg(not(feature = "plus"))]
        {
            build_cli()?;
            build_api()?;
        }

        let (api_log, file) = ApiLog::create()?;
        let _api = Api::run(file)?;
        test_api_version(&api_url)?;

        // Every step signs in through one log: the file the local API writes.
        let seed_test = SeedTest::try_from(TaskSeedTest {
            url: Some(api_url.clone()),
            api_log: Some(api_log.path().to_path_buf()),
            ..Default::default()
        })?;
        #[cfg(feature = "plus")]
        if self.docker_push {
            let readers = seed_test.exec_runner_setup()?;
            return runner::RunnerTest::docker_push(api_url, &readers).test();
        }

        // The seed's readers sign in once, so no address gets more sign-in emails than its cap.
        let readers = seed_test.exec()?;
        #[cfg(feature = "plus")]
        {
            self.conformance(&readers)?.exec()?;
            // Run runner smoke test (requires Docker + KVM for the runner daemon)
            if self.environment == Environment::Ci {
                runner::RunnerTest::new(api_url.clone(), &readers).test()?;
            }
        }
        if self.environment == Environment::Localhost {
            let examples = Examples::try_from(TaskExamples {
                url: Some(api_url),
                key: Some(readers.user.key.clone()),
                ..Default::default()
            })?;
            examples.exec()?;
        }
        bmf_versions(&seed_test, &readers)
    }

    /// Build each program once, before the first request.
    #[cfg(feature = "plus")]
    fn build_local(&self) -> anyhow::Result<()> {
        let runner = self.environment == Environment::Ci;
        build_cli()?;
        if runner {
            runner::build()?;
        }

        // Neither the conformance tests nor the images wait for Cargo.
        let api_url = self.environment.as_url();
        thread::scope(|scope| {
            let conformance = (!self.docker_push)
                .then(|| scope.spawn(|| Oci::try_from(TaskOci::default())?.build()));
            let images = runner.then(|| scope.spawn(|| runner::build_images(&api_url)));
            build_api()?;
            for build in [conformance, images].into_iter().flatten() {
                join(build)?;
            }
            Ok(())
        })
    }

    /// Only what a deployed server can fail after [`Environment::Ci`] passed on a local one.
    #[cfg(feature = "plus")]
    fn exec_dev(&self) -> anyhow::Result<()> {
        let api_url = self.environment.as_url();
        if !self.skip_build {
            build_cli()?;
            runner::build()?;
            Oci::try_from(TaskOci::default())?.build()?;
        }
        test_api_version(&api_url)?;

        // Dev writes its emails to its Fly.io logs.
        let seed_test = SeedTest::try_from(TaskSeedTest {
            url: Some(api_url.clone()),
            is_bencher_cloud: true,
            ..Default::default()
        })?;
        let readers = thread::scope(|scope| {
            // The images send the API nothing, so they build while its sign-in emails are counted.
            let images = scope.spawn(|| runner::build_images(&api_url));
            let readers = seed_test.exec_cloud_sign_in()?;
            join(images)?;
            anyhow::Ok(readers)
        })?;

        thread::scope(|scope| {
            let conformance = scope.spawn(|| self.conformance(&readers)?.exec());
            let tests = seed_test
                .exec_deployed(&readers)
                .and_then(|()| runner::RunnerTest::deployed(api_url.clone(), &readers).test());
            // The conformance tests print what failed, the others only return it.
            let conformance = join(conformance);
            tests.and(conformance)
        })
    }

    /// The OCI conformance tests, as the admin with his key
    #[cfg(feature = "plus")]
    fn conformance(&self, readers: &Readers) -> anyhow::Result<Oci> {
        Oci::try_from(TaskOci {
            url: Some(self.environment.as_registry_url()),
            password: Some(readers.admin.key.clone()),
            ..Default::default()
        })
    }
}

impl Environment {
    fn as_url(self) -> Url {
        match self {
            Self::Ci | Self::Localhost => LOCALHOST_BENCHER_API_URL.clone(),
            Self::Dev => DEV_BENCHER_API_URL.clone(),
            Self::Test => TEST_BENCHER_API_URL.clone(),
            Self::Prod => PROD_BENCHER_API_URL.clone(),
        }
        .into()
    }

    #[cfg(feature = "plus")]
    fn as_registry_url(self) -> Url {
        match self {
            Self::Ci | Self::Localhost => LOCALHOST_BENCHER_REGISTRY_URL.clone(),
            Self::Dev => DEV_BENCHER_REGISTRY_URL.clone(),
            Self::Test => TEST_BENCHER_REGISTRY_URL.clone(),
            Self::Prod => PROD_BENCHER_REGISTRY_URL.clone(),
        }
        .into()
    }
}

/// The log of the API this test runs, where a server that sends no email writes each sign-in
/// email, shown with the test's own output once the test ends, however it ends.
struct ApiLog(PathBuf);

impl ApiLog {
    /// A new file of this run's own, never one already there, nor anything a link points to.
    fn create() -> anyhow::Result<(Self, File)> {
        let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = env::temp_dir().join(format!(
            "bencher_smoke_test_api_{}_{started}.log",
            process::id()
        ));
        let file = File::options().write(true).create_new(true).open(&path)?;
        Ok((Self(path), file))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ApiLog {
    fn drop(&mut self) {
        if let Ok(log) = fs::read_to_string(&self.0) {
            println!("==== API log ({}) ====\n{log}", self.0.display());
        }
        if let Err(error) = fs::remove_file(&self.0) {
            eprintln!("Failed to remove {}: {error}", self.0.display());
        }
    }
}

/// The API this test runs, killed once the test ends, however it ends.
struct Api(Child);

impl Api {
    fn run(log: File) -> anyhow::Result<Self> {
        let mut api = Self(
            Command::new("cargo")
                .args(["run"])
                .current_dir(API_DIR)
                .stdout(log.try_clone()?)
                .stderr(log)
                .spawn()?,
        );

        println!("Waiting for API server to start...");
        while TcpStream::connect(("localhost", BENCHER_API_PORT)).is_err() {
            if let Some(status) = api.0.try_wait()? {
                anyhow::bail!(
                    "API server process exited before it started listening. Exit status: {status}"
                );
            }
            thread::sleep(Duration::from_millis(100));
        }

        Ok(api)
    }
}

impl Drop for Api {
    fn drop(&mut self) {
        let _kill = self.0.kill();
        let _wait = self.0.wait();
    }
}

fn build_api() -> anyhow::Result<()> {
    println!("Building API server...");
    cargo(Command::new("cargo").arg("build").current_dir(API_DIR))
}

fn test_api_version(api_url: &Url) -> anyhow::Result<()> {
    println!("Testing API deploy is version {API_VERSION} at {api_url}");

    let output = Command::cargo_bin(BENCHER_CMD)?
        .args(["server", "version", HOST_ARG, api_url.as_ref()])
        .current_dir(CLI_DIR)
        .output()?;

    eprintln!("{}", String::from_utf8_lossy(&output.stderr));
    println!("{}", String::from_utf8_lossy(&output.stdout));
    output.status.success().then_some(()).ok_or_else(|| {
        anyhow::anyhow!(
            "Failed to get server version. Exit code: {:?}",
            output.status.code()
        )
    })?;

    let api_version =
        serde_json::from_str::<JsonApiVersion>(std::str::from_utf8(&output.stdout)?)?.version;
    if api_version != API_VERSION {
        return Err(anyhow::anyhow!(
            "API version {api_version} does not match current version {API_VERSION}"
        ));
    }

    Ok(())
}

// A project made at BMF version 1, which a server admin moves down to version 0 for the
// version 0 run, and its editor moves back up for the version 1 runs.
fn bmf_versions(seed_test: &SeedTest, readers: &Readers) -> anyhow::Result<()> {
    create_smoke_project(seed_test, readers)?;
    update_bmf_version(seed_test, &readers.admin.key, BmfVersion::V0)?;
    send_mock_v0_report(seed_test, readers)?;
    update_bmf_version(seed_test, &readers.user.key, BmfVersion::V1)?;
    send_bmf_v1_report(seed_test, readers)?;
    send_mock_v1_report(seed_test, readers)
}

fn create_smoke_project(seed_test: &SeedTest, readers: &Readers) -> anyhow::Result<()> {
    let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
    cmd.args([
        "project",
        "create",
        HOST_ARG,
        seed_test.url.as_ref(),
        KEY_ARG,
        readers.user.key.as_ref(),
        "--name",
        SMOKE_PROJECT_NAME,
        "--slug",
        SMOKE_PROJECT_SLUG,
        ORG_SLUG,
    ])
    .current_dir(CLI_DIR);
    let assert = cmd.assert().success();
    let project: JsonProject = serde_json::from_slice(&assert.get_output().stdout)?;
    anyhow::ensure!(
        project.bmf_version == BmfVersion::V1,
        "Project {SMOKE_PROJECT_SLUG} was created at BMF version {}, not 1",
        project.bmf_version
    );
    Ok(())
}

fn update_bmf_version(
    seed_test: &SeedTest,
    key: &UserKey,
    bmf_version: BmfVersion,
) -> anyhow::Result<()> {
    let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
    cmd.args([
        "project",
        "update",
        HOST_ARG,
        seed_test.url.as_ref(),
        KEY_ARG,
        key.as_ref(),
        "--bmf-version",
        &bmf_version.to_string(),
        SMOKE_PROJECT_SLUG,
    ])
    .current_dir(CLI_DIR);
    let assert = cmd.assert().success();
    let project: JsonProject = serde_json::from_slice(&assert.get_output().stdout)?;
    anyhow::ensure!(
        project.bmf_version == bmf_version,
        "Project {SMOKE_PROJECT_SLUG} is on BMF version {} after moving it to {bmf_version}",
        project.bmf_version
    );
    Ok(())
}

// `bencher mock --bmf-version 0` writes the metric triple for each benchmark's `latency`.
fn send_mock_v0_report(seed_test: &SeedTest, readers: &Readers) -> anyhow::Result<()> {
    let report = send_mock_report(seed_test, readers, &["--bmf-version", "0"])?;
    anyhow::ensure!(
        report.bmf_version == Some(BmfVersion::V0)
            && report.parse_outcome == Some(ParseOutcome::Parsed)
            && report.warnings.is_none(),
        "Mock report on {SMOKE_PROJECT_SLUG} was read at BMF version {:?} with parse outcome {:?} and warnings {:?}",
        report.bmf_version,
        report.parse_outcome,
        report.warnings
    );
    let metrics = metric_names(&report);
    let mock_metrics = (0..5)
        .flat_map(|c| {
            ["value", "lower_value", "upper_value"]
                .map(|metric| format!("bencher::mock_{c} {{}} latency {metric}"))
        })
        .collect::<BTreeSet<_>>();
    anyhow::ensure!(
        metrics == mock_metrics,
        "Mock report on {SMOKE_PROJECT_SLUG} holds {metrics:#?}, not {mock_metrics:#?}"
    );
    Ok(())
}

fn send_bmf_v1_report(seed_test: &SeedTest, readers: &Readers) -> anyhow::Result<()> {
    let mut cmd = assert_cmd::Command::cargo_bin(BENCHER_CMD)?;
    cmd.args([
        "run",
        HOST_ARG,
        seed_test.url.as_ref(),
        KEY_ARG,
        readers.user.key.as_ref(),
        PROJECT_ARG,
        SMOKE_PROJECT_SLUG,
        BRANCH_ARG,
        BRANCH_SLUG,
        TESTBED_ARG,
        TESTBED_SLUG,
        "--adapter",
        "json",
        "--format",
        "json",
        "--quiet",
    ])
    .current_dir(CLI_DIR)
    .write_stdin(BMF_V1_REPORT);
    let assert = cmd.assert().success();
    let report: JsonReport = serde_json::from_slice(&assert.get_output().stdout)?;
    anyhow::ensure!(
        report.bmf_version == Some(BmfVersion::V1),
        "Report on {SMOKE_PROJECT_SLUG} was read at BMF version {:?}, not 1",
        report.bmf_version
    );
    anyhow::ensure!(
        report.parse_outcome == Some(ParseOutcome::Parsed),
        "Report on {SMOKE_PROJECT_SLUG} has parse outcome {:?}, not parsed",
        report.parse_outcome
    );
    anyhow::ensure!(
        report.warnings.is_none(),
        "Report on {SMOKE_PROJECT_SLUG} has warnings {:?}",
        report.warnings
    );
    let metrics = report
        .results
        .iter()
        .flatten()
        .flatten()
        .flat_map(|result| {
            result.measures.iter().flat_map(move |measure| {
                measure.metrics.iter().map(move |metric| {
                    format!(
                        "{} {} {} {} {}",
                        result.benchmark.name,
                        result.variant.parameters,
                        measure.measure.slug,
                        metric.name,
                        metric.value
                    )
                })
            })
        })
        .collect::<BTreeSet<_>>();
    let payload_metrics = BTreeSet::from(BMF_V1_METRICS.map(String::from));
    anyhow::ensure!(
        metrics == payload_metrics,
        "Report on {SMOKE_PROJECT_SLUG} holds {metrics:#?}, not the payload's {payload_metrics:#?}"
    );
    let payload_counts = vec![JsonReportIterationCounts {
        benchmarks: 4,
        measures: 1,
        lines: 12,
    }];
    anyhow::ensure!(
        report.counts.results == payload_counts,
        "Report on {SMOKE_PROJECT_SLUG} counts {:?}, not the payload's {payload_counts:?}",
        report.counts.results
    );
    Ok(())
}

// `bencher mock` writes BMF version 1 by default: one `value` for each benchmark's `latency`.
fn send_mock_v1_report(seed_test: &SeedTest, readers: &Readers) -> anyhow::Result<()> {
    let report = send_mock_report(seed_test, readers, &[])?;
    anyhow::ensure!(
        report.bmf_version == Some(BmfVersion::V1)
            && report.parse_outcome == Some(ParseOutcome::Parsed)
            && report.warnings.is_none(),
        "Mock report on {SMOKE_PROJECT_SLUG} was read at BMF version {:?} with parse outcome {:?} and warnings {:?}",
        report.bmf_version,
        report.parse_outcome,
        report.warnings
    );
    let metrics = metric_names(&report);
    let mock_metrics = (0..5)
        .map(|c| format!("bencher::mock_{c} {{}} latency value"))
        .collect::<BTreeSet<_>>();
    anyhow::ensure!(
        metrics == mock_metrics,
        "Mock report on {SMOKE_PROJECT_SLUG} holds {metrics:#?}, not {mock_metrics:#?}"
    );
    Ok(())
}

fn send_mock_report(
    seed_test: &SeedTest,
    readers: &Readers,
    mock_args: &[&str],
) -> anyhow::Result<JsonReport> {
    let bencher_cmd = assert_cmd::Command::cargo_bin(BENCHER_CMD)?
        .get_program()
        .to_string_lossy()
        .to_string();
    let mut cmd = assert_cmd::Command::cargo_bin(BENCHER_CMD)?;
    cmd.args([
        "run",
        HOST_ARG,
        seed_test.url.as_ref(),
        KEY_ARG,
        readers.user.key.as_ref(),
        PROJECT_ARG,
        SMOKE_PROJECT_SLUG,
        BRANCH_ARG,
        BRANCH_SLUG,
        TESTBED_ARG,
        TESTBED_SLUG,
        "--format",
        "json",
        "--quiet",
        &bencher_cmd,
        "mock",
    ])
    .args(mock_args)
    .current_dir(CLI_DIR);
    let assert = cmd.assert().success();
    Ok(serde_json::from_slice(&assert.get_output().stdout)?)
}

fn metric_names(report: &JsonReport) -> BTreeSet<String> {
    report
        .results
        .iter()
        .flatten()
        .flatten()
        .flat_map(|result| {
            result.measures.iter().flat_map(move |measure| {
                measure.metrics.iter().map(move |metric| {
                    format!(
                        "{} {} {} {}",
                        result.benchmark.name,
                        result.variant.parameters,
                        measure.measure.slug,
                        metric.name
                    )
                })
            })
        })
        .collect()
}

const BMF_V1_REPORT: &str = r#"{
    "bmf_v1::hash": [
        {
            "measures": {
                "latency": { "mean": 41.5, "median": 40.0, "std_dev": 2.25 }
            }
        }
    ],
    "bmf_v1::search": [
        {
            "parameters": { "hit": true },
            "measures": {
                "latency": { "mean": 96.5, "median": 95.0, "std_dev": 4.25 }
            }
        }
    ],
    "bmf_v1::sort": [
        {
            "parameters": { "length": 1024, "order": "random" },
            "measures": {
                "latency": { "mean": 3125.5, "median": 3050.0, "std_dev": 112.75 }
            }
        },
        {
            "parameters": { "length": 1024, "order": "sorted" },
            "measures": {
                "latency": { "mean": 812.25, "median": 800.0, "std_dev": 18.5 }
            }
        }
    ]
}"#;

const BMF_V1_METRICS: [&str; 12] = [
    "bmf_v1::hash {} latency mean 41.5",
    "bmf_v1::hash {} latency median 40",
    "bmf_v1::hash {} latency std_dev 2.25",
    r#"bmf_v1::search {"hit":true} latency mean 96.5"#,
    r#"bmf_v1::search {"hit":true} latency median 95"#,
    r#"bmf_v1::search {"hit":true} latency std_dev 4.25"#,
    r#"bmf_v1::sort {"length":1024,"order":"random"} latency mean 3125.5"#,
    r#"bmf_v1::sort {"length":1024,"order":"random"} latency median 3050"#,
    r#"bmf_v1::sort {"length":1024,"order":"random"} latency std_dev 112.75"#,
    r#"bmf_v1::sort {"length":1024,"order":"sorted"} latency mean 812.25"#,
    r#"bmf_v1::sort {"length":1024,"order":"sorted"} latency median 800"#,
    r#"bmf_v1::sort {"length":1024,"order":"sorted"} latency std_dev 18.5"#,
];

#[cfg(all(test, feature = "plus"))]
mod tests {
    use super::*;

    fn smoke_test(
        environment: TaskTestEnvironment,
        docker_push: bool,
        skip_build: bool,
    ) -> anyhow::Result<SmokeTest> {
        SmokeTest::try_from(TaskSmokeTest {
            environment: Some(environment),
            docker_push,
            skip_build,
        })
    }

    #[test]
    fn only_ci_runs_the_docker_push_tests_alone() {
        smoke_test(TaskTestEnvironment::Ci, true, false).unwrap();
        for environment in [
            TaskTestEnvironment::Localhost,
            TaskTestEnvironment::Dev,
            TaskTestEnvironment::Test,
            TaskTestEnvironment::Prod,
        ] {
            smoke_test(environment, true, false).unwrap_err();
        }
    }

    #[test]
    fn only_dev_skips_the_build() {
        smoke_test(TaskTestEnvironment::Dev, false, true).unwrap();
        for environment in [
            TaskTestEnvironment::Ci,
            TaskTestEnvironment::Localhost,
            TaskTestEnvironment::Test,
            TaskTestEnvironment::Prod,
        ] {
            smoke_test(environment, false, true).unwrap_err();
        }
    }
}
