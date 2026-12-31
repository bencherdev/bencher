//! The repository and the pull request that a run in CI sends in its run context.

use super::{
    ATTEMPTS, CheckRuns, GitHub, GitHubApi, HEAD_SHA, JobRead, PROJECT, Run, StandIn, VersionRead,
    bencher_run_in, pull_request, push, workflow_run,
};

const REPOSITORY: &str = "bencher.dev/v0/ci/repository";
const PULL_REQUEST: &str = "bencher.dev/v0/ci/pull_request";
const REPOSITORY_ENV: [(&str, &str); 2] = [
    ("GITHUB_SERVER_URL", "https://github.example"),
    ("GITHUB_REPOSITORY", "owner/repo"),
];
const FROM_GITHUB: Option<&str> = Some("https://github.example/owner/repo");

fn run_in(github: Option<&GitHub>, env: &[(&str, &str)], args: &[&str]) -> Run {
    let run = bencher_run_in(
        StandIn {
            job_read: JobRead::NotFound,
            version: VersionRead::Current,
            check_runs: CheckRuns::Create,
        },
        github,
        env,
        &[&ATTEMPTS[..], &PROJECT, args].concat(),
    );
    run.assert_success();
    run
}

const CIRCLECI: [(&str, &str); 3] = [
    ("CIRCLECI", "true"),
    ("CIRCLE_REPOSITORY_URL", "git@github.example:owner/repo.git"),
    (
        "CIRCLE_PULL_REQUEST",
        "https://github.example/owner/repo/pull/8",
    ),
];
const BUILDKITE: [(&str, &str); 3] = [
    ("BUILDKITE", "true"),
    (
        "BUILDKITE_REPO",
        "https://ada:secret@github.example/owner/repo.git",
    ),
    ("BUILDKITE_PULL_REQUEST", "9"),
];

const LOCAL: [&str; 2] = ["--file", "Cargo.toml"];
const REMOTE: [&str; 3] = ["--image", "alpine:3.18", "--detach"];

#[track_caller]
fn assert_sent(run: &Run, repository: Option<&str>, pull_request: Option<&str>) {
    let sent = run.body("POST", "/v0/run");
    let value = |key| sent.get("context")?.get(key)?.as_str();
    assert_eq!(value(REPOSITORY), repository, "{sent}");
    assert_eq!(value(PULL_REQUEST), pull_request, "{sent}");
}

// Kills: a run that sends its repository or number only with `--github-actions`, a number other than
// the event's, one from an event that is for no pull request, and a remote run that sends neither.
#[test]
fn a_run_in_github_actions_names_its_repository_and_pull_request() {
    for kind in [&LOCAL[..], &REMOTE] {
        for (github, number) in [
            (pull_request(GitHubApi::Unset), Some("7")),
            (
                GitHub {
                    event_name: "pull_request_target",
                    ..pull_request(GitHubApi::Unset)
                },
                Some("7"),
            ),
            (push(GitHubApi::Unset), None),
            (workflow_run(GitHubApi::Unset), None),
        ] {
            let run = run_in(Some(&github), &REPOSITORY_ENV, kind);
            assert_sent(&run, FROM_GITHUB, number);
        }
    }
}

// Kills: a slash at the end of the server's URL that gives the repository another URL.
#[test]
fn a_slash_after_the_server_changes_no_repository() {
    let [_, repository] = REPOSITORY_ENV;
    let env = [("GITHUB_SERVER_URL", "https://github.example/"), repository];
    let run = run_in(Some(&push(GitHubApi::Unset)), &env, &LOCAL);
    assert_sent(&run, FROM_GITHUB, None);
}

// Kills: `--ci-number` that loses to the event's number, or that a `workflow_run`, whose event names
// no number, goes without.
#[test]
fn a_ci_number_names_the_pull_request() {
    let flags = ["--github-actions", "token", "--ci-number", "42"];
    for github in [
        pull_request(GitHubApi::StandIn),
        workflow_run(GitHubApi::StandIn),
    ] {
        let run = run_in(
            Some(&github),
            &REPOSITORY_ENV,
            &[&LOCAL[..], &flags].concat(),
        );
        assert_sent(&run, FROM_GITHUB, Some("42"));
    }
}

