# CI Integration

To set a repository up from the start, follow [setup.md](./setup.md). In GitHub Actions, a job needs
no API key: the project gives the repository CI access, and the job has `id-token: write`. In every
other CI, set `BENCHER_API_KEY` to a **project** API key (`bencher_run_*`), which the person creates in
the Console and stores as a CI secret.

`id-token: write` lets any code in the job ask GitHub for a token for any service that trusts the
repository. So no job that has it runs the repository's code: one job runs the benchmarks, and a second
job sends the results. `docker build` is fine, because the build does not see the token. Bencher refuses
the token of `pull_request_target` and `issue_comment` (`ci_event_refused`).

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

The GitLab jobs below need `BENCHER_API_KEY` in their environment. A key goes before CI access, so a
workflow that has one needs no change. An API key never goes in
`--token`, which takes a deprecated token and refuses an API key.
In the GitHub Actions examples, `<token>` stands for the workflow's `GITHUB_TOKEN`, as the expression
`${{ secrets.GITHUB_TOKEN }}` in single quotes.
See https://bencher.dev/docs/guides/github-actions/ for the full workflow.

## GitHub Actions (Native)

Bencher has native GitHub Actions support for posting benchmark results
as PR comments.

### Target Branch (runs on push to main)

```yaml title=".github/workflows/base_benchmarks.yml"
name: Base Branch Benchmarks with Bencher

on:
  push:
    branches: main

jobs:
  run_base_benchmarks:
    name: Run Base Branch Benchmarks
    permissions:
      contents: read
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - name: Run the benchmarks
        run: cargo bench > benchmark_results.txt
      - uses: actions/upload-artifact@v7
        with:
          name: benchmark-results
          path: benchmark_results.txt
          if-no-files-found: error

  track_base_benchmarks:
    name: Track Base Branch Benchmarks with Bencher
    needs: run_base_benchmarks
    # `id-token: write` signs this job in to Bencher, so it runs none of your code.
    permissions:
      checks: write
      id-token: write
    runs-on: ubuntu-latest
    steps:
      - uses: actions/download-artifact@v8
        with:
          name: benchmark-results
      - uses: bencherdev/bencher@main
      # Finds a step after the merge. It never fails this job.
      - name: Track base branch benchmarks with Bencher
        run: |
          bencher run \
          --project my-project \
          --branch main \
          --hash '${{ github.sha }}' \
          --testbed ubuntu-latest \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test changepoint \
          --threshold-max-sample-size 64 \
          --threshold-upper-boundary 0.05 \
          --threshold-significance 0.001 \
          --adapter rust_criterion \
          --github-actions <token> \
          --file benchmark_results.txt
```

### Pull Request (runs on PR)

Run the PR workflow on `pull_request` for same-repository PRs only, and never on
`pull_request_target` with secrets. Leave out a pull request from the default branch into another one:
its run would start the default branch's history again. Do the same for any other long-lived branch.

