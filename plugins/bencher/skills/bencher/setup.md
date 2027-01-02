# Set Up a Repository

Do these steps in order. They end with a pull request that Bencher has checked.

You do the work. The person approves the setup in the browser, installs the GitHub App, and merges the pull request. Never ask for a key or a token. Never merge the pull request yourself.

When a `bencher` command fails, read the page that its error names after `Docs:`, fix the cause, and run it again.

## 1. Install the CLI

```bash
bencher init --help > /dev/null 2>&1 || curl --proto '=https' --tlsv1.2 -sSfL https://bencher.dev/download/install-cli.sh | sh
export PATH="$HOME/.cargo/bin:$PATH"
bencher init --help > /dev/null
```

If the last line fails after the install, this version of the CLI does not have `bencher init`. Tell the person so, and stop. Make no project and push no image.

If each of your commands starts a new shell, put the `export` line before every command that runs `bencher`. If the person's prompt names another address than `https://bencher.dev`, take the script from that address, and leave out `--proto '=https' --tlsv1.2` if it starts with `http://`. On Windows, see https://bencher.dev/docs/guides/install-cli/.

## 2. Get the Approval

Run the `bencher init` command of the person's prompt, with all its options, in the repository. If the prompt has none, run this. Add `--host <address of the API>` if the person runs a Bencher server of their own:

```bash
bencher init
```

It opens a page in the person's browser, waits, and prints JSON.

- **Exit code 0:** go on.
- **Exit code 3:** do what `next.action` says. If `next.who` is `person`, tell it to the person, with `approve_url`. You can ask for the code that the page shows, because it is not a key. Then run `next.command`.

Now read the JSON:

1. **`docs` is the file for this setup.** If its address does not end with `/setup.md`, run `curl -sSfL <docs>` and follow that file from here on.
2. **`steps` says what is left.** Tell the person the `action` of each open step whose `who` is `person`, and its `url`, or else `setup_url`. Then do the first open step whose `who` is `agent`.
3. **Put your values in place of the examples,** in every command and every file:

| Example | Your value |
|---------|------------|
| `my-project` | `project.slug` |
| `main` | `repository.default_branch` |
| `origin` | the first of `repository.remotes` |
| `bencher init` | `command` |

If `host` is not `https://api.bencher.dev`, add `--host <host>` to every `bencher` command, in the files too, and use `bare_metal.registry` in place of `registry.bencher.dev`. If `projects` has more than 1 project, add the project's name to the branch and to each new file's name.

## 3. Make the Branch

Run `git status --porcelain`. If it prints anything, ask the person what to do with those changes first, because the benchmarks would measure them too. The files of an earlier try of this setup, such as `bencher.Dockerfile`, its ignore file, and the benchmarks that you wrote for it, are no such changes: keep them, and go on.

```bash
git fetch origin
git switch bencher || git switch --no-track --create bencher origin/main
```

If an earlier try made the branch `bencher`, go on with it. Change no product code on it, because the baseline is built from it.

## 4. Find the Benchmarks

Find the benchmarks of the repository and the harness that runs them. Open the harness's page from https://bencher.dev/docs/harnesses/llms.txt. Its section Measures and Metrics has a command. Take these from it: `--adapter`, `--threshold-measure`, `--threshold-metric`, and the benchmark command.

The examples below are for Criterion: `rust_criterion`, `latency`, `typical`, and `cargo bench`. Put yours in their place. If the page's command has `--threshold-lower-boundary`, use that in place of `--threshold-upper-boundary`.

If there are no benchmarks, propose 1 to 3 for the code whose speed matters most. Write them once the person agrees.

Then check 2 limits:

- **The machine.** Bare Metal runs Linux on x86_64, with no GPU and no network. If the benchmarks need anything else, tell the person, and follow [setup-ci-runner.md](./setup-ci-runner.md) from its step 5.
- **The time.** If `plan` is there, a job can last `plan.job_timeout_seconds`. If the benchmarks take longer, run a part of them, and tell the person which part.

## 5. Write the Image

