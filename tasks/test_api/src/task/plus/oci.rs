use std::env;
use std::ffi::OsStr;
use std::fs;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use bencher_json::{Url, UserKey};

use super::create_user_key;
use crate::parser::TaskOci;
use crate::task::session::ApiLog;
use crate::task::test::seed_test::{ADMIN_EMAIL, ADMIN_SLUG};
use crate::task::unwrap_url;

const SPEC_URL: &str = "https://github.com/opencontainers/distribution-spec.git";
/// The commit of `v1.1.1`, by its hash, since a tag can move.
const SPEC_COMMIT: &str = "a139cc423184af6078077b9b7ee336eddbd03f8f";

/// What `go` reads to build: where to find its tools and its caches, and its settings.
const GO_VARIABLES: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    // The same on Windows
    "LOCALAPPDATA",
    "USERPROFILE",
    "TEMP",
    "TMP",
    SYSTEM_ROOT,
    // Those of `go` itself
    "GOCACHE",
    "GOFLAGS",
    "GOMODCACHE",
    "GOPATH",
    "GOPROXY",
    "GOROOT",
    "GOTOOLCHAIN",
];

/// What the suite reads beside its own `OCI_*` variables.
const SUITE_VARIABLES: &[&str] = &[SYSTEM_ROOT];

/// Without it, a program on Windows can fail to open a socket.
const SYSTEM_ROOT: &str = "SystemRoot";

#[derive(Debug)]
pub struct Oci {
    url: Url,
    namespace: String,
    crossmount_namespace: String,
    pull_only: bool,
    skip_build: bool,
    debug: bool,
    output_dir: PathBuf,
    spec_dir: PathBuf,
    username: String,
    password: Option<UserKey>,
    api_log: Option<PathBuf>,
}

impl TryFrom<TaskOci> for Oci {
    type Error = anyhow::Error;

    fn try_from(task: TaskOci) -> Result<Self, Self::Error> {
        let TaskOci {
            url,
            namespace,
            crossmount_namespace,
            pull_only,
            skip_build,
            debug,
            output_dir,
            spec_dir,
            username,
            password,
            api_log,
        } = task;

        let url = unwrap_url(url);
        let namespace = namespace.unwrap_or_else(|| "namespace".to_owned());
        let crossmount_namespace =
            crossmount_namespace.unwrap_or_else(|| "crossmount-namespace".to_owned());

        // Convert relative paths to absolute paths
        let cwd = env::current_dir()?;
        let output_dir_str = output_dir.unwrap_or_else(|| "./oci-conformance-results".to_owned());
        let output_dir = if Path::new(&output_dir_str).is_absolute() {
            PathBuf::from(&output_dir_str)
        } else {
            cwd.join(&output_dir_str)
        };
        let spec_dir_str = spec_dir.unwrap_or_else(|| "./distribution-spec".to_owned());
        let spec_dir = if Path::new(&spec_dir_str).is_absolute() {
            PathBuf::from(&spec_dir_str)
        } else {
            cwd.join(&spec_dir_str)
        };

        // In order to run pull tests, we need to be an admin
        let username = username.unwrap_or_else(|| ADMIN_EMAIL.to_owned());

        Ok(Self {
            url,
            namespace,
            crossmount_namespace,
            pull_only,
            skip_build,
            debug,
            output_dir,
            spec_dir,
            username,
            password,
            api_log,
        })
    }
}

impl Oci {
    pub fn exec(&self) -> anyhow::Result<()> {
        println!("=== OCI Conformance Test Runner ===");
        println!("API URL: {}", self.url);
        println!("Namespace: {}", self.namespace);
        println!("Crossmount Namespace: {}", self.crossmount_namespace);
        println!("Username: {}", self.username);
        println!();

        // Check if API is running
        self.check_api_connectivity()?;

        let password = if let Some(password) = &self.password {
            password.clone()
        } else {
            create_user_key(
                &self.url,
                ADMIN_EMAIL,
                &ApiLog::new(&self.url, self.api_log.clone())?,
                ADMIN_SLUG,
                "oci-conformance",
            )?
        };

        self.build()?;

        // Create output directory
        fs::create_dir_all(&self.output_dir)?;

        // Run the tests
        let result = self.run_conformance_tests(&password);

        // Copy results
        self.copy_results()?;

        println!();
        println!("=== Test Complete ===");
        println!("Results saved to: {}", self.output_dir.display());

        let report_path = self.output_dir.join("report.html");
        if report_path.exists() {
            println!("Open {} to view the detailed report", report_path.display());
        }

        result
    }

