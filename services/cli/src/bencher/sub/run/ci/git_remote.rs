//! The CIs that name a job's repository by its git remote, and not by its page.

use bencher_json::RepositoryUrl;

use super::{CiOrigin, env_var, is_true};

// https://circleci.com/docs/reference/variables/#built-in-environment-variables
const CIRCLECI: &str = "CIRCLECI";
const CIRCLE_REPOSITORY_URL: &str = "CIRCLE_REPOSITORY_URL";
const CIRCLE_PULL_REQUEST: &str = "CIRCLE_PULL_REQUEST";

// https://buildkite.com/docs/pipelines/configure/environment-variables
const BUILDKITE: &str = "BUILDKITE";
const BUILDKITE_REPO: &str = "BUILDKITE_REPO";
const BUILDKITE_PULL_REQUEST: &str = "BUILDKITE_PULL_REQUEST";

pub(super) fn origin() -> Option<CiOrigin> {
    circleci().or_else(buildkite)
}

fn circleci() -> Option<CiOrigin> {
    is_true(CIRCLECI).then(|| CiOrigin {
        repository: web_url(CIRCLE_REPOSITORY_URL),
        // The page of the pull request
        pull_request: env_var(CIRCLE_PULL_REQUEST)
            .and_then(|url| url.rsplit_once('/')?.1.parse().ok()),
    })
}

fn buildkite() -> Option<CiOrigin> {
    is_true(BUILDKITE).then(|| CiOrigin {
        repository: web_url(BUILDKITE_REPO),
        // `false` in the build of a branch
        pull_request: env_var(BUILDKITE_PULL_REQUEST).and_then(|number| number.parse().ok()),
    })
}

/// The web URL of the git remote in this variable, which can be an SSH address or have a credential.
fn web_url(variable: &str) -> Option<String> {
    RepositoryUrl::from_remote(&env_var(variable)?).map(Into::into)
}
