# Set Up a Repository: GitLab CI/CD

Use this file when the repository is on GitLab. Read [setup.md](./setup.md) first: "step 6 of setup.md" means the step there, with its table of values.

GitLab signs in to Bencher with a key that the person makes. Tell the person to press Create key at `setup_url`, and to run the command that the page shows, in their own terminal. It stores the key as the CI/CD variable `BENCHER_API_KEY`.

Without `glab`, or if the page shows no command, the person adds it on GitLab, in the project's Settings, under CI/CD, Variables, with the key `BENCHER_API_KEY`. They mask it, and they leave Protect variable off: a merge request from a branch that is not protected gets no protected variable.

GitLab runs the pipeline of a merge request from a fork in the fork's project, with no key. But a member can start one in this project. It runs the fork's own `.gitlab-ci.yml` with this project's variables, the key among them. Tell the person to read the fork's changes first.

Do steps 1 to 6 of setup.md, and never go to `setup-ci-runner.md`. If the step `baseline` says that the merge makes the baseline, or if the image takes more than 15 minutes to build, write the image files of step 5 and leave step 6 out.

If `bare_metal` is `null`, or if the benchmarks cannot run on Bare Metal, leave steps 5 and 6 out. In step 7, write the first job of each of the sections Target Branch and Merge Requests of https://bencher.dev/docs/guides/gitlab-ci-cd/. Put in your slug, your benchmark command, and your options. Give both jobs the same `image`, with the tools of your harness, and that name as `--testbed`.

## 7. Write the Jobs

Add this to `.gitlab-ci.yml`, and keep what is there. If the file has `stages:`, give each of the 2 jobs a `stage:` of that list. If you took the install script from another address in step 1, use the same command here too:

```yaml title=".gitlab-ci.yml"
.bencher:
  image: debian:bookworm-slim
  services: ["docker:28-dind"]
  variables:
    DOCKER_HOST: tcp://docker:2376
    DOCKER_TLS_CERTDIR: /certs
    DOCKER_TLS_VERIFY: "1"
    DOCKER_CERT_PATH: /certs/client
  before_script:
    - apt-get update && apt-get install --yes ca-certificates curl docker.io
    - curl --proto '=https' --tlsv1.2 -sSfL https://bencher.dev/download/install-cli.sh | sh
    - export PATH="$HOME/.cargo/bin:$PATH"
    - export IMAGE="my-project:$CI_COMMIT_SHA"
    - bencher auth docker --project my-project
    - docker build --file bencher.Dockerfile --tag "registry.bencher.dev/$IMAGE" .
    - docker push "registry.bencher.dev/$IMAGE"

benchmark_target_branch:
  rules:
    - if: $CI_COMMIT_BRANCH == "main" && $CI_PIPELINE_SOURCE == "push"
      when: always
  extends: .bencher
  script:
    - |
      bencher run \
      --project my-project \
      --branch main \
      --threshold-measure latency \
      --threshold-metric typical \
      --threshold-test changepoint \
      --threshold-max-sample-size 64 \
      --threshold-upper-boundary 0.05 \
      --threshold-significance 0.001 \
      --adapter rust_criterion \
      --image "$IMAGE"

benchmark_mr_branch:
  rules:
    - if: $CI_PIPELINE_SOURCE == "merge_request_event" && $CI_MERGE_REQUEST_SOURCE_PROJECT_ID == $CI_MERGE_REQUEST_PROJECT_ID && $CI_COMMIT_REF_NAME != $CI_DEFAULT_BRANCH
      when: always
  extends: .bencher
  script:
    - |
      bencher run \
      --project my-project \
      --branch "$CI_COMMIT_REF_NAME" \
      --start-point "$CI_MERGE_REQUEST_TARGET_BRANCH_NAME" \
      --start-point-hash "$CI_MERGE_REQUEST_DIFF_BASE_SHA" \
      --start-point-reset \
      --start-point-idempotency-key "$CI_PIPELINE_ID" \
      --threshold-measure latency \
      --threshold-metric typical \
      --threshold-test percentage \
      --threshold-max-sample-size 1 \
      --threshold-upper-boundary 0.05 \
      --error-on-alert \
      --adapter rust_criterion \
      --image "$IMAGE"
```

If the repository tracks a second long-lived branch, such as `release`, leave its merge requests out in the `if:` of `benchmark_mr_branch` too, as the default branch's are.

If `git grep 'bencher run'` finds older jobs of this project, ask the person whether to remove them, because each push would be measured twice.

## 8. Open the Merge Request

Wait until the person says that the key is stored. In the first line, name only the files that you wrote, and your benchmarks:

```bash
git add bencher.Dockerfile bencher.Dockerfile.dockerignore .gitlab-ci.yml
git commit --message "Set up Bencher"
git push --set-upstream origin bencher
glab mr create --fill --yes
glab ci status --live
bencher init
```

If GitLab refuses the push, stop. Somebody who can push has to do the setup.

Without `glab`, give the person the link that `git push` prints, and ask them to open the merge request. Run `bencher init` once a minute until `checked` is done. Then ask the person whether the pipeline has passed.

**If you left step 6 out,** do not wait. The merge makes the baseline. Bencher checks the next merge request. Tell the person, and go to step 9.

Otherwise the setup is finished when the pipeline has passed and `bencher init` prints `checked` as done. If it is not:

- **The job failed:** read its log with `glab ci trace benchmark_mr_branch`, or ask the person for it. If the log says that the run has no credential, the variable is not there or it is protected. Fix the cause and push again.
- **An alert:** do what step 8 of setup.md says. Do not retry the job: Bencher would compare it with this merge request's own first result.
- **Anything else:** do the `action` of the open step.

Then do step 9 of setup.md, with the merge request.
