# Set Up a Repository: the Baseline in CI

Use this file with GitHub Actions when this machine cannot make the baseline. Read [setup.md](./setup.md) first: "step 4 of setup.md" means the step there, with its table of values.

First find your way. You need it in each step:

- **Bare Metal:** Docker does not work on this machine, or the build takes too long. CI builds the image.
- **CI runner:** `bare_metal` is `null`, or the benchmarks need another system than Linux on x86_64, a GPU, or the network. CI runs the benchmarks on its own machine.

Do steps 1 to 4 of setup.md. Then go on here.

## 5. Choose the Image or the Runner

- **Bare Metal:** write the 2 image files of step 5 of setup.md. Do not build them here.
- **CI runner:** choose the runner that the benchmarks need, such as `ubuntu-24.04-arm`. Put it in 2 places in every file below: `runs-on` of the job that runs the benchmarks, and `--testbed`. Both the baseline and the pull request need the same `--testbed`, or Bencher compares nothing.

## 6. Make the Baseline

Write `.github/workflows/bencher_baseline.yml`. It runs only in the pull request of the branch `bencher`. If your branch has another name, change it in the `if:`.

**Bare Metal:**

```yaml
name: Bencher Baseline

on: pull_request

jobs:
  bencher_baseline:
    if: github.event.pull_request.head.repo.full_name == github.repository && github.head_ref == 'bencher'
    permissions:
      contents: read
      id-token: write
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: bencherdev/bencher@main
      - env:
          IMAGE: my-project:${{ github.event.pull_request.base.sha }}
        run: |
          docker build --file bencher.Dockerfile --tag "registry.bencher.dev/$IMAGE" .
          bencher auth docker --project my-project
          docker push "registry.bencher.dev/$IMAGE"
          bencher run \
          --project my-project \
          --branch main \
          --hash '${{ github.event.pull_request.base.sha }}' \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test changepoint \
          --threshold-max-sample-size 64 \
          --threshold-upper-boundary 0.05 \
          --threshold-significance 0.001 \
          --adapter rust_criterion \
          --image "$IMAGE"
```

**CI runner:** in the first job, put the steps of the first job of `base_benchmarks.yml` on your harness's page. They install the harness, run it, and upload its results. In the last line, use the page's `--file`.

```yaml
name: Bencher Baseline

on: pull_request

jobs:
  run_bencher_baseline:
    if: github.event.pull_request.head.repo.full_name == github.repository && github.head_ref == 'bencher'
    permissions:
      contents: read
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - run: cargo bench > benchmark_results.txt
      - uses: actions/upload-artifact@v7
        with:
          name: benchmark-results
          path: benchmark_results.txt
          if-no-files-found: error

  bencher_baseline:
    needs: run_bencher_baseline
    permissions:
      id-token: write
    runs-on: ubuntu-latest
    steps:
      - uses: actions/download-artifact@v8
        with:
          name: benchmark-results
      - uses: bencherdev/bencher@main
      - run: |
          bencher run \
          --project my-project \
          --branch main \
          --hash '${{ github.event.pull_request.base.sha }}' \
          --testbed ubuntu-latest \
          --threshold-measure latency \
          --threshold-metric typical \
          --threshold-test changepoint \
          --threshold-max-sample-size 64 \
          --threshold-upper-boundary 0.05 \
          --threshold-significance 0.001 \
          --adapter rust_criterion \
          --file benchmark_results.txt
```

If `ci.access` is `key`, or if it is `none` and the step `key` is there, change the file as [With an API Key](./ci.md#with-an-api-key) says. If the step `ci_access` or `key` is open, wait until the person says that it is done. One of the 2 is enough. If the person made a key in place of the CI access, the file needs the change for a key too.

Add the image files and your benchmarks to the first line. Write no other workflow of Bencher yet:

```bash
git add .github/workflows/bencher_baseline.yml
git commit --message "Make the Bencher baseline"
git push --set-upstream origin bencher
gh pr create --title "Set up Bencher" --body "Bencher checks the benchmarks of each pull request."
gh pr checks --watch
bencher init
```

Without `gh`, the person opens the pull request from the link that `git push` prints, and you run `bencher init` once a minute.

Go on when `bencher init` prints `baseline` as done. If the job fails, do what step 8 of setup.md says.

## 7. Write the Workflows

Remove the baseline job. On `main` it would store the code of a pull request as the baseline:

```bash
git rm .github/workflows/bencher_baseline.yml
```

- **Bare Metal:** do step 7 of setup.md.
- **CI runner:** write `base_benchmarks.yml` and `pr_benchmarks.yml` as your harness's page has them. Put your project's slug in place of `project-abc4567-wxyz123456789`, and your runner in the 2 places of step 5. If `ci.access` is `key`, or if it is `none` and the step `key` is there, change them as With an API Key says.

## 8. Check the Pull Request

The pull request is open, so push to it. Name your 2 workflow files in the first line:

```bash
git add .github/workflows/base_benchmarks.yml .github/workflows/pr_benchmarks.yml
git commit --message "Set up Bencher"
git push
gh pr checks --watch
bencher init
```

This push is compared with the baseline. The rest is step 8 of setup.md, below its commands. Then do step 9 of setup.md.
