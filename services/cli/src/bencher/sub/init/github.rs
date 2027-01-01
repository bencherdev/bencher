//! What the GitHub CLI says about the repositories of a checkout.

use std::{collections::HashSet, env};

use bencher_json::{
    GitHubOwnerId, GitHubRepositoryId, GitHubRepositoryName, JsonSetupGitHub, JsonSetupRemote,
    RepositoryKey, RepositoryUrl,
};
use futures_concurrency::future::Join as _;
use serde::Deserialize;
use tokio::{
    process::Command,
    time::{Duration, Instant},
};
use url::Url;

use super::{
    git::Repository,
    programs::{Programs, output, succeeds},
};

/// How long all the calls of `gh` can take together.
const WAIT: Duration = Duration::from_secs(5);
const GITHUB_COM: &str = "github.com";
/// The host that the person uses `gh` with.
const GH_HOST: &str = "GH_HOST";
/// The tokens that `gh` can send to a host other than the one that they are for: the first 2 to any
/// `*.ghe.com`, and the others to any host at all.
const TOKENS: [&str; 4] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
];
/// The host, and the end of the hosts, that `gh` asks without TLS.
const LOCALHOST: &str = "localhost";

/// The git remote that leads to the repository that a fork is of.
const UPSTREAM: &str = "upstream";

/// The repositories with what `gh` says about them, and each parent of a fork before it. A call
/// that fails, or that takes too long, changes nothing.
pub async fn ask_github(programs: &Programs, repositories: Vec<Repository>) -> Vec<Repository> {
    let gh = Gh {
        programs,
        host: env::var(GH_HOST).ok(),
        until: Instant::now() + WAIT,
    };
    let keys = repositories
        .iter()
        .map(|repository| repository.remote.repository.key())
        .collect::<HashSet<_>>();
    let asked = repositories
        .into_iter()
        .map(|repository| gh.ask(&keys, repository))
        .collect::<Vec<_>>()
        .join()
        .await;
    let (mut repositories, parents): (Vec<_>, Vec<_>) = asked.into_iter().unzip();
    for parent in parents.into_iter().flatten() {
        // A git remote can lead to it by a name that it had before.
        if repositories
            .iter()
            .all(|repository| repository.id != parent.id)
        {
            repositories.push(parent);
        }
    }
    arrange(repositories)
}

/// A repository by its ID on its GitHub, which stays when its name changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubId {
    host: String,
    id: GitHubRepositoryId,
}

struct Gh<'p> {
    programs: &'p Programs,
    /// The host that the person uses `gh` with, if they say.
    host: Option<String>,
    until: Instant,
}

/// What GitHub says about a repository.
#[derive(Deserialize)]
struct Answer {
    id: GitHubRepositoryId,
    full_name: GitHubRepositoryName,
    owner: Owner,
    private: bool,
    default_branch: Option<String>,
    /// Absent for the parent inside the answer for a fork.
    permissions: Option<Permissions>,
    parent: Option<Box<Self>>,
}

#[derive(Deserialize)]
struct Owner {
    id: GitHubOwnerId,
}

#[derive(Deserialize)]
struct Permissions {
    push: Option<bool>,
}

