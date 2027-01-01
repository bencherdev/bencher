use std::{
    cmp::Reverse,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use bencher_valid::{RepositoryUrl, SetupRemoteName, setup_line};
use gix::{
    Repository,
    bstr::{BStr, BString, ByteSlice as _},
    config::File,
    discover::{DOT_GIT_DIR, is_git},
    remote::Direction,
    sec::Trust,
};

/// The git remote that leads to the repository that a fork is of.
const UPSTREAM: &str = "upstream";
/// The git remote that a clone is from.
const ORIGIN: &str = "origin";

/// The most remotes that are read, since a configuration that somebody else wrote can have any number.
const MAX_REMOTES: usize = 1024;

/// A git checkout, for the repositories that its remotes lead to.
pub struct GitCheckout {
    repo: Repository,
}

/// A git remote. Its URL can hold a credential, so nothing here gives the URL or prints it.
pub struct GitRemote {
    name: Option<SetupRemoteName>,
    url: String,
    default_branch: Option<String>,
}

/// None of these has its cause, which can quote the configuration, and so a credential in a URL. A
/// path is in visible text, since a name in an archive can hold what a terminal acts on.
#[derive(Debug, thiserror::Error)]
pub enum GitCheckoutError {
    #[error("This directory is not in a git repository")]
    NotFound,
    #[error(
        "Failed to read the git repository at {}. You may not read its configuration, its configuration or its `.git` file is broken, or its objects are SHA-256 ones, which Bencher does not read",
        setup_line(&.0.to_string_lossy())
    )]
    Unreadable(PathBuf),
    #[error(
        "The git repository at {} belongs to another user. If you trust it, add its path to `safe.directory` in your global git configuration",
        setup_line(&.0.to_string_lossy())
    )]
    OtherOwner(PathBuf),
}

impl GitCheckout {
    /// The checkout that `directory` is in. One that cannot be read hides those around it, as it
    /// does for git.
    pub fn find(directory: &Path) -> Result<Self, GitCheckoutError> {
        let root = directory
            .ancestors()
            .find(|directory| is_repository(directory))
            .ok_or(GitCheckoutError::NotFound)?;
        let repo = gix::open(root)
            .ok()
            .filter(may_read_config)
            .ok_or_else(|| GitCheckoutError::Unreadable(root.to_owned()))?;
        Self::new(repo)
    }

    /// Git reads no repository of another user, and `gix` leaves out what its configuration says.
    fn new(repo: Repository) -> Result<Self, GitCheckoutError> {
        let checkout = Self { repo };
        match checkout.repo.git_dir_trust() {
            Trust::Full => Ok(checkout),
            Trust::Reduced => Err(GitCheckoutError::OtherOwner(checkout.root().to_owned())),
        }
    }

    /// The directory of the checked-out files, or the repository itself if it is a bare one.
    pub fn root(&self) -> &Path {
        self.repo.workdir().unwrap_or_else(|| self.repo.path())
    }

    pub fn has_branch(&self, branch: &str) -> bool {
        let branch = format!("refs/heads/{branch}");
        matches!(
            self.repo.try_find_reference(branch.as_str()),
            Ok(Some(_branch))
        )
    }

    /// The remotes: `upstream`, the remote of the branch that is checked out, `origin`, and then
    /// the others by name.
    pub fn remotes(&self) -> Vec<GitRemote> {
        let of_branch = self.branch_remote();
        let mut names = self
            .repo
            .remote_names()
            .into_iter()
            .map(|name| BString::from(name.as_bstr()))
            .collect::<Vec<_>>();
        names.sort_by_key(|name| {
            (
                name != UPSTREAM,
                of_branch.as_ref() != Some(name),
                name != ORIGIN,
            )
        });
        let config = self.repo.config_snapshot();
        let config = config.plumbing();
        let rules = Rules::new(config);
        names
            .iter()
            .take(MAX_REMOTES)
            .filter_map(|name| self.remote(config, &rules, name.as_bstr()))
            .collect()
    }

    fn branch_remote(&self) -> Option<BString> {
        let branch = self.repo.head_name().ok()??;
        self.repo
            .branch_remote_name(branch.shorten(), Direction::Fetch)
            .map(|remote| remote.as_bstr().to_owned())
    }

    fn remote(&self, config: &File, rules: &Rules, name: &BStr) -> Option<GitRemote> {
        Some(GitRemote {
            name: name.to_str().ok().and_then(|name| name.parse().ok()),
            url: fetch_url(config, rules, name).to_str().ok()?.to_owned(),
            default_branch: self.remote_default_branch(name),
        })
    }