    /// Fetch and build the conformance tests, if needed.
    pub fn build(&self) -> anyhow::Result<()> {
        self.ensure_spec_fetched()?;
        check_commit(&self.spec_dir, SPEC_COMMIT)?;
        self.build_conformance_tests()
    }

    fn check_api_connectivity(&self) -> anyhow::Result<()> {
        println!("Checking API connectivity...");

        // Parse host and port from URL
        let is_https = self.url.as_ref().starts_with("https://");
        let url = self
            .url
            .as_ref()
            .trim_start_matches("http://")
            .trim_start_matches("https://");
        let host = url.split('/').next().unwrap_or("localhost");
        let addr = if host.contains(':') {
            host.to_owned()
        } else {
            let default_port = if is_https { 443 } else { 80 };
            format!("{host}:{default_port}")
        };

        // Try to connect with retries
        for i in 1..=5 {
            if TcpStream::connect(&addr).is_ok() {
                println!("API is running!");
                return Ok(());
            }
            if i < 5 {
                println!("Waiting for API server... ({i}/5)");
                thread::sleep(Duration::from_secs(1));
            }
        }

        anyhow::bail!(
            "Cannot connect to API at {}\n\
             Please start the Bencher API server first:\n  \
             cargo run -p bencher_api --features plus",
            self.url
        )
    }

    fn ensure_spec_fetched(&self) -> anyhow::Result<()> {
        if self.spec_dir.join("conformance/go.mod").exists() {
            println!(
                "distribution-spec already fetched at {}",
                self.spec_dir.display()
            );
            return Ok(());
        }

        // Remove if exists but incomplete
        if self.spec_dir.exists() {
            fs::remove_dir_all(&self.spec_dir)?;
        }

        println!();
        println!("Fetching OCI distribution-spec repository...");

        fs::create_dir_all(&self.spec_dir)?;
        for args in [
            ["init", "--quiet"].as_slice(),
            &["fetch", "--quiet", "--depth", "1", SPEC_URL, SPEC_COMMIT],
            &["checkout", "--quiet", "FETCH_HEAD"],
        ] {
            git(&self.spec_dir, args)?;
        }
        Ok(())
    }

    fn conformance_binary_path(&self) -> PathBuf {
        let conformance_dir = self.spec_dir.join("conformance");
        let binary_name = format!("conformance.test{}", env::consts::EXE_SUFFIX);
        conformance_dir.join(binary_name)
    }