impl Gh<'_> {
    /// Ask about the repository, and then about its parent if that is not one of `keys`: the
    /// answer for a fork does not say whether the person can push to its parent.
    async fn ask(
        &self,
        keys: &HashSet<RepositoryKey>,
        mut repository: Repository,
    ) -> (Repository, Option<Repository>) {
        let Some((host, name)) = github_name(&repository.remote.repository) else {
            return (repository, None);
        };
        if host != GITHUB_COM && !self.is_signed_in(&host).await {
            return (repository, None);
        }
        let Some(mut answer) = self.answer(&host, &name).await else {
            return (repository, None);
        };
        let parent = answer
            .parent
            .take()
            .and_then(|parent| Some((parent.url(&host)?, *parent)));
        let Some((parent_url, parent)) = parent else {
            repository.add(&host, answer, None);
            return (repository, None);
        };
        repository.add(&host, answer, Some((parent_url.clone(), parent.id)));
        if keys.contains(&parent_url.key()) {
            return (repository, None);
        }
        let mut parent = self
            .answer(&host, &parent.full_name)
            .await
            .unwrap_or(parent);
        let fork_of = parent
            .parent
            .take()
            .and_then(|parent| Some((parent.url(&host)?, parent.id)));
        let mut parent_repository = Repository {
            remote: JsonSetupRemote {
                repository: parent_url,
                remotes: Vec::new(),
                github: None,
            },
            default_branch: None,
            id: None,
            parent_id: None,
            is_added: true,
        };
        parent_repository.add(&host, parent, fork_of);
        (repository, Some(parent_repository))
    }

    /// Whether `gh` has a token of its own for the host, which only a GitHub can have. This prints
    /// the token to nobody.
    async fn is_signed_in(&self, host: &str) -> bool {
        let mut command = self.command(host);
        command.args(["auth", "token", "--hostname", host]);
        succeeds(command, self.until).await
    }

    async fn answer(&self, host: &str, name: &GitHubRepositoryName) -> Option<Answer> {
        let mut command = self.command(host);
        // Without a host, `gh` asks the one that the person uses it with.
        command.args(["api", "--hostname", host]);
        command.arg(format!("repos/{name}"));
        let answer = output(command, self.until).await?;
        serde_json::from_slice(&answer).ok()
    }

    fn command(&self, host: &str) -> Command {
        let mut command = self.programs.command("gh");
        command.env("GH_PROMPT_DISABLED", "1");
        // A git remote can name any host, and that one gets no token of another.
        if host != GITHUB_COM && self.host.as_deref() != Some(host) {
            for token in TOKENS {
                command.env_remove(token);
            }
        }
        command
    }
}

impl Answer {
    fn url(&self, host: &str) -> Option<RepositoryUrl> {
        RepositoryUrl::from_remote(&format!("https://{host}/{}", self.full_name))
    }
}

impl Repository {
    fn add(
        &mut self,
        host: &str,
        answer: Answer,
        fork_of: Option<(RepositoryUrl, GitHubRepositoryId)>,
    ) {
        let Answer {
            id,
            full_name: _,
            owner: Owner { id: owner_id },
            private,
            default_branch,
            permissions,
            parent: _,
        } = answer;
        let github_id = |id| GitHubId {
            host: host.to_owned(),
            id,
        };
        let (fork_of, parent_id) = fork_of.unzip();
        self.id = Some(github_id(id));
        self.parent_id = parent_id.map(github_id);
        self.remote.github = Some(JsonSetupGitHub {
            id,
            owner_id,
            private,
            fork_of,
            push: permissions.and_then(|Permissions { push }| push),
        });
        self.default_branch = self.default_branch.take().or(default_branch);
    }

    fn is_upstream(&self) -> bool {
        self.remote
            .remotes
            .iter()
            .any(|remote| remote.as_ref() == UPSTREAM)
    }

    /// Where the parent of a fork is that a git remote leads to, also one whose name no setup can
    /// have.
    fn parent(&self, pending: &[Self]) -> Option<usize> {
        if self.is_added {
            return None;
        }
        let key = self.remote.github.as_ref()?.fork_of.as_ref()?.key();
        pending
            .iter()
            .position(|pending| pending.remote.repository.key() == key)
            .or_else(|| {
                pending
                    .iter()
                    .position(|pending| pending.id.is_some() && pending.id == self.parent_id)
            })
    }
}

/// The host, and the name that the repository has if that is a GitHub.
fn github_name(repository: &RepositoryUrl) -> Option<(String, GitHubRepositoryName)> {
    let url = repository.as_ref().parse::<Url>().ok()?;
    // `gh` takes no port.
    if url.port().is_some() {
        return None;
    }
    let host = url.host_str()?;
    if host.rsplit('.').next() == Some(LOCALHOST) {
        return None;
    }
    let name = url.path().strip_prefix('/')?.parse().ok()?;
    Some((host.to_owned(), name))
}

/// The repositories in their order, but that the parent of a fork comes before the fork, and never
/// before `upstream`. The API arranges the options of a setup by the same rule.
fn arrange(mut pending: Vec<Repository>) -> Vec<Repository> {
    let mut listed = Vec::new();
    while !pending.is_empty() {
        let repository = pending.remove(0);
        place(repository, &mut pending, &mut listed);
    }
    listed
}

