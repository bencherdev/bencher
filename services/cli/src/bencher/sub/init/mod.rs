//! `bencher init`, and what it reads on this machine before it asks Bencher anything.

use std::path::{Path, PathBuf};

use bencher_json::{
    BranchName, GitCheckout, GitCheckoutError, JsonSetupProposal, ProjectResourceId, RepositoryUrl,
    ResourceName, SetupAgent, ValidError, is_visible, setup_line,
};

mod agent;
mod command;
mod credential;
mod error;
mod flow;
mod git;
mod github;
mod limits;
mod output;
mod pending;
mod programs;
mod signed_in;
mod thresholds;
mod waiting;
mod workflow;
mod workflows;

pub use command::Init;
pub use error::InitError;
use git::{Repository, repositories, setup_directory};
use github::ask_github;
use programs::Programs;
use workflows::workflow_projects;

/// The name for a project whose repository and directory have none.
const NO_NAME: &str = "repository";
/// The default branches of a repository that no remote says more about.
const LOCAL_DEFAULT_BRANCHES: [&str; 2] = ["main", "master"];

/// A git checkout, and what a setup of its repository proposes.
#[derive(Debug)]
pub struct Checkout {
    pub root: PathBuf,
    pub proposal: JsonSetupProposal,
    /// The default branch of each repository of the proposal, in its order.
    pub default_branches: Vec<Option<BranchName>>,
}

#[derive(Debug, thiserror::Error)]
pub enum CheckoutError {
    #[error("{0}")]
    Git(GitCheckoutError),
    #[error("Failed to name a project after the repository: {0}")]
    Name(ValidError),
}

impl Checkout {
    /// Read the checkout that `directory` is in. What the server does not take is left out, so that
    /// 1 odd value does not refuse the whole setup.
    pub async fn read(
        programs: &Programs,
        directory: &Path,
        project: Option<ProjectResourceId>,
        agent: Option<SetupAgent>,
    ) -> Result<Self, CheckoutError> {
        let checkout = GitCheckout::find(directory).map_err(CheckoutError::Git)?;
        let root = checkout.root().to_owned();
        let repositories = repositories(programs, &checkout).await;
        let mut repositories = ask_github(programs, repositories).await;
        repositories.truncate(JsonSetupProposal::MAX_ENTRIES);

        let default_branches = repositories
            .iter()
            .map(|repository| default_branch(&checkout, Some(repository)))
            .collect::<Vec<_>>();
        let default_branch = default_branches
            .first()
            .cloned()
            .unwrap_or_else(|| default_branch(&checkout, None));
        let name = repositories
            .first()
            .map(|repository| repository.remote.repository.name());
        let mut proposal = JsonSetupProposal {
            repositories: repositories
                .into_iter()
                .map(|Repository { remote, .. }| remote)
                .collect(),
            default_branch,
            name: project_name(name, &root)?,
            directory: setup_directory(&root, directory),
            project,
            workflow_projects: workflow_projects(&root),
            agent,
        };
        fit(&mut proposal);
        Ok(Self {
            root,
            proposal,
            default_branches,
        })
    }

    /// The repository that the setup proposes, if any remote leads to one.
    pub fn repository(&self) -> Option<&RepositoryUrl> {
        self.proposal
            .repositories
            .first()
            .map(|remote| &remote.repository)
    }

    /// The default branch of the repository at this place in the proposal, or of the checkout if a
    /// setup is of no repository.
    pub fn default_branch(&self, repository: Option<usize>) -> Option<&BranchName> {
        if let Some(repository) = repository {
            self.default_branches.get(repository)?.as_ref()
        } else {
            self.proposal.default_branch.as_ref()
        }
    }

    /// The root as a file can name it.
    pub fn root_name(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }
}

/// Leave out the last repositories, which are the least likely ones, until a request can carry the
/// proposal.
fn fit(proposal: &mut JsonSetupProposal) {
    while is_too_long(proposal) && proposal.repositories.pop().is_some() {}
}