    /// What git recorded as the branch at the remote's `HEAD`.
    fn remote_default_branch(&self, remote: &BStr) -> Option<String> {
        let tracking = format!("refs/remotes/{remote}/");
        let head = format!("{tracking}HEAD");
        let head = self.repo.try_find_reference(head.as_str()).ok()??;
        let target = head.target();
        let branch = target.try_name()?.as_bstr();
        let branch = branch.strip_prefix(tracking.as_bytes())?;
        branch.to_str().ok().map(ToOwned::to_owned)
    }
}

impl GitRemote {
    /// `None` for one that git keeps under its URL, and for any other that no setup can name.
    pub fn name(&self) -> Option<&SetupRemoteName> {
        self.name.as_ref()
    }

    pub fn default_branch(&self) -> Option<&str> {
        self.default_branch.as_deref()
    }

    /// `None` if the remote leads to no repository on a host.
    pub fn repository(&self) -> Option<RepositoryUrl> {
        RepositoryUrl::from_remote(&self.url)
    }

    /// The host of an SSH remote as it is written, which can be an alias of an SSH configuration.
    pub fn ssh_host(&self) -> Option<String> {
        RepositoryUrl::ssh_host(&self.url)
    }

    /// The repository of an SSH remote whose host is an alias of `hostname`.
    pub fn repository_at(&self, hostname: &str) -> Option<RepositoryUrl> {
        RepositoryUrl::from_ssh_remote(&self.url, hostname)
    }
}

/// Whether git looks no further up than here. It goes on after a `.git` directory that is no
/// repository, but not after a `.git` file that leads to none.
fn is_repository(directory: &Path) -> bool {
    let dot_git = directory.join(DOT_GIT_DIR);
    dot_git.is_file() || is_git(&dot_git).is_ok() || is_git(directory).is_ok()
}

/// Whether the person may read the configuration that the repository shares with its worktrees.
/// `gix` takes one that they may not for an empty one.
fn may_read_config(repo: &Repository) -> bool {
    fs::File::open(repo.common_dir().join("config"))
        .err()
        .is_none_or(|err| err.kind() == ErrorKind::NotFound)
}

/// The first URL of the remote as it is written, since `gix` gives a host in lower case.
fn fetch_url(config: &File, rules: &Rules, remote: &BStr) -> BString {
    let urls = config
        .raw_values_by("remote", Some(remote), "url")
        .unwrap_or_default();
    // An empty value clears the ones before it, and a remote with no URL is its own.
    let url = urls
        .rsplit(|url| url.is_empty())
        .next()
        .and_then(<[BString]>::first);
    rules.apply(url.map_or(remote, |url| url.as_bstr()))
}

/// The prefix and the base of each `url.<base>.insteadOf`, the longest prefix first.
struct Rules(Vec<(BString, BString)>);

impl Rules {
    fn new(config: &File) -> Self {
        let mut rules = Vec::new();
        for section in config.sections_by_name("url").into_iter().flatten() {
            let Some(base) = section.header().subsection_name() else {
                continue;
            };
            for prefix in section.values("insteadOf") {
                rules.push((prefix, base.to_owned()));
            }
        }
        // The first one of 2 that are equally long goes first.
        rules.sort_by_key(|(prefix, _base)| Reverse(prefix.len()));
        Self(rules)
    }

