# CI Integration

To set a repository up from the start, follow [setup.md](./setup.md).

In CI, set `BENCHER_API_KEY` to a **project** API key (`bencher_run_*`) for least
privilege. Create one in the Console, store it as a CI secret, and have the job set
`BENCHER_API_KEY` from that secret in its environment rather than passing `--key`.

Give the two runs different checks:

- **The base branch** has a changepoint model, which finds the steps that no pull request
  check saw. It never fails the job, so leave out `--error-on-alert`. A step becomes a
  changepoint after 5 scans with new data find it. It needs BMF version 1.
- **Each pull request** has its own percentage threshold and `--error-on-alert`. It compares
  with the base branch's results on the same testbed. With no earlier result there, the check
  passes with nothing compared, so run the base branch first.

The pull request's threshold alerts at 20% (`0.20`), because hosted CI runners are shared. On
Bare Metal, use `0.05` (see [thresholds.md](./thresholds.md#choosing-the-boundary)).
Do not clone thresholds with `--start-point-clone-thresholds`: from a base branch with only a
changepoint model, the pull request gets no check. To move a repository that clones, see
[Move from Cloned Thresholds](#move-from-cloned-thresholds).

Every job below needs `BENCHER_API_KEY` in its environment. An API key never goes in
`--token`, which takes a deprecated token and refuses an API key.
In the GitHub Actions examples, `<token>` stands for the workflow's `GITHUB_TOKEN`,
which the step passes to `--github-actions` through its `env:`.
See https://bencher.dev/docs/guides/github-actions/ for the full workflow.

## GitHub Actions (Native)

Bencher has native GitHub Actions support for posting benchmark results
as PR comments.

### Target Branch (runs on push to main)

```yaml
- uses: bencherdev/bencher@main
- run: |
    bencher run \
      --project my-project \
      --branch main \
      --testbed github-actions \
      --adapter rust_criterion \
      --threshold-measure latency \
      --threshold-metric typical \
      --threshold-test changepoint \
      --threshold-max-sample-size 64 \
      --threshold-upper-boundary 0.05 \
      --threshold-significance 0.001 \
      "cargo bench"
```

### Pull Request (runs on PR)

Run the PR workflow on `pull_request` for same-repository PRs only, and never on
`pull_request_target` with secrets.

```yaml
# on: pull_request
benchmark_pr:
  if: github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository
  permissions:
    checks: write
    contents: read
    pull-requests: write
  runs-on: ubuntu-latest
  steps:
    - uses: actions/checkout@v6
    - uses: bencherdev/bencher@main
    - run: |
        bencher run \
          --project my-project \
          --branch "$GITHUB_HEAD_REF" \
          --hash "$HEAD_SHA" \
          --start-point "$GITHUB_BASE_REF" \
          --start-point-hash "$BASE_SHA" \
          --start-point-reset \
          --testbed github-actions \
          --adapter rust_criterion \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test percentage \
          --threshold-max-sample-size 1 \
          --threshold-upper-boundary 0.20 \
          --error-on-alert \
          --github-actions <token> \
          "cargo bench"
      env:
        BASE_SHA: ${{ github.event.pull_request.base.sha }}
        HEAD_SHA: ${{ github.event.pull_request.head.sha }}
```

The sample size of `1` compares the run only with the newest result of the base branch
up to `--start-point-hash`, so an older change on it does not stay in the comparison.
It needs `--start-point` and `--start-point-reset`: without the reset, a second push is compared with the
pull request's own first push. Do not add `--iter` to it: each iteration is checked against the earlier
ones of the same run first, unless `--fold` makes 1 result of them, at BMF version 0.

On a `pull_request` event, `actions/checkout` takes GitHub's merge commit of the PR branch and its base
branch, so the benchmarks measure that merge commit, not the head commit in `--hash`.
`--error-on-alert` fails the job. A failed job blocks a merge only if the repository requires that check.

### PR Comment Options

| Flag | Purpose |
|------|---------|
| `--github-actions <token>` | Enable PR comments (`<token>` is the workflow's `GITHUB_TOKEN`, passed through the step's `env:`) |
| `--ci-only-thresholds` | Only post if a threshold exists for the branch/testbed/measure |
| `--ci-only-on-alert` | Only post when an alert is generated |
| `--ci-id <id>` | Labels the job's Report row in the Project's PR comment, used in place of the project name in the GitHub Check name (`Bencher Report (<id>)`) |
| `--ci-number <n>` | Issue/PR number to post on |

### Bare Metal Without a Waiting Runner (Bencher Plus)

`--detach` with `--github-actions` submits the job with the PR context (repository, head SHA, PR
number, `--ci-id`, `--ci-only-thresholds`, and `--ci-only-on-alert`) and exits. Bencher starts the
GitHub Check, and when the job finishes, completes it and writes the PR comment itself, with its
GitHub App on the project's linked repository. There is no second workflow, and the workflow's
token needs no write access. A user with the Maintainer role on the project, which Organization
Leaders and server admins hold, and push access to the repository links it once in the project's
Settings, under Connections.

Write 2 workflows. The pull request compares with the results of its base branch on the same testbed,
and a bare metal run with no `--testbed` uses its spec's name as the testbed. So the base branch
needs a bare metal run of its own, with a changepoint model:
`--threshold-test changepoint --threshold-max-sample-size 64 --threshold-upper-boundary 0.05 --threshold-significance 0.001`.
Both runs need `--threshold-measure` and `--threshold-metric`.
With only an `ubuntu-latest` run on `main`, the check passes with nothing compared.
Leave `--testbed` out of both.

Each workflow builds the image from its own checkout and tags it with the commit, so a pull request
never benchmarks an old image. The pull request's image is tagged with the head commit and holds GitHub's
merge commit. The build needs a `Dockerfile` committed at the root of the repository:
without one, the job stops before `bencher run`, so write it with the workflows. See
[Writing a Dockerfile](./bare-metal.md#writing-a-dockerfile) for the image, whose entrypoint runs the
benchmarks here. Before the push, log in to `registry.bencher.dev`: the username is the project slug,
and the password is the project's API key. With a user API key, the username is the user's email. The
command is in [Build and Push](./bare-metal.md#build-and-push), and its step needs `BENCHER_API_KEY`
in its `env:`. Leave out the login, the build, and the push only if something else builds and pushes an
image for each commit, and name the image of that commit in `--image`. With a fixed tag, such as `latest`,
the pull request and the base branch can measure the same code, and then no regression shows.

```yaml
# on: push, to main
submit_base_benchmarks:
  permissions:
    contents: read
  runs-on: ubuntu-latest
  steps:
    - uses: actions/checkout@v6
    - uses: bencherdev/bencher@main
    # Log in to registry.bencher.dev here.
    - run: |
        # Needs a `Dockerfile` committed at the root of the repository
        docker build --tag "registry.bencher.dev/my-project:$HEAD_SHA" .
        docker push "registry.bencher.dev/my-project:$HEAD_SHA"
        bencher run \
          --project my-project \
          --branch main \
          --hash "$HEAD_SHA" \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test changepoint \
          --threshold-max-sample-size 64 \
          --threshold-upper-boundary 0.05 \
          --threshold-significance 0.001 \
          --adapter rust_criterion \
          --image "my-project:$HEAD_SHA" \
          --detach \
          --github-actions <token>
      env:
        HEAD_SHA: ${{ github.sha }}
```

```yaml
# on: pull_request
submit_pr_benchmarks:
  if: github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository
  permissions:
    contents: read
  runs-on: ubuntu-latest
  steps:
    - uses: actions/checkout@v6
    - uses: bencherdev/bencher@main
    # Log in to registry.bencher.dev here.
    - run: |
        # Needs a `Dockerfile` committed at the root of the repository
        docker build --tag "registry.bencher.dev/my-project:$HEAD_SHA" .
        docker push "registry.bencher.dev/my-project:$HEAD_SHA"
        bencher run \
          --project my-project \
          --branch "$GITHUB_HEAD_REF" \
          --hash "$HEAD_SHA" \
          --start-point "$GITHUB_BASE_REF" \
          --start-point-hash "$BASE_SHA" \
          --start-point-reset \
          --adapter rust_criterion \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test percentage \
          --threshold-max-sample-size 1 \
          --threshold-upper-boundary 0.05 \
          --image "my-project:$HEAD_SHA" \
          --detach \
          --github-actions <token>
      env:
        BASE_SHA: ${{ github.event.pull_request.base.sha }}
        HEAD_SHA: ${{ github.event.pull_request.head.sha }}
```

`bencher run` fails and no job runs when the server has no GitHub App, the project is unclaimed, or the
project has no connected linked repository for the workflow's repository. This is true for both workflows.
The CLI refuses the run against a server older than v0.6.18.
`--error-on-alert` conflicts with `--detach`: an alert fails the GitHub Check instead.
The check belongs to Bencher's GitHub App, so a required status check must name the app as its source.
If the app's installation has not approved Checks and Pull requests write, the post fails and the
CLI prints the approval link when it sees the failure.
Give each detached job of one PR its own `--ci-id`, so each keeps its own Report row in the PR comment.
Anyone with the project's API key can make Bencher post a check or comment to the linked
repository, so keep the key secret.

### With an API Key

The workflows of [setup.md](./setup.md#7-write-the-workflows) sign in with the project's CI access. To use a
key there, remove `id-token: write`. If nothing is left below `permissions:`, write `permissions: {}`. In each
step that runs `bencher`, set `BENCHER_API_KEY` in its `env:` from the repository secret of the same name.
`bencher auth docker` and `bencher run` read it there.

### On-the-Fly Project Creation

For repos that want benchmarks without pre-creating the Bencher project:
```bash
bencher run --ci-on-the-fly "cargo bench"
```

This needs `BENCHER_API_KEY` set to a user API key: the new project goes under the
user's personal organization. A project API key cannot create a project.

## GitLab CI/CD

GitLab uses `--format html` to capture a report, then posts it as an MR note.
See https://bencher.dev/docs/guides/gitlab-ci-cd/ for the full benchmark jobs.
To set a repository up, follow [setup-gitlab.md](./setup-gitlab.md): the jobs here show the flags alone.

### Target Branch Job

```yaml
benchmark_main:
  stage: benchmark
  rules:
    - if: $CI_COMMIT_BRANCH == "main"
  script:
    - bencher run
        --project my-project
        --branch main
        --testbed gitlab-ci
        --adapter rust_criterion
        --threshold-measure latency
        --threshold-metric typical
        --threshold-test changepoint
        --threshold-max-sample-size 64
        --threshold-upper-boundary 0.05
        --threshold-significance 0.001
        "cargo bench"
```

### Merge Request Jobs

The job that runs MR code saves the report as an artifact; a separate job that
never checks out the MR posts it.
Add `report` after `benchmark` in your `stages:`.

```yaml
benchmark_mr:
  stage: benchmark
  rules:
    # Leaves out an MR from a fork, whose branch can have the name of one of yours.
    - if: $CI_PIPELINE_SOURCE == "merge_request_event" && $CI_MERGE_REQUEST_SOURCE_PROJECT_ID == $CI_MERGE_REQUEST_PROJECT_ID
  script:
    - |
      bencher run \
        --project my-project \
        --branch "$CI_COMMIT_REF_NAME" \
        --start-point "$CI_MERGE_REQUEST_TARGET_BRANCH_NAME" \
        --start-point-hash "$CI_MERGE_REQUEST_DIFF_BASE_SHA" \
        --start-point-reset \
        --start-point-idempotency-key "$CI_PIPELINE_ID" \
        --testbed gitlab-ci \
        --adapter rust_criterion \
        --threshold-measure latency \
        --threshold-metric typical \
        --threshold-test percentage \
        --threshold-max-sample-size 1 \
        --threshold-upper-boundary 0.20 \
        --error-on-alert \
        --quiet \
        --format html \
        "cargo bench" > report.html
  artifacts:
    when: always
    paths:
      - report.html
```

Post it from a `post_mr_report` job in the `report` stage that has the same `if`
and `when: always`, takes `report.html` from `benchmark_mr`
through `dependencies:`, sets `GIT_STRATEGY: none` so it never checks out the MR,
and runs in the `mr-report` environment with `action: prepare`. It exits early when
`report.html` is missing or empty, and otherwise POSTs `report.html` as the note body
to the merge request notes endpoint,
`/api/v4/projects/<project id>/merge_requests/<MR iid>/notes` (`CI_PROJECT_ID` and
`CI_MERGE_REQUEST_IID`, under `CI_API_V4_URL`), with a `PRIVATE-TOKEN` header
carrying `GITLAB_ACCESS_TOKEN`, and fails the job on an HTTP error.

`GITLAB_ACCESS_TOKEN` is a project access token with the `api` scope, stored as a
masked CI/CD variable scoped to the `mr-report` environment, so the job that runs
MR code does not receive it. The built-in `CI_JOB_TOKEN` cannot post MR notes.

`--threshold-metric` names the metric each threshold checks. Give it with every
`--threshold-measure`: without it, the server skips the threshold with a warning, and
nothing ever alerts. Take it from the
adapter's threshold first metric in [local-runs.md](./local-runs.md#adapters)
(`typical` for criterion's terminal output).

## Generic CI (Any Platform)

To set a repository up, follow [setup-other-ci.md](./setup-other-ci.md): the steps here show the flags alone.

The pattern works on any CI platform:

1. Run benchmarks on the target branch (push to main) with a changepoint model
2. Run benchmarks on PRs/MRs with `--start-point`, `--start-point-reset`, a percentage threshold with `--threshold-max-sample-size 1`, and `--error-on-alert`
3. Use `--format html` and post results via the platform's API

Key environment variables to map from your CI platform:
- Current branch name -> `--branch`
- Target/base branch name -> `--start-point`
- Target/base branch commit hash -> `--start-point-hash`

## Branch Management for PRs

When benchmarking a PR/MR branch:
```bash
--branch feature-branch \
--start-point main \
--start-point-hash abc123... \
--start-point-reset
```

- `--start-point-reset`: Reset the branch to its start point. Without it, a second push is compared with the PR's own first push
- `--start-point-idempotency-key`: Share one reset branch head between the parallel jobs of one CI run. GitHub Actions sets it to the workflow run attempt. Elsewhere, use a pipeline ID (ex: `--start-point-idempotency-key "$CI_PIPELINE_ID"`)

## Move from Cloned Thresholds

A repository can still have a percentage or a t-test on its base branch that each pull request
clones. Move in this order, because a pull request that clones from a base branch with only a
changepoint model checks nothing and still passes:

1. In the pull request's run, remove `--start-point-clone-thresholds` and add the percentage group.
2. In the base branch's run, put the changepoint model in place of the old group, and remove
   `--error-on-alert` and `--thresholds-reset`. With `--thresholds-reset`, the first run removes
   the old model at once, before the open pull requests are rebased. Do this in the same commit
   as step 1, or after it.
3. Tell the user to rebase the open pull requests. On GitLab, CircleCI, and Buildkite, a branch
   keeps its old CI configuration, and clones, until then.
4. Remove the old models from the base branch, after the user confirms it. Without
   `--thresholds-reset`, a run does not remove a model that it does not name. List them, and for each
   threshold that has a `model`, remove that model. Its changepoint model stays:
```bash
bencher threshold list my-project --branch main --per-page 255
bencher threshold update my-project <threshold-uuid> --remove-model
```

## Branch Cleanup

Archive stale branches (e.g., when a PR is closed):
```bash
bencher archive --project my-project --branch old-feature-branch
```

Unarchive if needed:
```bash
bencher unarchive --project my-project --branch old-feature-branch
```