/// The default branch of the repository. The branch that is checked out is no guess, since an agent
/// often works on another one.
fn default_branch(checkout: &GitCheckout, repository: Option<&Repository>) -> Option<BranchName> {
    let recorded = repository.and_then(|repository| repository.default_branch.clone());
    let branch = recorded.or_else(|| {
        LOCAL_DEFAULT_BRANCHES
            .into_iter()
            .find(|branch| checkout.has_branch(branch))
            .map(ToOwned::to_owned)
    })?;
    branch
        .parse()
        .ok()
        .filter(|branch: &BranchName| is_visible(branch.as_ref()))
}

/// The name for a new project: the repository's, or its directory's if it has no remote.
fn project_name(repository: Option<String>, root: &Path) -> Result<ResourceName, CheckoutError> {
    let directory = || Some(root.file_name()?.to_string_lossy().into_owned());
    repository
        .or_else(directory)
        .and_then(|name| resource_name(&name).ok())
        .map_or_else(|| resource_name(NO_NAME), Ok)
        .map_err(CheckoutError::Name)
}

/// The name in visible text, cut to the length that a name can have.
fn resource_name(name: &str) -> Result<ResourceName, ValidError> {
    let mut name = setup_line(name);
    name.truncate(name.floor_char_boundary(ResourceName::MAX_LEN));
    name.trim_end().parse()
}

fn is_too_long(proposal: &JsonSetupProposal) -> bool {
    serde_json::to_string(proposal)
        .is_ok_and(|proposal| proposal.len() > JsonSetupProposal::MAX_LEN)
}

/// Real repositories, and programs that stand in for the ones on the person's path.
#[cfg(test)]
mod test_checkout {
    use std::{
        cell::Cell,
        env, fs,
        io::Write as _,
        iter,
        path::Path,
        process::{Command, Stdio},
        thread::sleep,
    };

    use bencher_json::JsonSetupRemote;
    use futures_util::future::join;
    use serde_json::Value;
    use tempfile::TempDir;
    use tokio::{task::yield_now, time::Duration};

    use super::programs::Programs;