    /// The URL that git fetches from: the longest prefix that `url` starts with is replaced with its
    /// base.
    fn apply(&self, url: &BStr) -> BString {
        self.0
            .iter()
            .find_map(|(prefix, base)| {
                let rest = url.strip_prefix(prefix.as_slice())?;
                Some([base.as_slice(), rest].concat().into())
            })
            .unwrap_or_else(|| url.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
    };

    use gix::{open::Options, sec::Trust};
    use tempfile::TempDir;

    use super::{GitCheckout, GitCheckoutError, GitRemote, MAX_REMOTES};
    use crate::client::test_git::git;

    /// An empty repository with these git remotes.
    fn repository(remotes: &[(&str, &str)]) -> TempDir {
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

    fn config(directory: &TempDir, key: &str, value: &str) {
        git(directory.path(), &["config", "--add", key, value]);
    }

    fn commit(directory: &Path) {
        git(
            directory,
            &["commit", "--quiet", "--allow-empty", "--message", "root"],
        );
    }

    fn remotes(directory: &Path) -> Vec<GitRemote> {
        GitCheckout::find(directory).unwrap().remotes()
    }

    /// Each remote as `<name> <repository>`, with a `-` for what it does not have.
    fn read(directory: &Path) -> Vec<String> {
        remotes(directory)
            .iter()
            .map(|remote| {
                let name = remote.name().map_or("-", AsRef::as_ref);
                let repository = remote.repository();
                let repository = repository.as_ref().map_or("-", AsRef::as_ref);
                format!("{name} {repository}")
            })
            .collect()
    }

    fn names(directory: &Path) -> Vec<String> {
        remotes(directory)
            .iter()
            .filter_map(|remote| remote.name().map(ToString::to_string))
            .collect()
    }

    fn canonical(path: &Path) -> PathBuf {
        path.canonicalize().unwrap()
    }

    #[test]
    fn upstream_comes_first_and_origin_before_the_others() {
        let directory = repository(&[
            ("ada", "https://github.com/ada/widgets"),
            ("origin", "https://github.com/bob/widgets"),
            ("upstream", "https://github.com/acme/widgets"),
            ("zoe", "https://github.com/zoe/widgets"),
        ]);
        assert_eq!(
            read(directory.path()),
            [
                "upstream https://github.com/acme/widgets",
                "origin https://github.com/bob/widgets",
                "ada https://github.com/ada/widgets",
                "zoe https://github.com/zoe/widgets",
            ]
        );
        // The remote of the branch that is checked out, which has no commit yet
        config(&directory, "branch.work.remote", "zoe");
        assert_eq!(
            names(directory.path()),
            ["upstream", "zoe", "origin", "ada"]
        );
        // The one that the branch is pushed to is not the one that it is of
        config(&directory, "branch.work.pushRemote", "ada");
        assert_eq!(
            names(directory.path()),
            ["upstream", "zoe", "origin", "ada"]
        );
    }

    #[test]
    fn a_checkout_can_have_no_remote() {
        let directory = repository(&[]);
        assert!(remotes(directory.path()).is_empty());
        let outside = tempfile::tempdir().unwrap();
        assert!(matches!(
            GitCheckout::find(outside.path()),
            Err(GitCheckoutError::NotFound)
        ));
    }

    // Kills a setup of the repository around the one that the person is in.
    #[test]
    fn a_repository_that_cannot_be_read_hides_the_one_around_it() {
        let around = repository(&[("origin", "https://github.com/acme/widgets")]);
        let nested = |name: &str| {
            let directory = around.path().join(name);
            fs::create_dir(&directory).unwrap();
            directory
        };
        let sha256 = nested("sha256");
        git(&sha256, &["init", "--quiet", "--object-format=sha256"]);
        let broken = nested("broken");
        git(&broken, &["init", "--quiet"]);
        fs::write(
            broken.join(".git/config"),
            "[remote \"origin\"]\n\tghp_secret",
        )
        .unwrap();
        // As a linked worktree has it whose repository is elsewhere
        let lost = nested("lost");
        fs::write(lost.join(".git"), "gitdir: ../elsewhere\n").unwrap();
        for directory in [sha256, broken, lost] {
            let deeper = directory.join("services");
            fs::create_dir(&deeper).unwrap();
            let error = GitCheckout::find(&deeper).err().unwrap();
            assert!(!format!("{error} {error:?}").contains("ghp_"), "{error:?}");
            let GitCheckoutError::Unreadable(root) = error else {
                panic!("{error:?}");
            };
            assert_eq!(root, directory);
        }

        // Git takes this one for a directory like any other
        let empty = nested("empty");
        fs::create_dir(empty.join(".git")).unwrap();
        assert_eq!(read(&empty), ["origin https://github.com/acme/widgets"]);
    }

    // Kills a repository with no remote and no word about it, where git says that it may not read
    // the configuration.
    #[cfg(unix)]
    #[test]
    fn a_configuration_that_the_person_may_not_read_is_no_empty_one() {
        use std::os::unix::fs::PermissionsExt as _;

        let main = repository(&[("origin", "https://github.com/acme/widgets")]);
        commit(main.path());
        let other = tempfile::tempdir().unwrap();
        let linked = other.path().join("linked");
        let linked_name = linked.to_str().unwrap();
        git(main.path(), &["worktree", "add", "--quiet", linked_name]);
        let config = main.path().join(".git/config");
        let checkouts = [main.path(), linked.as_path()];
        fs::set_permissions(&config, fs::Permissions::from_mode(0o000)).unwrap();
        for directory in checkouts {
            let Err(GitCheckoutError::Unreadable(root)) = GitCheckout::find(directory) else {
                panic!("the person may not read the configuration");
            };
            assert_eq!(root, directory);
        }
        // Git needs none
        fs::remove_file(&config).unwrap();
        for directory in checkouts {
            assert!(remotes(directory).is_empty());
        }
    }

    // Kills an error that a terminal acts on, or that the name of a directory breaks into 2 lines.
    #[test]
    fn an_error_has_the_path_in_visible_text() {
        let path = || PathBuf::from("/tmp/a\u{1b}[31m\nwidgets");
        for error in [
            GitCheckoutError::Unreadable(path()),
            GitCheckoutError::OtherOwner(path()),
        ] {
            let error = error.to_string();
            assert!(error.contains(" at /tmp/a[31m widgets"), "{error}");
            assert!(!error.contains(char::is_control), "{error:?}");
        }
    }

    // Kills a configuration that somebody else wrote and that holds the command for minutes.
    #[test]
    fn at_most_1024_remotes_are_read() {
        let directory = repository(&[]);
        let mut config = fs::read_to_string(directory.path().join(".git/config")).unwrap();
        for index in 0..MAX_REMOTES {
            let url = format!("https://github.com/acme/{index}");
            writeln!(config, "[remote \"r{index:04}\"]\n\turl = {url}").unwrap();
        }
        config.push_str("[remote \"upstream\"]\n\turl = https://github.com/acme/widgets\n");
        fs::write(directory.path().join(".git/config"), config).unwrap();
        let names = names(directory.path());
        assert_eq!(names.len(), MAX_REMOTES);
        assert_eq!(names.first().map(String::as_str), Some("upstream"));
        assert_eq!(names.last().map(String::as_str), Some("r1022"));
    }

    // Kills a proposal without a repository, when git itself refuses to read this one.
    #[test]
    fn a_repository_of_another_user_is_refused() {
        let directory = repository(&[("origin", "https://github.com/acme/widgets")]);
        let open = |options: Options| {
            let options = options.with_trust(Trust::Reduced);
            GitCheckout::new(gix::open_opts(directory.path(), options).unwrap())
        };
        let Err(GitCheckoutError::OtherOwner(root)) = open(Options::isolated()) else {
            panic!("the repository belongs to another user");
        };
        assert_eq!(canonical(&root), canonical(directory.path()));
    }

    #[test]
    fn a_bare_repository_is_its_own_root() {
        let directory = tempfile::tempdir().unwrap();
        git(directory.path(), &["init", "--quiet", "--bare"]);
        git(
            directory.path(),
            &["remote", "add", "origin", "https://github.com/acme/widgets"],
        );
        let checkout = GitCheckout::find(directory.path()).unwrap();
        assert_eq!(canonical(checkout.root()), canonical(directory.path()));
        assert_eq!(
            read(directory.path()),
            ["origin https://github.com/acme/widgets"]
        );
    }

    #[test]
    fn a_linked_worktree_and_a_submodule_have_their_own_root() {
        let main = repository(&[("origin", "https://github.com/acme/widgets")]);
        commit(main.path());
        let other = tempfile::tempdir().unwrap();
        let linked = other.path().join("linked");
        let linked_name = linked.to_str().unwrap();
        git(
            main.path(),
            &["worktree", "add", "--quiet", "-b", "topic", linked_name],
        );
        config(&main, "branch.topic.remote", "origin");
        let nested = linked.join("services/gateway");
        fs::create_dir_all(&nested).unwrap();

        let checkout = GitCheckout::find(&nested).unwrap();
        assert_eq!(canonical(checkout.root()), canonical(&linked));
        assert_eq!(read(&nested), ["origin https://github.com/acme/widgets"]);

        let library = repository(&[]);
        commit(library.path());
        git(
            main.path(),
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "--quiet",
                "add",
                library.path().to_str().unwrap(),
                "library",
            ],
        );
        let submodule = main.path().join("library");
        git(
            &submodule,
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/acme/library",
            ],
        );
        let checkout = GitCheckout::find(&submodule).unwrap();
        assert_eq!(canonical(checkout.root()), canonical(&submodule));
        assert_eq!(read(&submodule), ["origin https://github.com/acme/library"]);
    }

