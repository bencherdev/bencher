# Set Up a Repository: Another CI

Use this file when the CI is neither GitHub Actions nor GitLab CI/CD. Read [setup.md](./setup.md) first: "step 6 of setup.md" means the step there, with its table of values.

This CI signs in to Bencher with a key that the person makes. If `steps` has the step `key`, its `action` says where. If not, ask the person to open `<console>/console/projects/my-project/keys`, where `<console>` is the start of `setup_url`, and to press New key. They store the key in the secrets of their CI, with the name `BENCHER_API_KEY`.

If the person cannot push to the repository or cannot change the secrets of its CI, stop. Somebody who can has to do the setup.

Do steps 1 to 6 of setup.md, and never go to `setup-ci-runner.md`. If the step `baseline` says that the merge makes the baseline, or if the image takes more than 15 minutes to build, write the image files of step 5 and leave step 6 out.

## 7. Write the Jobs

Write 2 jobs into the CI's own file, and keep what is there. For the form of the file, read the guide of [CircleCI](https://bencher.dev/docs/guides/circleci/) or [Buildkite](https://bencher.dev/docs/guides/buildkite/). For any other CI, take the form of its other jobs.

Each job checks the repository out, installs the CLI as in step 1 of setup.md, and has `BENCHER_API_KEY` in its environment. Keep each `&&`, because nothing may be pushed or run after a command that failed. The first one runs on each push to `main`:

```bash
IMAGE="my-project:$(git rev-parse HEAD)"
docker build --file bencher.Dockerfile --tag "registry.bencher.dev/$IMAGE" .
bencher auth docker --project my-project &&
docker push "registry.bencher.dev/$IMAGE" &&
bencher run \
  --project my-project \
  --branch main \
  --hash "$(git rev-parse HEAD)" \
  --threshold-measure latency \
  --threshold-metric typical \
  --threshold-test changepoint \
  --threshold-max-sample-size 64 \
  --threshold-upper-boundary 0.05 \
  --threshold-significance 0.001 \
  --adapter rust_criterion \
  --image "$IMAGE"
```

The second one runs on each pull request from a branch of this repository, except the default branch. It never runs for a fork, whose code could read the key. If your CI cannot tell these apart, leave this job out: no job that has the key runs for pull requests. Tell the person that Bencher then checks only `main`, and do not wait for the step `pull_request`. `$PR_BRANCH` is the variable of your CI that has the name of the pull request's branch:

```bash
IMAGE="my-project:$(git rev-parse HEAD)"
docker build --file bencher.Dockerfile --tag "registry.bencher.dev/$IMAGE" .
bencher auth docker --project my-project &&
docker push "registry.bencher.dev/$IMAGE" &&
bencher run \
  --project my-project \
  --branch "$PR_BRANCH" \
  --hash "$(git rev-parse HEAD)" \
  --start-point main \
  --start-point-reset \
  --threshold-measure latency \
  --threshold-metric typical \
  --threshold-test percentage \
  --threshold-max-sample-size 1 \
  --threshold-upper-boundary 0.05 \
  --error-on-alert \
  --adapter rust_criterion \
  --image "$IMAGE"
```

**If `bare_metal` is `null`, or if the benchmarks cannot run on Bare Metal,** leave out steps 5 and 6, and the first 4 lines of each job. In place of `--image "$IMAGE"`, write `--testbed <name of the runner>`, the `--file` of your harness's page if it has one, and the benchmark command in quotes. In the second job, use `0.20` in place of `0.05`, because the runner is shared.

If `git grep 'bencher run'` finds older jobs of this project, ask the person whether to remove them, because each push would be measured twice.

## 8. Open the Pull Request

Wait until the person says that the key is stored. In the first line, name only the files that you wrote, the CI's file, and your benchmarks:

```bash
git add bencher.Dockerfile bencher.Dockerfile.dockerignore
git commit --message "Set up Bencher"
git push --set-upstream origin bencher
```

Give the person the link that `git push` prints, and ask them to open the pull request.

**If you left step 6 out,** do not wait. The merge makes the baseline. Bencher checks the next pull request. Tell the person, and go to step 9.

Otherwise ask the person to tell you when the job has ended. Then see what was compared:

- **CircleCI and Buildkite:** `bencher init` prints `checked` as done. If `pull_request` is open, the job ran before the pull request was there. Run `git commit --allow-empty --message "Run the benchmarks"` and `git push`, and wait once more.
- **Any other CI:** `pull_request` and `checked` stay open for good, because Bencher does not learn the number of the pull request. Tell the person so. Run `bencher report list my-project --branch bencher --per-page 1 --expand`. The pull request was checked if a `boundary` in `results` has an `upper_limit` or a `lower_limit`.

If the job failed, ask the person for its log, fix the cause, and push again. For an alert, do what step 8 of setup.md says. Then do step 9 of setup.md.