    pub fn git(directory: &Path, args: &[&str]) {
        let status = Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=Bencher"])
            .args(["-c", "user.email=bencher@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(directory)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// An empty repository with these git remotes.
    pub fn repository(remotes: &[(&str, &str)]) -> TempDir {
        let directory = tempfile::tempdir().unwrap();
        git(
            directory.path(),
            &["init", "--quiet", "--initial-branch", "work"],
        );
        for (name, url) in remotes {
            git(directory.path(), &["remote", "add", name, url]);
        }
        directory
    }

    /// The repository, and then the git remotes that lead to it.
    pub fn remotes(remote: &JsonSetupRemote) -> String {
        let names = remote.remotes.iter().map(AsRef::as_ref);
        let names = names.collect::<Vec<&str>>().join(" ");
        format!("{} {names}", remote.repository)
    }

    pub struct StandIns {
        pub programs: Programs,
        pub directory: TempDir,
    }

    /// Shell scripts that come before the programs of the same name.
    pub fn stand_ins(scripts: &[(&str, &str)]) -> StandIns {
        let directory = tempfile::tempdir().unwrap();
        for (name, script) in scripts {
            let script = format!("#!/bin/sh\necho \"$*\" >> \"$0.calls\"\n{script}\n");
            write_program(&directory.path().join(name), &script);
        }
        let others = env::var_os("PATH").unwrap_or_default();
        let paths = iter::once(directory.path().to_owned()).chain(env::split_paths(&others));
        StandIns {
            programs: Programs {
                path: Some(env::join_paths(paths).unwrap()),
            },
            directory,
        }
    }

    /// Another process writes the script, so no process that a test starts at the same time holds it
    /// open for writing, which would keep it from running.
    fn write_program(path: &Path, script: &str) {
        let mut writer = Command::new("sh")
            .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = writer.stdin.take().unwrap();
        stdin.write_all(script.as_bytes()).unwrap();
        drop(stdin);
        assert!(writer.wait().unwrap().success());
    }

    /// What `call` gives, while `beside` does its part.
    pub async fn beside<T>(call: impl Future<Output = T>, beside: impl AsyncFnOnce(&Wait)) -> T {
        let wait = Wait {
            has_returned: Cell::new(false),
        };
        let call = async {
            let output = call.await;
            wait.has_returned.set(true);
            output
        };
        let (output, ()) = join(call, beside(&wait)).await;
        output
    }

    /// The wait for something that a call does. It fails once the call has returned, so a call that
    /// goes wrong is a failure and never a hang.
    pub struct Wait {
        has_returned: Cell<bool>,
    }

    impl Wait {
        /// The clock of the test can stand still. It goes on by itself when nothing is left to run,
        /// which this wait is.
        pub async fn until(&self, is_so: impl Fn() -> bool) {
            while !is_so() {
                assert!(!self.has_returned.get(), "the call has returned");
                sleep(Duration::from_millis(1));
                yield_now().await;
            }
        }
    }

    /// A stand-in for `gh` that gives each call its answer, or hangs if it has none. It fails at
    /// any other call.
    pub fn gh(answers: &[(&str, Option<Value>)]) -> StandIns {
        let stand_ins = stand_ins(&[(
            "gh",
            r#"
[ -n "$GH_PROMPT_DISABLED" ] || exit 1
# A token goes to nobody
if [ "$1" = auth ]; then
    [ /dev/fd/1 -ef /dev/null ] && [ /dev/fd/2 -ef /dev/null ] || exit 1
fi
answer="$0.$(echo "$*" | tr '/ ' '__')"
if [ -e "$answer.hangs" ]; then
    : > "$0.hung"
    exec sleep 600
fi
cat "$answer"
"#,
        )]);
        for (call, answer) in answers {
            let path = format!("gh.{}", call.replace(['/', ' '], "_"));
            let path = stand_ins.directory.path().join(path);
            if let Some(answer) = answer {
                fs::write(path, answer.to_string()).unwrap();
            } else {
                fs::write(path.with_added_extension("hangs"), "").unwrap();
            }
        }
        stand_ins
    }

    impl StandIns {
        /// The programs of a machine that has no other than the stand-ins.
        pub fn without_others(&self) -> Programs {
            Programs {
                path: Some(self.directory.path().into()),
            }
        }

        /// The arguments of each call of the program.
        pub fn calls(&self, program: &str) -> Vec<String> {
            let calls = self.directory.path().join(format!("{program}.calls"));
            fs::read_to_string(calls)
                .unwrap_or_default()
                .lines()
                .map(ToOwned::to_owned)
                .collect()
        }

        /// Whether a call of `gh` hangs.
        pub fn hangs(&self) -> bool {
            self.directory.path().join("gh.hung").exists()
        }
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use bencher_json::{GitCheckoutError, JsonSetupProposal};
    use serde_json::json;

    use super::{
        Checkout, CheckoutError, resource_name,
        test_checkout::{StandIns, gh, git, repository, stand_ins},
    };

    async fn read(programs: &StandIns, directory: &Path) -> Checkout {
        let checkout = Checkout::read(&programs.programs, directory, None, None)
            .await
            .unwrap();
        // The server takes the proposal as it is
        let proposal = serde_json::to_string(&checkout.proposal).unwrap();
        assert!(proposal.len() <= JsonSetupProposal::MAX_LEN);
        assert_eq!(
            serde_json::from_str::<JsonSetupProposal>(&proposal).unwrap(),
            checkout.proposal
        );
        checkout
    }

    fn fork_and_parent() -> StandIns {
        let parent = json!({
            "id": 1,
            "full_name": "acme/widgets",
            "owner": { "id": 2 },
            "private": false,
            "permissions": null,
            "default_branch": "trunk",
        });
        let mut own = parent.clone();
        own["permissions"] = json!({ "push": false });
        let fork = json!({
            "id": 3,
            "full_name": "ada/fork",
            "owner": { "id": 4 },
            "private": false,
            "permissions": { "push": true },
            "default_branch": "main",
            "parent": parent,
        });
        gh(&[
            ("api --hostname github.com repos/ada/fork", Some(fork)),
            ("api --hostname github.com repos/acme/widgets", Some(own)),
        ])
    }

    #[tokio::test]
    async fn a_contributor_proposes_the_repository_that_the_fork_is_of() {
        let programs = fork_and_parent();
        let directory = repository(&[("origin", "https://ada:ghp_secret@github.com/ada/fork.git")]);
        let nested = directory.path().join("services/gateway");
        fs::create_dir_all(&nested).unwrap();
        let workflows = directory.path().join(".github/workflows");
        fs::create_dir_all(&workflows).unwrap();
        fs::write(workflows.join("bench.yml"), "BENCHER_PROJECT: widgets\n").unwrap();

        let checkout = Checkout::read(
            &programs.programs,
            &nested,
            Some("gadgets".parse().unwrap()),
            Some("claude-code".parse().unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(
            checkout.root.canonicalize().unwrap(),
            directory.path().canonicalize().unwrap()
        );
        assert_eq!(
            serde_json::to_value(&checkout.proposal).unwrap(),
            json!({
                "repositories": [
                    {
                        "repository": "https://github.com/acme/widgets",
                        "remotes": [],
                        "github": { "id": 1, "owner_id": 2, "private": false, "push": false },
                    },
                    {
                        "repository": "https://github.com/ada/fork",
                        "remotes": ["origin"],
                        "github": {
                            "id": 3,
                            "owner_id": 4,
                            "private": false,
                            "fork_of": "https://github.com/acme/widgets",
                            "push": true,
                        },
                    },
                ],
                "default_branch": "trunk",
                "name": "widgets",
                "directory": "services/gateway",
                "project": "gadgets",
                "workflow_projects": ["widgets"],
                "agent": "claude-code",
            })
        );
        // Nor does a program get the credential of a remote
        let said = format!("{checkout:?} {:?}", programs.calls("gh"));
        assert!(!said.contains("ghp_secret"), "{said}");
    }

    #[tokio::test]
    async fn a_checkout_with_no_remote_is_named_by_its_directory() {
        let parent = repository(&[]);
        let root = parent.path().join("My\u{200b} Widgets");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet", "--initial-branch", "main"]);
        let programs = stand_ins(&[]);
        assert_eq!(
            serde_json::to_value(read(&programs, &root).await.proposal).unwrap(),
            json!({ "repositories": [], "name": "My Widgets", "workflow_projects": [] })
        );

        // Nobody sees any of this name
        let hidden = parent.path().join("\u{200b}");
        fs::create_dir(&hidden).unwrap();
        git(&hidden, &["init", "--quiet"]);
        assert_eq!(
            read(&programs, &hidden).await.proposal.name.as_ref(),
            "repository"
        );

        let outside = tempfile::tempdir().unwrap();
        assert!(matches!(
            Checkout::read(&programs.programs, outside.path(), None, None).await,
            Err(CheckoutError::Git(GitCheckoutError::NotFound))
        ));
    }

    // Kills 1 odd value that refuses the whole setup.
    #[tokio::test]
    async fn what_a_setup_cannot_name_is_left_out() {
        let programs = stand_ins(&[("gh", "exit 1")]);
        let name = "w".repeat(100);
        let url = format!("https://github.com/acme/{name}");
        let directory = repository(&[("caf\u{e9}", &url), ("zoe", &url)]);
        git(
            directory.path(),
            &["commit", "--quiet", "--allow-empty", "--message", "root"],
        );
        let nested = directory.path().join("services\\gateway");
        fs::create_dir(&nested).unwrap();
        let hidden = "refs/remotes/caf\u{e9}/tr\u{200b}unk";
        git(directory.path(), &["update-ref", hidden, "HEAD"]);
        let head = "refs/remotes/caf\u{e9}/HEAD";
        git(directory.path(), &["symbolic-ref", head, hidden]);
        // It is not the default branch
        git(directory.path(), &["branch", "main"]);

        assert_eq!(
            serde_json::to_value(read(&programs, &nested).await.proposal).unwrap(),
            json!({
                "repositories": [{ "repository": url, "remotes": ["zoe"] }],
                "name": "w".repeat(64),
                "workflow_projects": [],
            })
        );
    }

    #[tokio::test]
    async fn a_local_branch_is_the_last_word_on_the_default_one() {
        let programs = stand_ins(&[("gh", "exit 1")]);
        let directory = repository(&[("origin", "https://github.com/acme/widgets")]);
        git(
            directory.path(),
            &["commit", "--quiet", "--allow-empty", "--message", "root"],
        );
        let branch = async || {
            read(&programs, directory.path())
                .await
                .proposal
                .default_branch
                .map(String::from)
        };
        // The branch that is checked out is no guess
        assert_eq!(branch().await, None);
        git(directory.path(), &["branch", "master"]);
        assert_eq!(branch().await.as_deref(), Some("master"));
        git(directory.path(), &["branch", "main"]);
        assert_eq!(branch().await.as_deref(), Some("main"));
    }

    // Kills a 9th repository, which the server refuses with all the others.
    #[tokio::test]
    async fn a_parent_takes_the_place_of_the_last_repository() {
        let programs = fork_and_parent();
        let others = (0..20)
            .map(|index| {
                let url = format!("https://github.com/acme/other-{index}");
                (format!("r{index}"), url)
            })
            .collect::<Vec<_>>();
        let mut remotes = vec![("origin", "https://github.com/ada/fork")];
        remotes.extend(
            others
                .iter()
                .map(|(name, url)| (name.as_str(), url.as_str())),
        );
        let directory = repository(&remotes);
        let repositories = read(&programs, directory.path())
            .await
            .proposal
            .repositories;
        let names = repositories
            .iter()
            .map(|remote| remote.repository.name())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "widgets", "fork", "other-0", "other-1", "other-10", "other-11", "other-12",
                "other-13",
            ]
        );
        // The 8 repositories that a proposal can have, and the parent
        assert_eq!(programs.calls("gh").len(), 9);
    }

    #[test]
    fn a_name_is_cut_between_characters() {
        for (name, cut) in [
            // The 64th byte is in a character
            (
                format!("a{}", "\u{e9}".repeat(40)),
                format!("a{}", "\u{e9}".repeat(31)),
            ),
            (format!("{} b", "a".repeat(63)), "a".repeat(63)),
        ] {
            assert_eq!(resource_name(&name).unwrap().as_ref(), cut);
        }
    }

    // Kills a checkout that no setup can propose because it has too much.
    #[tokio::test]
    async fn a_proposal_keeps_what_the_server_takes() {
        let programs = stand_ins(&[("gh", "exit 1")]);
        let remotes = |path: &str| {
            (10..20)
                .map(|index| {
                    (
                        format!("r{index}"),
                        format!("https://host.example/{path}{index}"),
                    )
                })
                .collect::<Vec<_>>()
        };
        let checkout = async |remotes: &[(String, String)]| {
            let remotes = remotes
                .iter()
                .map(|(name, url)| (name.as_str(), url.as_str()))
                .collect::<Vec<_>>();
            let directory = repository(&remotes);
            let projects = (0..10)
                .map(|index| format!("BENCHER_PROJECT: project-{index}"))
                .collect::<Vec<_>>()
                .join("\n");
            fs::write(directory.path().join(".gitlab-ci.yml"), projects).unwrap();
            let JsonSetupProposal {
                repositories,
                workflow_projects,
                ..
            } = read(&programs, directory.path()).await.proposal;
            assert_eq!(workflow_projects.len(), 8);
            repositories
        };
        let short = checkout(&remotes("acme/")).await;
        assert_eq!(short.len(), 8);
        assert!(short[0].repository.as_ref().ends_with("/10"));

        let long = checkout(&remotes(&"a".repeat(480))).await;
        assert!((1..8).contains(&long.len()), "{}", long.len());
        assert!(long[0].repository.as_ref().ends_with("10"));

        // 10 names of 1 repository
        let same = remotes("acme/")
            .into_iter()
            .map(|(name, _url)| (name, "https://host.example/acme/widgets".to_owned()))
            .collect::<Vec<_>>();
        let same = checkout(&same).await;
        assert_eq!(same.len(), 1);
        assert_eq!(same[0].remotes.len(), 8);
    }
}
