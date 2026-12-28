//! The repositories that the git remotes of a checkout lead to.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use bencher_json::{
    GitCheckout, GitRemote, JsonSetupProposal, JsonSetupRemote, RepositoryUrl, SetupDirectory,
};
use futures_concurrency::future::Join as _;
use tokio::time::{Duration, Instant};

use super::{
    github::GitHubId,
    programs::{Programs, output},
};

/// How long `ssh` can take to read the person's configuration.
const SSH_WAIT: Duration = Duration::from_secs(2);

/// A repository that a setup can propose.
#[derive(Debug, Clone)]
pub struct Repository {
    pub remote: JsonSetupRemote,
    /// The default branch, as git recorded it, or else as GitHub has it.
    pub default_branch: Option<String>,
    pub id: Option<GitHubId>,
    /// The repository that this fork is of.
    pub parent_id: Option<GitHubId>,
    /// Whether only the answer for a fork leads to it, and no git remote.
    pub is_added: bool,
}

/// The repositories that a proposal can have, each once, in the order of the first remote that
/// leads to each.
pub async fn repositories(programs: &Programs, checkout: &GitCheckout) -> Vec<Repository> {
    let remotes = checkout.remotes();
    let hostnames = hostnames(programs, &remotes).await;
    let mut repositories = Vec::<Repository>::new();
    for remote in &remotes {
        let Some(url) = repository_url(&hostnames, remote) else {
            continue;
        };
        let default_branch = remote.default_branch().map(ToOwned::to_owned);
        let names = remote.name().cloned();
        if let Some(repository) = repositories
            .iter_mut()
            .find(|repository| repository.remote.repository.key() == url.key())
        {
            if repository.remote.remotes.len() < JsonSetupProposal::MAX_ENTRIES {
                repository.remote.remotes.extend(names);
            }
            repository.default_branch = repository.default_branch.take().or(default_branch);
        } else if repositories.len() < JsonSetupProposal::MAX_ENTRIES {
            repositories.push(Repository {
                remote: JsonSetupRemote {
                    repository: url,
                    remotes: names.into_iter().collect(),
                    github: None,
                },
                default_branch,
                id: None,
                parent_id: None,
                is_added: false,
            });
        }
    }
    repositories
}

fn repository_url(
    hostnames: &HashMap<String, String>,
    remote: &GitRemote,
) -> Option<RepositoryUrl> {
    remote
        .ssh_host()
        .and_then(|alias| hostnames.get(&alias))
        .and_then(|hostname| remote.repository_at(hostname))
        .or_else(|| remote.repository())
}

/// The host of each alias that the remotes have, for as many aliases as a proposal has repositories.
async fn hostnames(programs: &Programs, remotes: &[GitRemote]) -> HashMap<String, String> {
    let mut seen = HashSet::new();
    remotes
        .iter()
        .filter_map(GitRemote::ssh_host)
        .filter(|host| is_alias(host) && seen.insert(host.clone()))
        .take(JsonSetupProposal::MAX_ENTRIES)
        .map(async |alias| {
            let hostname = hostname(programs, &alias).await?;
            Some((alias, hostname))
        })
        .collect::<Vec<_>>()
        .join()
        .await
        .into_iter()
        .flatten()
        .collect()
}

/// Whether an SSH host can be an alias, which only the configuration of `ssh` knows. That can put
/// the host into a command of a shell, so no host with a character of a shell gets there.
fn is_alias(host: &str) -> bool {
    host.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// The host of an alias. `ssh -G` prints its configuration, and connects to nothing.
async fn hostname(programs: &Programs, alias: &str) -> Option<String> {
    let mut command = programs.command("ssh");
    command.args(["-G", alias]);
    let configuration = output(command, Instant::now() + SSH_WAIT).await?;
    String::from_utf8(configuration)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("hostname "))
        .map(ToOwned::to_owned)
}