    // `gix` reads an SSH host in lower case, and an SSH configuration is case-sensitive.
    #[test]
    fn an_ssh_host_is_as_it_is_written() {
        let directory = repository(&[
            ("alias", "git@GitHub-Work:acme/widgets"),
            ("web", "https://GitHub.com/acme/gadgets"),
        ]);
        let remotes = remotes(directory.path());
        let [alias, web] = remotes.as_slice() else {
            panic!("the checkout has 2 remotes");
        };
        assert_eq!(alias.ssh_host().as_deref(), Some("GitHub-Work"));
        assert_eq!(
            alias.repository_at("github.com").unwrap().as_ref(),
            "https://github.com/acme/widgets"
        );
        assert_eq!(web.ssh_host(), None);
    }

    #[test]
    fn a_url_is_the_one_that_git_fetches() {
        let directory = repository(&[
            ("a", "gh:acme/widgets"),
            ("b", "gh:acme/internal/widgets"),
            ("c", "https://github.com/acme/first"),
        ]);
        config(&directory, "url.https://github.com/.insteadOf", "gh:");
        config(
            &directory,
            "url.git@host.example:.insteadOf",
            "gh:acme/internal/",
        );
        // Only for a push
        config(
            &directory,
            "url.https://push.example/.pushInsteadOf",
            "https://github.com/",
        );
        config(&directory, "remote.c.url", "https://github.com/acme/second");
        config(
            &directory,
            "remote.c.pushUrl",
            "https://github.com/acme/push",
        );
        assert_eq!(
            read(directory.path()),
            [
                "a https://github.com/acme/widgets",
                "b https://host.example/widgets",
                "c https://github.com/acme/first",
            ]
        );
        for (remote, url) in [
            ("a", "https://github.com/acme/widgets"),
            ("b", "git@host.example:widgets"),
        ] {
            assert_eq!(git(directory.path(), &["remote", "get-url", remote]), url);
        }

        // The first one of 2 that are equally long
        config(&directory, "url.https://later.example/.insteadOf", "gh:");
        assert_eq!(
            read(directory.path()).first().map(String::as_str),
            Some("a https://github.com/acme/widgets")
        );
        assert_eq!(
            git(directory.path(), &["remote", "get-url", "a"]),
            "https://github.com/acme/widgets"
        );

        // An empty value clears the ones before it
        config(&directory, "remote.c.url", "");
        config(&directory, "remote.c.url", "https://github.com/acme/third");
        assert_eq!(
            read(directory.path()).last().map(String::as_str),
            Some("c https://github.com/acme/third")
        );
    }