// Kills: a run that fails, or prints, because a container without the event file or the server's URL
// cannot name what it runs for.
#[test]
fn a_run_goes_on_without_what_its_ci_does_not_say() {
    let actions = ("GITHUB_ACTIONS", "true");
    let [server_url, repository] = REPOSITORY_ENV;
    let event_name = ("GITHUB_EVENT_NAME", "pull_request");
    let event_path = ("GITHUB_EVENT_PATH", "/no/such/event.json");
    for (env, sent) in [
        (&[actions][..], None),
        (&[actions, server_url], None),
        (&[actions, repository], None),
        (&[actions, server_url, ("GITHUB_REPOSITORY", "")], None),
        (&[actions, server_url, repository, event_name], FROM_GITHUB),
        (
            &[actions, server_url, repository, event_name, event_path],
            FROM_GITHUB,
        ),
    ] {
        let run = run_in(None, env, &LOCAL);
        assert_sent(&run, sent, None);
        assert!(!run.stderr().contains("GitHub"), "{}", run.stderr());
    }
}

// Kills: a run that takes a variable of a CI for a run in that CI, as a developer's shell can have one.
#[test]
fn a_run_outside_ci_names_no_repository() {
    let [server_url, repository] = REPOSITORY_ENV;
    let gitlab = [
        ("CI_PROJECT_URL", "https://gitlab.example/group/project"),
        ("CI_MERGE_REQUEST_IID", "3"),
    ];
    let [_, circleci @ ..] = CIRCLECI;
    let [_, buildkite @ ..] = BUILDKITE;
    let env = [
        &[server_url, repository][..],
        &gitlab,
        &circleci,
        &buildkite,
    ]
    .concat();
    assert_sent(&run_in(None, &env, &LOCAL), None, None);
    // Another CI, whose variables nobody knows
    let jenkins = [
        ("CI", "true"),
        ("JENKINS_URL", "https://ci.example"),
        ("GIT_URL", "https://git.example/owner/repo"),
        ("CHANGE_ID", "9"),
    ];
    assert_sent(&run_in(None, &jenkins, &LOCAL), None, None);
    assert_sent(&run_in(None, &[], &LOCAL), None, None);
}

// Kills: a merge request named by its ID in the whole of GitLab, and a branch pipeline that names one.
#[test]
fn a_run_in_gitlab_names_its_project_and_merge_request() {
    let gitlab = [
        ("GITLAB_CI", "true"),
        ("CI_PROJECT_URL", "https://gitlab.example/group/project"),
        ("CI_MERGE_REQUEST_ID", "9001"),
        ("CI_COMMIT_SHA", HEAD_SHA),
    ];
    let repository = Some("https://gitlab.example/group/project");
    assert_sent(&run_in(None, &gitlab, &LOCAL), repository, None);
    let merge_request = [&gitlab[..], &[("CI_MERGE_REQUEST_IID", "3")]].concat();
    for kind in [&LOCAL[..], &REMOTE] {
        assert_sent(&run_in(None, &merge_request, kind), repository, Some("3"));
    }
}

// Kills: a setup that stops at its baseline because its CI does not say which pull request ran, a
// build of a branch that names one, and a repository's address that keeps a credential or that no
// browser opens.
#[test]
fn a_run_in_circleci_or_buildkite_names_its_repository_and_pull_request() {
    for (ci, number) in [(CIRCLECI, "8"), (BUILDKITE, "9")] {
        for kind in [&LOCAL[..], &REMOTE] {
            assert_sent(&run_in(None, &ci, kind), FROM_GITHUB, Some(number));
        }
        let [is_ci, _, pull_request] = ci;
        for remote in [
            "https://github.example/owner/repo",
            "https://token@github.example/owner/repo.git",
            "ssh://git@github.example/owner/repo.git",
            "git@github.example:owner/repo.git",
        ] {
            let ci = [is_ci, (ci[1].0, remote), pull_request];
            let run = run_in(None, &ci, &LOCAL);
            assert_sent(&run, FROM_GITHUB, Some(number));
        }
        // The variable is there with no address, or with one that is no repository
        for remote in ["", "/srv/git/repo"] {
            let ci = [is_ci, (ci[1].0, remote), pull_request];
            assert_sent(&run_in(None, &ci, &LOCAL), None, Some(number));
        }
        for none in ["", "false"] {
            let ci = [is_ci, ci[1], (pull_request.0, none)];
            assert_sent(&run_in(None, &ci, &LOCAL), FROM_GITHUB, None);
        }
        assert_sent(&run_in(None, &ci[..2], &LOCAL), FROM_GITHUB, None);
        // A shell that says no
        let off = [(is_ci.0, "false"), ci[1], pull_request];
        assert_sent(&run_in(None, &off, &LOCAL), None, None);
    }
}