/// List the repository, and with it its parent if that is still pending.
fn place(repository: Repository, pending: &mut Vec<Repository>, listed: &mut Vec<Repository>) {
    let parent = repository.parent(pending).map(|at| pending.remove(at));
    if repository.is_upstream() {
        listed.push(repository);
        if let Some(parent) = parent {
            place(parent, pending, listed);
        }
    } else {
        if let Some(parent) = parent {
            place(parent, pending, listed);
        }
        listed.push(repository);
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use std::{env, ffi::OsStr, fs, process::Command, slice::from_ref};

    use bencher_json::JsonSetupRemote;
    use serde_json::{Value, json};
    use tokio::time::{Duration, Instant, advance, pause};

    use super::{super::programs::Programs, Gh, Repository, ask_github};
    use crate::bencher::sub::init::test_checkout::{StandIns, beside, gh, remotes, stand_ins};

    const ACME: &str = "https://github.com/acme/widgets";
    const ADA: &str = "https://github.com/ada/widgets";

    fn repository(url: &str, remotes: &[&str]) -> Repository {
        Repository {
            remote: JsonSetupRemote {
                repository: url.parse().unwrap(),
                remotes: remotes.iter().map(|name| name.parse().unwrap()).collect(),
                github: None,
            },
            default_branch: None,
            id: None,
            parent_id: None,
            is_added: false,
        }
    }

    /// GitHub's answer for a repository, whose owner has the next ID.
    fn answer(id: u64, full_name: &str) -> Value {
        json!({
            "id": id,
            "full_name": full_name,
            "owner": { "id": id + 1, "login": "someone" },
            "private": false,
            "default_branch": "main",
            "permissions": { "admin": false, "push": true, "pull": true },
        })
    }

    /// GitHub's answer for a fork, which has no permissions inside `parent`.
    fn fork(id: u64, full_name: &str, mut parent: Value) -> Value {
        parent["permissions"] = Value::Null;
        let mut fork = answer(id, full_name);
        fork["parent"] = parent;
        fork
    }

    async fn asked(programs: &Programs, repositories: Vec<Repository>) -> Vec<Value> {
        ask_github(programs, repositories)
            .await
            .iter()
            .map(|repository| serde_json::to_value(&repository.remote).unwrap())
            .collect()
    }

    /// Each repository with its git remotes, in their order.
    async fn order(gh: &StandIns, repositories: Vec<Repository>) -> Vec<String> {
        ask_github(&gh.programs, repositories)
            .await
            .iter()
            .map(|repository| remotes(&repository.remote))
            .collect()
    }

    #[tokio::test]
    async fn a_repository_has_what_gh_says() {
        let mut private = answer(3, "acme/gadgets");
        private["private"] = json!(true);
        private["permissions"]["push"] = json!(false);
        private["default_branch"] = json!("trunk");
        let mut silent = answer(5, "acme/silent");
        silent.as_object_mut().unwrap().remove("permissions");
        let gh = gh(&[
            (
                "api --hostname github.com repos/acme/widgets",
                Some(answer(1, "acme/widgets")),
            ),
            (
                "api --hostname github.com repos/acme/gadgets",
                Some(private),
            ),
            ("api --hostname github.com repos/acme/silent", Some(silent)),
            (
                "api --hostname github.com repos/acme/garbage",
                Some(json!(["no repository"])),
            ),
        ]);
        let mut known = repository(ACME, &["origin"]);
        known.default_branch = Some("release".to_owned());
        let repositories = vec![
            known,
            repository("https://github.com/acme/gadgets", &["a"]),
            repository("https://github.com/acme/silent", &["b"]),
            repository("https://github.com/acme/garbage", &["c"]),
            repository("https://github.com/acme/gone", &["d"]),
        ];
        assert_eq!(
            asked(&gh.programs, repositories.clone()).await,
            [
                json!({
                    "repository": ACME,
                    "remotes": ["origin"],
                    "github": { "id": 1, "owner_id": 2, "private": false, "push": true },
                }),
                json!({
                    "repository": "https://github.com/acme/gadgets",
                    "remotes": ["a"],
                    "github": { "id": 3, "owner_id": 4, "private": true, "push": false },
                }),
                // GitHub does not say whether the person can push
                json!({
                    "repository": "https://github.com/acme/silent",
                    "remotes": ["b"],
                    "github": { "id": 5, "owner_id": 6, "private": false },
                }),
                json!({ "repository": "https://github.com/acme/garbage", "remotes": ["c"] }),
                json!({ "repository": "https://github.com/acme/gone", "remotes": ["d"] }),
            ]
        );
        let branches = ask_github(&gh.programs, repositories)
            .await
            .into_iter()
            .map(|repository| repository.default_branch)
            .collect::<Vec<_>>();
        // What git recorded comes first
        assert_eq!(
            branches,
            [Some("release"), Some("trunk"), Some("main"), None, None]
                .map(|branch| branch.map(ToOwned::to_owned))
        );
    }

    #[tokio::test]
    async fn a_machine_without_gh_changes_nothing() {
        let programs = stand_ins(&[]).without_others();
        assert_eq!(
            asked(&programs, vec![repository(ACME, &["origin"])]).await,
            [json!({ "repository": ACME, "remotes": ["origin"] })]
        );
    }

    // The usual checkout of a contributor. Kills a push right of the parent that nobody asked for.
    #[tokio::test]
    async fn a_checkout_of_a_fork_alone_has_the_push_right_of_the_parent() {
        let parent = {
            let mut parent = answer(1, "acme/widgets");
            parent["permissions"]["push"] = json!(false);
            parent["default_branch"] = json!("trunk");
            parent
        };
        let own = fork(3, "ada/widgets", parent.clone());
        let expected = |push: Option<bool>| {
            let mut github = json!({ "id": 1, "owner_id": 2, "private": false });
            if let Some(push) = push {
                github["push"] = json!(push);
            }
            [
                json!({ "repository": ACME, "remotes": [], "github": github }),
                json!({
                    "repository": ADA,
                    "remotes": ["origin"],
                    "github": {
                        "id": 3,
                        "owner_id": 4,
                        "private": false,
                        "fork_of": ACME,
                        "push": true,
                    },
                }),
            ]
        };
        let ada = ("api --hostname github.com repos/ada/widgets", Some(own));
        let acme = "api --hostname github.com repos/acme/widgets";
        let checkout = || vec![repository(ADA, &["origin"])];

        let good = gh(&[ada.clone(), (acme, Some(parent))]);
        assert_eq!(
            asked(&good.programs, checkout()).await,
            expected(Some(false))
        );
        let [parent, _own] = ask_github(&good.programs, checkout())
            .await
            .try_into()
            .unwrap();
        assert_eq!(parent.default_branch.as_deref(), Some("trunk"));

        // The second call fails
        let failing = gh(from_ref(&ada));
        assert_eq!(asked(&failing.programs, checkout()).await, expected(None));

        // The 5 seconds are over before the second answer
        let slow = gh(&[ada, (acme, None)]);
        pause();
        let repositories = beside(asked(&slow.programs, checkout()), async |wait| {
            wait.until(|| slow.hangs()).await;
        })
        .await;
        assert_eq!(repositories, expected(None));
    }

    // Kills 5 seconds for each call.
    #[tokio::test(start_paused = true)]
    async fn a_late_answer_leaves_less_time_for_the_next_call() {
        let programs = stand_ins(&[(
            "gh",
            r#"
[ "$4" = repos/ada/widgets ] || { : > "$0.hung"; exec sleep 600; }
while [ ! -e "$0.go" ]; do sleep 0.01; done
cat "$0.answer"
"#,
        )]);
        let own = fork(3, "ada/widgets", answer(1, "acme/widgets"));
        fs::write(programs.directory.path().join("gh.answer"), own.to_string()).unwrap();
        let start = Instant::now();
        let repositories = beside(
            asked(&programs.programs, vec![repository(ADA, &["origin"])]),
            async |wait| {
                wait.until(|| !programs.calls("gh").is_empty()).await;
                advance(Duration::from_secs(3)).await;
                fs::write(programs.directory.path().join("gh.go"), "").unwrap();
                wait.until(|| programs.hangs()).await;
            },
        )
        .await;
        assert_eq!(repositories.len(), 2);
        assert_eq!(start.elapsed().as_secs(), 5);
    }

    #[tokio::test(start_paused = true)]
    async fn gh_has_5_seconds_in_all() {
        let gh = gh(&[
            ("api --hostname github.com repos/acme/widgets", None),
            ("api --hostname github.com repos/ada/widgets", None),
        ]);
        let start = Instant::now();
        let repositories = vec![
            repository(ACME, &["upstream"]),
            repository(ADA, &["origin"]),
        ];
        assert_eq!(
            order(&gh, repositories).await,
            [
                "https://github.com/acme/widgets upstream",
                "https://github.com/ada/widgets origin",
            ]
        );
        assert_eq!(start.elapsed().as_secs(), 5);
    }

    // The order of the API's options, which finds the parents that this does not.
    #[tokio::test]
    async fn a_parent_comes_before_its_fork_and_never_before_upstream() {
        let widgets = answer(1, "acme/widgets");
        let gh = gh(&[
            (
                "api --hostname github.com repos/acme/widgets",
                Some(widgets.clone()),
            ),
            (
                "api --hostname github.com repos/acme/old-widgets",
                Some(widgets.clone()),
            ),
            (
                "api --hostname github.com repos/acme/other",
                Some(answer(11, "acme/other")),
            ),
            (
                "api --hostname github.com repos/ada/widgets",
                Some(fork(3, "ada/widgets", widgets.clone())),
            ),
            (
                "api --hostname github.com repos/bob/widgets",
                Some(fork(5, "bob/widgets", widgets.clone())),
            ),
            (
                "api --hostname github.com repos/zoe/widgets",
                Some(fork(7, "zoe/widgets", answer(3, "ada/widgets"))),
            ),
        ]);
        let other = || repository("https://github.com/acme/other", &["origin"]);
        let bob = |remote| repository("https://github.com/bob/widgets", &[remote]);
        let zoe = |remote| repository("https://github.com/zoe/widgets", &[remote]);
        for (case, repositories, expected) in [
            (
                "a remote that comes later",
                vec![
                    repository(ADA, &["origin"]),
                    other(),
                    repository("https://github.com/Acme/Widgets", &["source"]),
                ],
                vec![
                    "Acme/Widgets source",
                    "ada/widgets origin",
                    "acme/other origin",
                ],
            ),
            (
                "upstream is a fork",
                vec![bob("upstream"), other()],
                vec!["bob/widgets upstream", "acme/widgets ", "acme/other origin"],
            ),
            (
                "a fork that comes second",
                vec![other(), bob("bob")],
                vec!["acme/other origin", "acme/widgets ", "bob/widgets bob"],
            ),
            (
                "a fork whose remote has a name that no setup can have",
                vec![repository(ADA, &[]), other()],
                vec!["acme/widgets ", "ada/widgets ", "acme/other origin"],
            ),
            (
                "2 forks",
                vec![repository(ADA, &["origin"]), bob("bob")],
                vec!["acme/widgets ", "ada/widgets origin", "bob/widgets bob"],
            ),
            (
                "a fork of a fork",
                vec![zoe("origin"), repository(ADA, &["ada"])],
                vec!["acme/widgets ", "ada/widgets ada", "zoe/widgets origin"],
            ),
            (
                // This adds 1 parent, and not the parent of that one
                "a fork of a fork that is no remote",
                vec![zoe("origin")],
                vec!["ada/widgets ", "zoe/widgets origin"],
            ),
            (
                "a parent that a remote leads to by an old name",
                vec![
                    repository(ADA, &["origin"]),
                    other(),
                    repository("https://github.com/acme/old-widgets", &["source"]),
                ],
                vec![
                    "acme/old-widgets source",
                    "ada/widgets origin",
                    "acme/other origin",
                ],
            ),
            (
                "a remote that the added parent is a fork of",
                vec![zoe("origin"), repository(ACME, &["source"])],
                vec!["ada/widgets ", "zoe/widgets origin", "acme/widgets source"],
            ),
        ] {
            let expected = expected
                .into_iter()
                .map(|line| format!("https://github.com/{line}"))
                .collect::<Vec<_>>();
            assert_eq!(order(&gh, repositories).await, expected, "{case}");
        }
    }

    // Kills an added parent that says nothing about its own parent.
    #[tokio::test]
    async fn an_added_parent_says_what_it_is_a_fork_of() {
        let own = fork(3, "ada/widgets", answer(1, "acme/widgets"));
        let gh = gh(&[
            (
                "api --hostname github.com repos/zoe/widgets",
                Some(fork(5, "zoe/widgets", answer(3, "ada/widgets"))),
            ),
            ("api --hostname github.com repos/ada/widgets", Some(own)),
        ]);
        let zoe = repository("https://github.com/zoe/widgets", &["origin"]);
        let repositories = asked(&gh.programs, vec![zoe]).await;
        assert_eq!(repositories[0]["repository"], ADA);
        assert_eq!(repositories[0]["github"]["fork_of"], ACME);
    }

    // 2 GitHubs count their repositories apart.
    #[tokio::test]
    async fn an_id_is_one_of_its_host() {
        let gh = gh(&[
            (
                "api --hostname github.com repos/ada/widgets",
                Some(fork(3, "ada/widgets", answer(1, "acme/widgets"))),
            ),
            ("auth token --hostname ghe.example", Some(json!("ignored"))),
            (
                "api --hostname ghe.example repos/root/gadgets",
                Some(answer(1, "root/gadgets")),
            ),
        ]);
        let gadgets = "https://ghe.example/root/gadgets";
        assert_eq!(
            order(
                &gh,
                vec![repository(ADA, &["origin"]), repository(gadgets, &["zoe"])]
            )
            .await,
            [
                format!("{ACME} "),
                format!("{ADA} origin"),
                format!("{gadgets} zoe"),
            ]
        );
    }

    #[tokio::test]
    async fn only_a_host_that_gh_is_signed_in_to_is_asked() {
        let gh = gh(&[
            ("auth token --hostname ghe.example", Some(json!("ignored"))),
            (
                "api --hostname ghe.example repos/acme/widgets",
                Some(fork(3, "acme/widgets", answer(1, "root/widgets"))),
            ),
            (
                "api --hostname ghe.example repos/root/widgets",
                Some(answer(1, "root/widgets")),
            ),
        ]);
        let repositories = vec![
            repository("https://ghe.example/acme/widgets", &["origin"]),
            repository("https://gitlab.com/acme/widgets", &["a"]),
            // None of these can be a repository on GitHub
            repository("https://gitlab.com/acme/platform/widgets", &["b"]),
            repository("https://ghe.example:8443/acme/widgets", &["c"]),
            repository("https://github.com/acme", &["d"]),
            // `gh` would send a token to these without TLS
            repository("https://localhost/acme/widgets", &["e"]),
            repository("https://github.localhost/acme/widgets", &["f"]),
        ];
        assert_eq!(
            asked(&gh.programs, repositories).await.first(),
            Some(&json!({
                "repository": "https://ghe.example/root/widgets",
                "remotes": [],
                "github": { "id": 1, "owner_id": 2, "private": false, "push": true },
            }))
        );
        let mut calls = gh.calls("gh");
        calls.sort();
        assert_eq!(
            calls,
            [
                "api --hostname ghe.example repos/acme/widgets",
                "api --hostname ghe.example repos/root/widgets",
                "auth token --hostname ghe.example",
                "auth token --hostname gitlab.com",
            ]
        );
    }

    // Kills a token that goes to whichever host a git remote names.
    #[test]
    fn a_host_gets_no_token_of_another() {
        let programs = Programs::default();
        let removed = |gh_host: Option<&str>, host| {
            let gh = Gh {
                programs: &programs,
                host: gh_host.map(ToOwned::to_owned),
                until: Instant::now(),
            };
            let command = gh.command(host);
            [
                "GH_TOKEN",
                "GITHUB_TOKEN",
                "GH_ENTERPRISE_TOKEN",
                "GITHUB_ENTERPRISE_TOKEN",
            ]
            .map(|token| {
                let mut variables = command.as_std().get_envs();
                variables.any(|variable| variable == (OsStr::new(token), None))
            })
        };
        for host in ["ghe.example", "acme.ghe.com"] {
            assert_eq!(removed(Some(host), host), [false; 4]);
        }
        for gh_host in [Some("ghe.example"), Some("acme.ghe.com"), None] {
            assert_eq!(removed(gh_host, "github.com"), [false; 4]);
            for host in ["evil.example", "evil.ghe.com", "a.acme.ghe.com"] {
                assert_eq!(removed(gh_host, host), [true; 4]);
            }
        }
    }

    // Kills a person whose GH_HOST nobody reads, and whose token then goes to no host. The test runs
    // itself again, since the environment is the process's own.
    #[tokio::test]
    async fn the_host_that_the_person_uses_gets_their_token() {
        const TEST: &str = "the_host_that_the_person_uses_gets_their_token";
        const WIDGETS: &str = "https://ghe.example/acme/widgets";
        if env::var_os("GH_HOST").is_none_or(|host| host != "ghe.example") {
            let output = Command::new(env::current_exe().unwrap())
                .args([TEST, "--test-threads", "1"])
                .env("GH_HOST", "ghe.example")
                .env("GH_ENTERPRISE_TOKEN", "stand-in")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{said}");
            assert!(said.contains("1 passed"), "{said}");
            return;
        }
        let programs = stand_ins(&[("gh", r#"[ -n "$GH_ENTERPRISE_TOKEN" ] && cat "$0.answer""#)]);
        let answer = answer(1, "acme/widgets").to_string();
        fs::write(programs.directory.path().join("gh.answer"), answer).unwrap();
        let repositories = asked(&programs.programs, vec![repository(WIDGETS, &["origin"])]).await;
        assert_eq!(repositories[0]["github"]["id"], 1);
    }
}