```yaml title=".github/workflows/pr_benchmarks.yml"
name: PR Benchmarks with Bencher

on:
  pull_request:
    types: [opened, reopened, edited, synchronize]

jobs:
  run_pr_benchmarks:
    name: Run PR Benchmarks
    # DO NOT REMOVE: For handling Fork PRs see Pull Requests from Forks
    if: github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && github.head_ref != github.event.repository.default_branch
    permissions:
      contents: read
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - name: Run the benchmarks
        run: cargo bench > benchmark_results.txt
      - uses: actions/upload-artifact@v7
        with:
          name: benchmark-results
          path: benchmark_results.txt
          if-no-files-found: error

  track_pr_benchmarks:
    name: Track PR Benchmarks with Bencher
    needs: run_pr_benchmarks
    # `id-token: write` signs this job in to Bencher, so it runs none of your code.
    permissions:
      checks: write
      id-token: write
      pull-requests: write
    runs-on: ubuntu-latest
    steps:
      - uses: actions/download-artifact@v8
        with:
          name: benchmark-results
      - uses: bencherdev/bencher@main
      # Alerts at 0.20: this runner is shared. On Bare Metal, use 0.05.
      - name: Track PR Benchmarks with Bencher
        run: |
          bencher run \
          --project my-project \
          --branch "$GITHUB_HEAD_REF" \
          --hash '${{ github.event.pull_request.head.sha }}' \
          --start-point "$GITHUB_BASE_REF" \
          --start-point-hash '${{ github.event.pull_request.base.sha }}' \
          --start-point-reset \
          --testbed ubuntu-latest \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test percentage \
          --threshold-max-sample-size 1 \
          --threshold-upper-boundary 0.20 \
          --error-on-alert \
          --adapter rust_criterion \
          --github-actions <token> \
          --file benchmark_results.txt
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
| `--github-actions <token>` | Enable PR comments (`<token>` is the workflow's `GITHUB_TOKEN`) |
| `--ci-only-thresholds` | Only post if a threshold exists for the branch/testbed/measure |
| `--ci-only-on-alert` | Only post when an alert is generated |
| `--ci-id <id>` | Labels the job's Report row in the Project's PR comment, used in place of the project name in the GitHub Check name (`Bencher Report (<id>)`) |
| `--ci-number <n>` | Issue/PR number to post on |

### Bare Metal (Bencher Plus)

Step 7 of [setup.md](./setup.md#7-write-the-workflows) has the 2 whole workflows, which wait for the
result, and says what changes when Bencher posts it.

`--detach` with `--github-actions` submits the job with the PR context (repository, head SHA, PR
number, `--ci-id`, `--ci-only-thresholds`, and `--ci-only-on-alert`) and exits. Bencher starts the
GitHub Check, and when the job finishes, completes it and writes the PR comment itself, with its
GitHub App on the project's linked repository. There is no second workflow, and the workflow's
token needs no write access. A user with the Maintainer role on the project, which Organization
Leaders and server admins hold, and push access to the repository links it once in the project's
Settings, under Connections. CI access is separate from this link: the press that links the
repository also gives it.

Write 2 workflows. The pull request compares with the results of its base branch on the same testbed,
and a bare metal run with no `--testbed` uses its spec's name as the testbed. So the base branch
needs a bare metal run of its own, with a changepoint model:
`--threshold-test changepoint --threshold-max-sample-size 64 --threshold-upper-boundary 0.05 --threshold-significance 0.001`.
Both runs need `--threshold-measure` and `--threshold-metric`.
With only an `ubuntu-latest` run on `main`, the check passes with nothing compared.
Leave `--testbed` out of both.

Each workflow builds the image from its own checkout and tags it with the commit. With a fixed tag, such
as `latest`, both runs can measure the same code, and then no regression shows.

`bencher run` fails and no job runs when the server has no GitHub App, the project is unclaimed, or the
project has no connected linked repository for the workflow's repository. This is true for both workflows.
The CLI refuses the run against a server older than v0.6.18.
`--error-on-alert` conflicts with `--detach`: an alert fails the GitHub Check instead.
The check belongs to Bencher's GitHub App, so a required status check must name the app as its source.
If the app's installation has not approved Checks and Pull requests write, the post fails and the
CLI prints the approval link when it sees the failure.
Give each detached job of one PR its own `--ci-id`, so each keeps its own Report row in the PR comment.
Any job of the linked repository, and anyone with a key of the project, can make Bencher post a check
or a comment there.

### With an API Key

Remove `id-token: write`. If nothing is left below `permissions:`, write `permissions: {}`. In each step
that runs `bencher`, set `BENCHER_API_KEY` in its `env:` from the repository secret of the same name.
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
    # Leaves out an MR from a fork, whose branch can have the name of one of yours, and one from
    # the default branch, whose run would start its history again.
    - if: $CI_PIPELINE_SOURCE == "merge_request_event" && $CI_MERGE_REQUEST_SOURCE_PROJECT_ID == $CI_MERGE_REQUEST_PROJECT_ID && $CI_COMMIT_REF_NAME != $CI_DEFAULT_BRANCH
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
`report.html` is missing or empty. It fails when `grep -q '^[[:space:]]*/' report.html` finds a line
that starts with `/`, which GitLab would run as a quick action, such as `/close`. Bencher's
own HTML has no such line. Otherwise it POSTs `report.html` as the note body to the merge request
notes endpoint,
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