    fn build_conformance_tests(&self) -> anyhow::Result<()> {
        let conformance_binary = self.conformance_binary_path();

        if conformance_binary.exists() && self.skip_build {
            println!("Skipping build (--skip-build specified)");
            return Ok(());
        }

        if conformance_binary.exists() {
            println!("Conformance binary already exists");
            return Ok(());
        }

        println!();
        println!("Building conformance tests...");

        let status = self.go_build().status().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!(
                    "Go is not installed or not in PATH.\n\
                     Please install Go 1.17+ to build and run conformance tests.\n\
                     See: https://go.dev/doc/install"
                )
            } else {
                anyhow::anyhow!("Failed to execute go command: {e}")
            }
        })?;

        if !status.success() {
            anyhow::bail!(
                "Failed to build conformance tests.\n\
                 Make sure Go 1.17+ is installed."
            );
        }

        Ok(())
    }

    fn go_build(&self) -> Command {
        let mut command = isolated("go", GO_VARIABLES);
        command
            .args(["test", "-c"])
            .current_dir(self.spec_dir.join("conformance"));
        command
    }

    fn run_conformance_tests(&self, password: &UserKey) -> anyhow::Result<()> {
        let conformance_dir = self.spec_dir.join("conformance");
        let conformance_binary = self.conformance_binary_path();

        if !conformance_binary.exists() {
            anyhow::bail!(
                "Conformance test binary not found at {}\n\
                 Try running without --skip-build option",
                conformance_binary.display()
            );
        }

        println!();
        println!("Running conformance tests...");
        println!("Test categories enabled:");
        println!("  - Pull: 1");
        if self.pull_only {
            println!("  - Push: 0");
            println!("  - Content Discovery: 0");
            println!("  - Content Management: 0");
        } else {
            println!("  - Push: 1");
            println!("  - Content Discovery: 1");
            println!("  - Content Management: 1");
        }
        println!();

        let output_file = self.output_dir.join("test-output.log");

        let mut cmd = isolated(&conformance_binary, SUITE_VARIABLES);
        cmd.args(["-test.v"])
            .current_dir(&conformance_dir)
            .env("OCI_ROOT_URL", self.url.as_ref())
            .env("OCI_NAMESPACE", &self.namespace)
            .env("OCI_CROSSMOUNT_NAMESPACE", &self.crossmount_namespace)
            .env("OCI_DEBUG", if self.debug { "1" } else { "0" })
            .env("OCI_REPORT_DIR", &self.output_dir)
            .env("OCI_USERNAME", &self.username)
            .env("OCI_PASSWORD", password.as_ref())
            .env("OCI_AUTOMATIC_CROSSMOUNT", "0");

        if self.pull_only {
            cmd.env("OCI_TEST_PULL", "1")
                .env("OCI_TEST_PUSH", "0")
                .env("OCI_TEST_CONTENT_DISCOVERY", "0")
                .env("OCI_TEST_CONTENT_MANAGEMENT", "0");
        } else {
            cmd.env("OCI_TEST_PULL", "1")
                .env("OCI_TEST_PUSH", "1")
                .env("OCI_TEST_CONTENT_DISCOVERY", "1")
                .env("OCI_TEST_CONTENT_MANAGEMENT", "1");
        }

        // Capture output to file while also displaying it
        let output = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).output()?;

        // Write output to file
        let combined_output = format!(
            "STDOUT:\n{}\n\nSTDERR:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        fs::write(&output_file, &combined_output)?;

        // Print output
        print!("{}", String::from_utf8_lossy(&output.stdout));
        eprint!("{}", String::from_utf8_lossy(&output.stderr));

        if output.status.success() {
            Ok(())
        } else {
            anyhow::bail!(
                "Conformance tests failed with exit code: {:?}",
                output.status.code()
            )
        }
    }

    fn copy_results(&self) -> anyhow::Result<()> {
        let conformance_dir = self.spec_dir.join("conformance");

        // Copy report.html if it exists
        let report_src = conformance_dir.join("report.html");
        if report_src.exists() {
            let report_dst = self.output_dir.join("report.html");
            fs::copy(&report_src, &report_dst)?;
        }

        // Copy junit.xml if it exists
        let junit_src = conformance_dir.join("junit.xml");
        if junit_src.exists() {
            let junit_dst = self.output_dir.join("junit.xml");
            fs::copy(&junit_src, &junit_dst)?;
        }

        Ok(())
    }
}

/// Run `git` in the repository at `dir`, and return what it prints.
fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        // Never a repository around `dir`
        .env("GIT_DIR", ".git")
        .stderr(Stdio::inherit())
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        output.status
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn check_commit(dir: &Path, commit: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        git(dir, &["rev-parse", "HEAD"]).is_ok_and(|head| head == commit),
        "{} is not at the commit {commit}: remove it, and the next run fetches that one",
        dir.display(),
    );
    Ok(())
}