/// Where `directory` is below `root`, if it is below it and a setup can name it.
pub fn setup_directory(root: &Path, directory: &Path) -> Option<SetupDirectory> {
    let root = root.canonicalize().ok()?;
    let directory = directory.canonicalize().ok()?;
    let parts = directory
        .strip_prefix(root)
        .ok()?
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()?;
    parts.join("/").parse().ok()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use bencher_json::GitCheckout;
    use tokio::time::Instant;

    use super::{repositories, setup_directory};
    use crate::bencher::sub::init::{
        programs::Programs,
        test_checkout::{git, remotes, repository, stand_ins},
    };

    async fn read(programs: &Programs, remotes: &[(&str, &str)]) -> Vec<String> {
        let directory = repository(remotes);
        let checkout = GitCheckout::find(directory.path()).unwrap();
        repositories(programs, &checkout)
            .await
            .iter()
            .map(|repository| self::remotes(&repository.remote))
            .collect()
    }

    #[tokio::test]
    async fn remotes_to_1_repository_are_1_entry() {
        assert_eq!(
            read(
                &Programs::default(),
                &[
                    ("backup", "../widgets"),
                    ("ci", "https://github.com/Acme/Widgets.git"),
                    ("fork", "https://github.com/ada/widgets"),
                    ("origin", "git@github.com:acme/widgets.git"),
                ],
            )
            .await,
            [
                "https://github.com/acme/widgets origin ci",
                "https://github.com/ada/widgets fork",
            ]
        );
    }

    #[tokio::test]
    async fn each_remote_can_know_the_default_branch() {
        let directory = repository(&[
            ("ci", "https://github.com/acme/widgets"),
            ("origin", "https://github.com/acme/widgets"),
        ]);
        git(
            directory.path(),
            &["commit", "--quiet", "--allow-empty", "--message", "root"],
        );
        let checkout = GitCheckout::find(directory.path()).unwrap();
        let mut expected = None;
        for (remote, branch) in [("ci", "trunk"), ("origin", "main")] {
            let read = repositories(&Programs::default(), &checkout).await;
            let [repository] = read.as_slice() else {
                panic!("both remotes lead to 1 repository");
            };
            assert_eq!(repository.default_branch.as_deref(), expected);
            let tracking = format!("refs/remotes/{remote}/{branch}");
            git(directory.path(), &["update-ref", &tracking, "HEAD"]);
            let head = format!("refs/remotes/{remote}/HEAD");
            git(directory.path(), &["symbolic-ref", &head, &tracking]);
            expected = Some(branch);
        }
        // `origin` comes first
        let read = repositories(&Programs::default(), &checkout).await;
        assert_eq!(read[0].default_branch.as_deref(), expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_ssh_alias_leads_to_its_host() {
        // OpenSSH gives a host that it does not know back in lower case
        let programs = stand_ins(&[(
            "ssh",
            r#"
[ "$#" = 2 ] && [ "$1" = -G ] || exit 1
echo "host $2"
case "$2" in
    GitHub-Work) echo "hostname github.com" ;;
    broken) echo "hostname wrong.example"; exit 255 ;;
    *.*) echo "hostname wrong.example" ;;
    *) echo "hostname $2" | tr A-Z a-z ;;
esac
echo "port 22"
"#,
        )]);
        assert_eq!(
            read(
                &programs.programs,
                &[
                    ("a", "git@GitHub-Work:acme/widgets"),
                    ("b", "ssh://git@broken/acme/widgets"),
                    ("c", "git@Unknown:acme/widgets"),
                    ("d", "git@host.example:acme/widgets"),
                    ("e", "https://GitHub-Work/acme/widgets"),
                ],
            )
            .await,
            [
                "https://github.com/acme/widgets a",
                "https://broken/acme/widgets b",
                "https://unknown/acme/widgets c",
                "https://host.example/acme/widgets d",
                "https://github-work/acme/widgets e",
            ]
        );
        // A machine with no `ssh`
        assert_eq!(
            read(
                &stand_ins(&[]).without_others(),
                &[("a", "git@GitHub-Work:acme/widgets")]
            )
            .await,
            ["https://github-work/acme/widgets a"]
        );
    }

    // Kills a command in a remote that the person's own SSH configuration would run.
    #[cfg(unix)]
    #[tokio::test]
    async fn ssh_is_asked_only_about_an_alias() {
        let programs = stand_ins(&[("ssh", "echo hostname github.com")]);
        read(
            &programs.programs,
            &[
                ("a", "git@`id`;id:acme/a"),
                ("b", "git@$(id):acme/b"),
                ("c", "git@a|b:acme/c"),
                ("d", "git@%h:acme/d"),
                ("e", "git@[::1]:acme/e"),
                ("f", "git@github.com:acme/f"),
                ("g", "https://work/acme/g"),
            ],
        )
        .await;
        assert_eq!(programs.calls("ssh"), Vec::<String>::new());
    }

    // Kills a process for each remote of a checkout that has very many.
    #[cfg(unix)]
    #[tokio::test]
    async fn ssh_is_asked_once_about_each_of_8_aliases() {
        let programs = stand_ins(&[("ssh", "echo hostname $2.example")]);
        let remotes = (10..20)
            .flat_map(|alias| {
                ["a", "b"].map(|name| {
                    let url = format!("git@work-{alias}:acme/{alias}{name}");
                    (format!("r{alias}{name}"), url)
                })
            })
            .collect::<Vec<_>>();
        let remotes = remotes
            .iter()
            .map(|(name, url)| (name.as_str(), url.as_str()))
            .collect::<Vec<_>>();
        let repositories = read(&programs.programs, &remotes).await;
        assert_eq!(repositories.len(), 8);
        assert_eq!(repositories[7], "https://work-13.example/acme/13b r13b");
        let mut calls = programs.calls("ssh");
        calls.sort();
        let expected = (10..18).map(|alias| format!("-G work-{alias}"));
        assert_eq!(calls, expected.collect::<Vec<_>>());
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_slow_ssh_costs_2_seconds() {
        let programs = stand_ins(&[("ssh", "exec sleep 600")]);
        let start = Instant::now();
        assert_eq!(
            read(
                &programs.programs,
                &[
                    ("a", "git@GitHub-Work:acme/widgets"),
                    ("b", "git@GitHub-Work:acme/gadgets"),
                ],
            )
            .await,
            [
                "https://github-work/acme/widgets a",
                "https://github-work/acme/gadgets b",
            ]
        );
        assert_eq!(start.elapsed().as_secs(), 2);
    }

    #[test]
    fn a_directory_is_named_below_the_root() {
        let root = tempfile::tempdir().unwrap();
        for (directory, name) in [
            ("", None),
            ("services/gateway", Some("services/gateway")),
            // No person can see what this one is
            ("services/gate\u{200b}way", None),
        ] {
            let path = root.path().join(directory);
            fs::create_dir_all(&path).unwrap();
            assert_eq!(
                setup_directory(root.path(), &path)
                    .as_ref()
                    .map(AsRef::as_ref),
                name
            );
        }
        let elsewhere = tempfile::tempdir().unwrap();
        assert_eq!(setup_directory(root.path(), elsewhere.path()), None);
    }

    // Kills a directory with another name than its own. Only Linux has such a name.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_directory_that_is_not_utf_8_has_no_name() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join(OsStr::from_bytes(b"caf\xe9"));
        fs::create_dir(&directory).unwrap();
        assert_eq!(setup_directory(root.path(), &directory), None);
    }

    // Kills a directory that is compared as it is spelled.
    #[cfg(unix)]
    #[test]
    fn a_directory_is_below_a_root_with_another_path() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("services");
        fs::create_dir(&nested).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let link = elsewhere.path().join("link");
        symlink(root.path(), &link).unwrap();
        assert_eq!(
            setup_directory(&link, &nested).unwrap().as_ref(),
            "services"
        );
    }
}
