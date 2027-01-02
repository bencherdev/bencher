# Bare Metal Benchmarks (Bencher Plus)

Run benchmarks on dedicated hardware with isolated Firecracker VMs,
eliminating noisy-neighbor effects from shared CI runners.

## Quick Start

Every example here assumes that the CLI is signed in
(see [Authentication](./SKILL.md#authentication)).

The simplest bare metal run uses the `bencher` CLI image and its built-in noise
measurement tool. `--image` runs an image from the Bencher registry, whose
repository is the project's slug, so push the CLI image there first:
```bash
docker pull --platform linux/amd64 ghcr.io/bencherdev/bencher:latest
docker tag ghcr.io/bencherdev/bencher:latest registry.bencher.dev/my-project:latest
docker push registry.bencher.dev/my-project:latest
bencher run --project my-project --image my-project:latest noise --format json
```

This submits a job that runs `bencher noise --format json` (the image's entrypoint
is `bencher`) on dedicated hardware and reports back environment noise metrics.
A command after `--image` goes to the image's entrypoint as its arguments. When the
entrypoint already runs the benchmarks, leave the command out.
For a claimed project, sign Docker in before the push (see
[Build and Push](#build-and-push)).

## Available Specs (Bencher Cloud)

See: https://bencher.dev/docs/reference/cli/run/#--spec

| Name | Slug | OS | Arch | Sandbox | CPU | Memory | Disk | Network |
|------|------|----|------|---------|-----|--------|------|---------|
| Intel v1 | `intel-v1` | Linux | x86_64 | Firecracker | 4 | 48.0 GiB | 128.0 GiB | No |

Specify with `--spec`:
```bash
bencher run --project my-project --image my-project:latest --spec intel-v1
```

## Workflow

1. Build an OCI image containing your benchmark suite
2. Push it to the Bencher registry (`registry.bencher.dev/<project>`; on Bencher
   Self-Hosted, the API server's host, such as `localhost:6610/<project>`), the only
   registry `--image` pulls from
3. Submit with `bencher run --project <project> --image <ref>`

### Writing a Dockerfile

The image must contain everything needed to run benchmarks, and no secret. Beside the `Dockerfile`,
write a `.dockerignore` with `.git`, the build output, such as `target`, `**/.env*`, and `**/.npmrc`.
Add a line for each other file that holds a secret.
Commit the `Dockerfile` at the root of the repository, where a CI workflow's `docker build` looks for it.
If the repository has a `Dockerfile` or a `.dockerignore` of its own there, leave both as they are. Write
`bencher.Dockerfile` and `bencher.Dockerfile.dockerignore`, and add `--file bencher.Dockerfile` to each
`docker build`. On your own machine, put `DOCKER_BUILDKIT=1` in front of it, because Docker's classic builder
does not read `bencher.Dockerfile.dockerignore`.
The command passed to `bencher run` executes inside the container.

Example for Rust (Criterion):
```dockerfile
FROM rust:1-bookworm AS build
WORKDIR /app
COPY . .
RUN cargo bench --bench '*' --no-run
RUN mkdir /benches && cargo bench --bench '*' --no-run --message-format=json \
  | sed -n 's/.*"kind":\["bench"\].*"executable":"\([^"]*\)".*/\1/p' \
  | xargs cp -t /benches

FROM debian:bookworm-slim
WORKDIR /app
COPY . .
COPY --from=build /benches /benches
ENTRYPOINT ["sh", "-c", "for bench in /benches/*; do $bench --bench || exit 1; done"]
```
Shared runners have no network access, so the build downloads the dependencies.
With this entrypoint, leave the command out of `bencher run`.

Example for Go:
```dockerfile
FROM golang:1.24
WORKDIR /app
COPY . .
RUN go test -run '^$' ./...
ENTRYPOINT ["go", "test", "-run", "^$", "-bench", ".", "./..."]
```

Example for Python (pytest-benchmark):
```dockerfile
FROM python:3.13-slim
WORKDIR /app
COPY . .
RUN pip install -e ".[bench]"
ENTRYPOINT ["sh", "-c", "pytest --benchmark-json /tmp/results.json benchmarks/ >&2 && cat /tmp/results.json"]
```
pytest-benchmark writes its results to a file, so the entrypoint prints that file and nothing else.

### Build and Push

Sign Docker in to the project's repository first. The password lasts 30 minutes, and works
for this project alone. Bencher Cloud's runners are x86_64, so an image built on an ARM machine, such as an
Apple silicon Mac, needs `--platform linux/amd64`.
```bash
docker build --platform linux/amd64 -t registry.bencher.dev/my-project:latest .
bencher auth docker --project my-project &&
docker push registry.bencher.dev/my-project:latest
```
`bencher auth docker` needs the CLI v0.6.25 or later. With an older one, log in with an API key in its place:
`docker login registry.bencher.dev -u my-project --password-stdin <<< "$BENCHER_API_KEY"`. With a project API
key (`bencher_run_*`), the username is the project slug. With a user API key (`bencher_user_*`), it is the
user's email.

### Submit

```bash
bencher run \
  --project my-project \
  --branch main \
  --image my-project:latest \
  --spec intel-v1 \
  --adapter rust_criterion
```
This image's entrypoint runs the benchmarks. For an image with none, add the
benchmark command.

To catch regressions, give each pull request's run the `percentage` test with
`--threshold-max-sample-size 1` and a boundary of `0.05`, which suits Bare Metal, and the base branch's
run a changepoint model:
`--threshold-test changepoint --threshold-max-sample-size 64 --threshold-upper-boundary 0.05 --threshold-significance 0.001`.
Both need `--threshold-measure` and `--threshold-metric` (see [ci.md](./ci.md)).
In CI, build and push an image for each commit, and name it in `--image`: with a fixed tag, such as the
`latest` above, both runs can measure the same code, and then no regression shows.

Pass `--project` with `--image`, so the run reads the project's BMF version;
without it, the run declares version 1 (see `local-runs.md`).

## Key Flags

| Flag | Purpose |
|------|---------|
| `--image <ref>` | OCI image reference (required for bare metal) |
| `--spec <slug>` | Hardware spec (default: platform-assigned) |
| `--spec-reset` | Reset testbed spec (use with `--testbed`, conflicts with `--image`) |
| `--entrypoint <cmd>` | Override container entrypoint |
| `--env KEY=VALUE` | Set environment variables (repeatable) |
| `--profile` | Count the job's instructions and cycles, and run it once more to take a CPU profile (see [Profiles](#profiles)) |
| `--job-timeout <secs>` | Maximum execution time, which must have room for 1 more run with `--profile` |
| `--job-poll-interval <secs>` | How often to check for completion |
| `--detach` | Submit without waiting for results (conflicts with `--job-poll-interval` and `--error-on-alert`) |
| `--callback-url <url>` | `https` URL that Bencher sends one request to when the detached job finishes, only for a claimed project of an organization with a Bencher Plus plan, and otherwise the callback is skipped; use only a URL the user provides (requires `--image` and `--detach`, conflicts with `--github-actions`) |
| `--callback-header '<NAME: VALUE>'` | Callback request header, quoted as one argument; use only headers the user provides (repeatable, requires `--callback-url`) |
| `--callback-body '<json>'` | Callback JSON body, quoted as one argument: `{{ job.uuid }}`, `{{ job.status }}`, `{{ report.uuid }}`, `{{ project.uuid }}`, `{{ project.name }}`, and `{{ project.slug }}` are replaced anywhere inside a string, a string that is exactly `{{ report }}` becomes the whole report (once per body), and any other name in braces is refused; optional, and without it the body is the report (requires `--callback-url`) |
| `--job <uuid>` | Wait for a submitted job, then post its results (requires `--project`; `--job-timeout` is the wait budget; refuses report options, including from `BENCHER_BRANCH`, `BENCHER_TESTBED`, `BENCHER_ADAPTER`, and `BENCHER_CMD`) |

## Profiles

To find out which function made a benchmark slower, add `--profile` to a bare metal run of a claimed project:
```bash
# Needs the same flag on earlier runs of the base branch, or there is nothing to compare with
bencher run --project my-project --branch main --image my-project:latest --adapter rust_criterion --profile
```
Use it for every run of a branch or for none: the counts can slow a job that starts many short
processes by a few percent, so the first run of such a job with it can look like a regression. The profile takes
1 more run of the job, which is billed, and the counts are 4 to 10 more benchmark series for each
command on each testbed. On a public project, everyone can see the profile, with function names, source
files, and lines. The command and the image's repository become part of the results, so pass a secret
with `--env`, never in the command.

Read the results with `bencher report view my-project <report>`:

- `profile.artifact.uuid` is the profile. Download it with
  `bencher artifact download my-project <report> <artifact> --output profile.pprof`, and read it with
  `go tool pprof -top profile.pprof`.
- `profile.base` is the earlier profile to compare it with: `report` and `artifact.uuid` download it
  the same way, and `go tool pprof -top -diff_base base.pprof profile.pprof` compares the two. Without
  one, `profile.missing_base` says why.
- The counts are the measures `instructions` and `cycles`, and `branches`, `branch-misses`, and
  `cache-misses` where the CPU has room, all with the metric `value`. They are of the whole job, on
  the benchmark named after the image's repository. The parameter `bencher.ring` is `user` for the
  job's own code and `kernel` for the rest. A count compares only between runs that do the same work,
  so not with a harness that runs each benchmark for a set time, such as Criterion.

`bencher changepoint view` has the profiles before and after a changepoint's step in `profile`.
A run with no profile keeps its results, exits as it would without the flag, and prints
`No profile:` with the reason. If it prints `No instruction count`, some or all iterations have no
counts, so a threshold on them can have checked nothing: run it again. If it stays on a runner that
you manage, its CPU may have no counters that the runner can read. If it prints
`The command failed while it was profiled`, do not trust the comparison.
With `--detach`, it prints none of these: wait for the job with
`bencher run --project my-project --job <uuid>`. Names need symbols, and whole stacks need frame pointers.
For Rust, set `ENV CARGO_PROFILE_BENCH_DEBUG=1`,
`ENV CARGO_PROFILE_BENCH_STRIP=none`, and `ENV RUSTFLAGS="-C force-frame-pointers=yes"` before the
build in the `Dockerfile`. For Go, build the test binary with `go test -c` in the image and run it with `-test.bench .`: the one that
`go test -bench` builds has no symbols.
See https://bencher.dev/docs/guides/profile-benchmarks/

## Build Time and File Size Tracking

Build time and file size tracking work with bare metal runs, in an image with no entrypoint of its own:
```bash
bencher run --project my-project --image my-project:latest --build-time "cargo build --release"
bencher run --project my-project --image my-project:latest --file-size /app/target/release/my-binary
```

## Detached Runs

Submit the job and exit immediately (useful in CI where you check results later):
```bash
bencher run --project my-project --image my-project:latest --detach
```

In a workflow, a detached run still needs `--github-actions`. Without it, Bencher posts no
GitHub Check and no comment. With it, `bencher run` fails and no job runs until the repository is linked
to the project.

On GitHub Actions, `--detach` with `--github-actions` sends the pull request with the job, and when
the job finishes, Bencher posts the GitHub Check and the PR comment to the project's linked
repository itself, with no second workflow (see `ci.md`).

## Environment Variables

Pass config into the container:
```bash
bencher run \
  --project my-project \
  --image my-project:latest \
  --env BENCH_SIZE=large \
  --env FEATURE_FLAG=true
```

Pass a secret with `--env` too, never in the command. Its value is stored with the job, and is not in
the results unless the benchmark prints it.

## Networking

Bare metal jobs on Bencher Cloud run without network access by default.
All dependencies must be baked into the image.

## Self-Hosted Runners

Beyond Bencher Cloud's managed hardware, you can operate your own bare metal runner
with the self-hosted `runner` binary (distinct from the `bencher runner` management
subcommands). It has two subcommands:

- `runner up`: long-running agent that polls for and executes Jobs
- `runner run`: pull an image and execute it once on the local host (for testing)

For registration, specs, sandboxing, and the full workflow, see the public docs:

- Bare Metal overview: https://bencher.dev/docs/concepts/bare-metal/
- Self-Hosted Runners: https://bencher.dev/docs/concepts/runners/
- `runner` CLI reference: https://bencher.dev/docs/reference/runner/