/// A command that runs code of others, so it gets none of this process's variables but `names`.
fn isolated<S>(program: S, names: &[&str]) -> Command
where
    S: AsRef<OsStr>,
{
    let mut command = Command::new(program);
    command.env_clear().envs(
        names
            .iter()
            .filter_map(|name| Some((name, env::var_os(name)?))),
    );
    command
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        collections::BTreeSet, env, fs, iter, os::unix::fs::PermissionsExt as _, path::Path,
    };

    use bencher_json::UserKey;

    use super::{GO_VARIABLES, Oci, SPEC_COMMIT, SUITE_VARIABLES, check_commit, git};
    use crate::parser::TaskOci;

    /// The suite, with a stand-in for its binary that prints the variables it gets.
    fn oci(dir: &Path) -> Oci {
        let oci = Oci::try_from(TaskOci {
            spec_dir: Some(dir.join("spec").display().to_string()),
            output_dir: Some(dir.join("results").display().to_string()),
            ..Default::default()
        })
        .unwrap();
        let suite = oci.conformance_binary_path();
        fs::create_dir_all(suite.parent().unwrap()).unwrap();
        fs::create_dir_all(&oci.output_dir).unwrap();
        print_variables(&suite);
        oci
    }

    /// Write a program that prints the variables it gets.
    fn print_variables(program: &Path) {
        fs::write(program, "#!/bin/sh\nenv\n").unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Make a repository with 1 commit at `dir`, and return the commit.
    fn commit(dir: &Path) -> String {
        for args in [
            ["init", "--quiet"].as_slice(),
            &[
                "-c",
                "user.name=Muriel",
                "-c",
                "user.email=muriel@nowhere.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "--allow-empty",
                "--message",
                "suite",
            ],
        ] {
            git(dir, args).unwrap();
        }
        git(dir, &["rev-parse", "HEAD"]).unwrap()
    }

    /// The names in what `env` printed, without those that a shell sets itself.
    fn names(printed: &str) -> BTreeSet<&str> {
        printed
            .lines()
            .filter_map(|line| Some(line.split_once('=')?.0))
            .filter(|name| !matches!(*name, "PWD" | "OLDPWD" | "SHLVL" | "_"))
            .collect()
    }

    // Kills a suite that gets a variable of the process that runs it, such as a token.
    #[test]
    fn the_suite_gets_its_own_variables_alone() {
        let dir = tempfile::tempdir().unwrap();
        let oci = oci(dir.path());
        let key: UserKey = "bencher_user_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh"
            .parse()
            .unwrap();
        oci.run_conformance_tests(&key).unwrap();

        let printed = fs::read_to_string(oci.output_dir.join("test-output.log")).unwrap();
        assert_eq!(
            names(&printed),
            BTreeSet::from([
                "OCI_AUTOMATIC_CROSSMOUNT",
                "OCI_CROSSMOUNT_NAMESPACE",
                "OCI_DEBUG",
                "OCI_NAMESPACE",
                "OCI_PASSWORD",
                "OCI_REPORT_DIR",
                "OCI_ROOT_URL",
                "OCI_TEST_CONTENT_DISCOVERY",
                "OCI_TEST_CONTENT_MANAGEMENT",
                "OCI_TEST_PULL",
                "OCI_TEST_PUSH",
                "OCI_USERNAME",
            ])
        );
    }

    // Kills a build of the suite that gets a variable of the process that runs it, such as a token.
    #[test]
    fn a_build_of_the_suite_gets_the_variables_of_go_alone() {
        let dir = tempfile::tempdir().unwrap();
        let oci = oci(dir.path());
        print_variables(&dir.path().join("go"));
        let path = env::join_paths(
            iter::once(dir.path().to_owned())
                .chain(env::split_paths(&env::var_os("PATH").unwrap())),
        )
        .unwrap();

        let output = oci.go_build().env("PATH", path).output().unwrap();
        let printed = String::from_utf8(output.stdout).unwrap();
        let names = names(&printed);
        assert!(names.contains("HOME"), "{names:?}");
        assert!(
            names.iter().all(|name| GO_VARIABLES.contains(name)),
            "{names:?}"
        );
    }

    // Kills a list that lacks a variable of a system that this test does not run on: Go finds no
    // cache there, or the suite opens no socket.
    #[test]
    fn each_system_hands_on_what_it_needs() {
        for (system, needed) in [
            ("Linux", ["PATH", "HOME"].as_slice()),
            ("macOS", &["PATH", "HOME", "TMPDIR"]),
            (
                "Windows",
                &[
                    "PATH",
                    "LOCALAPPDATA",
                    "USERPROFILE",
                    "TEMP",
                    "TMP",
                    "SystemRoot",
                ],
            ),
        ] {
            let missing: Vec<_> = needed
                .iter()
                .filter(|name| !GO_VARIABLES.contains(name))
                .collect();
            assert!(missing.is_empty(), "{system}: {missing:?}");
        }
        assert_eq!(SUITE_VARIABLES, ["SystemRoot"]);
    }

    // Kills a run of a suite that is there already, whatever its commit is.
    #[test]
    fn a_suite_at_another_commit_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let oci = oci(dir.path());
        fs::write(oci.spec_dir.join("conformance/go.mod"), "").unwrap();
        commit(&oci.spec_dir);

        let refused = oci.build().unwrap_err().to_string();
        assert!(
            refused.contains(&format!("is not at the commit {SPEC_COMMIT}")),
            "{refused}"
        );
    }

    // Kills a check that a directory with no repository of its own passes by the one around it.
    #[test]
    fn only_a_checkout_at_the_commit_passes() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let commit = commit(dir);
        check_commit(dir, &commit).unwrap();
        check_commit(dir, SPEC_COMMIT).unwrap_err();

        let inner = dir.join("inner");
        fs::create_dir(&inner).unwrap();
        check_commit(&inner, &commit).unwrap_err();
    }
}