Write `bencher.Dockerfile` at the root of the repository. Leave a `Dockerfile` that is there as it is. Start from the example for your language, or the closest one, in [Writing a Dockerfile](./bare-metal.md#writing-a-dockerfile). The last stage has only what the benchmarks need to run, and its `ENTRYPOINT` runs them all. Beside it, write `bencher.Dockerfile.dockerignore` with `.git`, the build output, such as `target`, and the files that can hold a secret: `**/.env*` and `**/.npmrc`. Add a line for each other file that holds a secret.

Bencher reads what the image prints. If the harness writes its results to a file, let the entrypoint print that file and nothing else, as this one does for pytest-benchmark:

```dockerfile
ENTRYPOINT ["sh", "-c", "pytest --benchmark-json /tmp/results.json benchmarks/ >&2 && cat /tmp/results.json"]
```

Build the image and run it:

```bash
IMAGE="my-project:$(git merge-base HEAD origin/main)"
DOCKER_BUILDKIT=1 docker build --platform linux/amd64 --file bencher.Dockerfile --tag "registry.bencher.dev/$IMAGE" .
docker run --rm --platform linux/amd64 --network none "registry.bencher.dev/$IMAGE"
```

The last command has to print the results of every benchmark. Change the image until it does. If the build takes more than 15 minutes, follow [setup-ci-runner.md](./setup-ci-runner.md) from its step 5.

## 6. Make the Baseline

This runs the image on Bare Metal, for the commit that your branch starts from:

```bash
BASE="$(git merge-base HEAD origin/main)"
bencher auth docker --project my-project &&
docker push "registry.bencher.dev/my-project:$BASE" &&
bencher run \
  --project my-project \
  --branch main \
  --hash "$BASE" \
  --threshold-measure latency \
  --threshold-metric typical \
  --threshold-test changepoint \
  --threshold-max-sample-size 64 \
  --threshold-upper-boundary 0.05 \
  --threshold-significance 0.001 \
  --adapter rust_criterion \
  --image "my-project:$BASE"
```

Keep each `&&`, because nothing may be pushed or run after a command that failed. The last command waits for the results. If your shell stops long commands, run it in the background and read its output. Show the person the results and the link that it prints.

## 7. Write the Workflows

Run `bencher init` again, because the person can have installed the GitHub App by now. Then write these 2 files. In place of `<token>`, write `'${{ secrets.GITHUB_TOKEN }}'` with its quotes.

```yaml title=".github/workflows/base_bare_metal_benchmarks.yml"
name: Bare Metal Base Branch Benchmarks with Bencher

on:
  push:
    branches: main

jobs:
  submit_base_benchmarks:
    name: Submit Base Branch Benchmarks to Bencher Bare Metal
    permissions:
      contents: read
      id-token: write
      checks: write
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: bencherdev/bencher@main
      - name: Build and push the benchmark Image
        env:
          IMAGE: registry.bencher.dev/my-project:${{ github.sha }}
        run: |
          docker build --file bencher.Dockerfile --tag "$IMAGE" .
          bencher auth docker --project my-project
          docker push "$IMAGE"
      - name: Submit base branch benchmarks with Bencher
        run: |
          bencher run \
          --project my-project \
          --branch main \
          --hash '${{ github.sha }}' \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test changepoint \
          --threshold-max-sample-size 64 \
          --threshold-upper-boundary 0.05 \
          --threshold-significance 0.001 \
          --adapter rust_criterion \
          --image 'my-project:${{ github.sha }}' \
          --github-actions <token>
```

```yaml title=".github/workflows/pr_bare_metal_benchmarks.yml"
name: Bare Metal PR Benchmarks with Bencher

on:
  pull_request:
    types: [opened, reopened, edited, synchronize]

jobs:
  submit_pr_benchmarks:
    name: Submit PR Benchmarks to Bencher Bare Metal
    # DO NOT REMOVE: For handling Fork PRs see Pull Requests from Forks
    if: github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && github.head_ref != github.event.repository.default_branch
    permissions:
      contents: read
      id-token: write
      checks: write
      pull-requests: write
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: bencherdev/bencher@main
      - name: Build and push the benchmark Image
        env:
          IMAGE: registry.bencher.dev/my-project:${{ github.event.pull_request.head.sha }}
        run: |
          docker build --file bencher.Dockerfile --tag "$IMAGE" .
          bencher auth docker --project my-project
          docker push "$IMAGE"
      - name: Submit PR Benchmarks with Bencher
        run: |
          bencher run \
          --project my-project \
          --branch "$GITHUB_HEAD_REF" \
          --hash '${{ github.event.pull_request.head.sha }}' \
          --start-point "$GITHUB_BASE_REF" \
          --start-point-hash '${{ github.event.pull_request.base.sha }}' \
          --start-point-reset \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test percentage \
          --threshold-max-sample-size 1 \
          --threshold-upper-boundary 0.05 \
          --error-on-alert \
          --adapter rust_criterion \
          --image 'my-project:${{ github.event.pull_request.head.sha }}' \
          --github-actions <token>
```

- **If `ci.job` is `detach`,** Bencher posts the check itself. Remove `checks: write`, `pull-requests: write`, and `--error-on-alert` from the files. Add the line `--detach \` after each `--image` line.
- **If `ci.access` is `key`, or if it is `none` and the step `key` is there,** change both files as [With an API Key](./ci.md#with-an-api-key) says.
- **If the repository tracks a second long-lived branch, such as `release`,** leave its pull requests out in the `if:` too, as the default branch's are.
- **If `git grep 'bencher run'` finds older jobs of this project,** ask the person whether to remove them, because each push would be measured twice.

## 8. Open the Pull Request

If the step `ci_access` or `key` is open, wait until the person says that it is done. Without it, the job cannot sign in to Bencher. One of the 2 is enough. If the person made a key in place of the CI access, first change both files for a key, as step 7 says.

Add your benchmarks to the first line:

```bash
git add bencher.Dockerfile bencher.Dockerfile.dockerignore .github/workflows/base_bare_metal_benchmarks.yml .github/workflows/pr_bare_metal_benchmarks.yml
git commit --message "Set up Bencher"
git push --set-upstream origin bencher
gh pr create --fill
gh pr checks --watch
bencher init
```

If `gh pr checks` finds no checks yet, run it again.

Without `gh`, give the person the link that `git push` prints, and ask them to open the pull request. Run `bencher init` once a minute until `checked` is done. Then ask the person whether every check has passed.

The setup is finished when every check has passed and `bencher init` prints `checked` as done. If it is not:

- **A job failed:** find its run with `gh run list --branch bencher`, and read its log with `gh run view <id> --log-failed`. Without `gh`, ask the person for the log. Fix the cause and push again.
- **An alert:** this branch changes no product code, so the alert is noise. Measure again once: run `git commit --allow-empty --message "Run the benchmarks"` and `git push`. If it alerts again, tell the person by how much the results move, and stop.
- **Anything else:** do the `action` of the open step.

## 9. Hand Over

Give the person the link to the pull request. Say what was measured, on which machine, and what the check says. Name each step that still waits for them. Then ask them to merge the pull request.