    // Git keeps a remote under its URL after a partial fetch from that URL.
    #[test]
    fn a_remote_that_is_named_by_its_url_has_no_name() {
        let directory = repository(&[("origin", "https://github.com/ada/widgets")]);
        config(
            &directory,
            "remote.https://ada:secret@github.com/acme/widgets.promisor",
            "true",
        );
        assert_eq!(
            read(directory.path()),
            [
                "origin https://github.com/ada/widgets",
                "- https://github.com/acme/widgets",
            ]
        );
    }

    #[test]
    fn a_remote_without_a_repository_stays_apart() {
        let directory = repository(&[("local", "../widgets")]);
        assert_eq!(read(directory.path()), ["local -"]);
    }

    #[test]
    fn a_default_branch_is_what_the_remote_has_at_its_head() {
        let directory = repository(&[
            ("origin", "https://github.com/acme/widgets"),
            ("up/stream", "https://github.com/ada/widgets"),
            ("zoe", "https://github.com/zoe/widgets"),
        ]);
        commit(directory.path());
        for (remote, branch) in [("origin", "release/1.x"), ("up/stream", "trunk")] {
            let tracking = format!("refs/remotes/{remote}/{branch}");
            git(directory.path(), &["update-ref", &tracking, "HEAD"]);
            let head = format!("refs/remotes/{remote}/HEAD");
            git(directory.path(), &["symbolic-ref", &head, &tracking]);
        }
        let remotes = remotes(directory.path());
        assert_eq!(
            remotes
                .iter()
                .map(GitRemote::default_branch)
                .collect::<Vec<_>>(),
            [Some("release/1.x"), Some("trunk"), None]
        );

        let checkout = GitCheckout::find(directory.path()).unwrap();
        assert!(checkout.has_branch("work"));
        // It is a branch of a remote alone
        assert!(!checkout.has_branch("trunk"));
        git(directory.path(), &["tag", "main"]);
        assert!(!checkout.has_branch("main"));
    }
}
