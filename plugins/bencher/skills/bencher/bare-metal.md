# Bare Metal Benchmarks (Bencher Plus)

Run benchmarks on dedicated hardware with isolated Firecracker VMs,
eliminating noisy-neighbor effects from shared CI runners.

## Quick Start

Every example here assumes the user has run `bencher auth login` or set
`BENCHER_API_KEY` to an API key (see [Authentication](./SKILL.md#authentication)).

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
For a claimed project, log in to the registry before the push (see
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

The image must contain everything needed to run benchmarks.
Commit the `Dockerfile` at the root of the repository, where a CI workflow's `docker build` looks for it.
The command passed to `bencher run` executes inside the container.

Example for Rust (Criterion):
```dockerfile
FROM rust:1-bookworm
WORKDIR /app
COPY . .
RUN cargo bench --no-run
ENTRYPOINT ["cargo", "bench", "--offline"]
```
Shared runners have no network access, so the build downloads the dependencies.
With this entrypoint, leave the command out of `bencher run`.
If the push or the pull is slow, or the project reaches a transfer limit, use the 2 stages of
[Make the Image Smaller](https://bencher.dev/docs/concepts/images/#make-the-image-smaller).

Example for Go:
```dockerfile
FROM golang:1.24
WORKDIR /app
COPY . .
RUN go build ./...
```

Example for Python (pytest-benchmark):
```dockerfile
FROM python:3.13-slim
WORKDIR /app
COPY . .
RUN pip install -e ".[bench]"
```

### Build and Push

A claimed project's repository needs a login first. With a project API key
(`bencher_run_*`), the username is the project slug. With a user API key
(`bencher_user_*`), it is the user's email. The password is the key, read here from
`BENCHER_API_KEY`. Bencher Cloud's runners are x86_64, so an image built on an ARM machine, such as an
Apple silicon Mac, needs `--platform linux/amd64`.
```bash
docker login registry.bencher.dev -u my-project --password-stdin <<< "$BENCHER_API_KEY"
docker build --platform linux/amd64 -t registry.bencher.dev/my-project:latest .
docker push registry.bencher.dev/my-project:latest
```

### Submit

```bash
bencher run \
  --project my-project \
  --branch main \
  --image my-project:latest \
  --spec intel-v1 \
  --adapter rust_criterion
```
This image's entrypoint runs the benchmarks. For an image with none, such as the Go and
Python examples, add the benchmark command, such as `"go test -bench ."`.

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
| `--job-timeout <secs>` | Maximum execution time |
| `--job-poll-interval <secs>` | How often to check for completion |
| `--detach` | Submit without waiting for results (conflicts with `--job-poll-interval` and `--error-on-alert`) |
| `--callback-url <url>` | `https` URL that Bencher sends one request to when the detached job finishes, only for a claimed project of an organization with a Bencher Plus plan, and otherwise the callback is skipped; use only a URL the user provides (requires `--image` and `--detach`, conflicts with `--github-actions`) |
| `--callback-header '<NAME: VALUE>'` | Callback request header, quoted as one argument; use only headers the user provides (repeatable, requires `--callback-url`) |
| `--callback-body '<json>'` | Callback JSON body, quoted as one argument: `{{ job.uuid }}`, `{{ job.status }}`, `{{ report.uuid }}`, `{{ project.uuid }}`, `{{ project.name }}`, and `{{ project.slug }}` are replaced anywhere inside a string, a string that is exactly `{{ report }}` becomes the whole report (once per body), and any other name in braces is refused; optional, and without it the body is the report (requires `--callback-url`) |
| `--job <uuid>` | Wait for a submitted job, then post its results (requires `--project`; `--job-timeout` is the wait budget; refuses report options, including from `BENCHER_BRANCH`, `BENCHER_TESTBED`, `BENCHER_ADAPTER`, and `BENCHER_CMD`) |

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

Pass non-secret config into the container:
```bash
bencher run \
  --project my-project \
  --image my-project:latest \
  --env BENCH_SIZE=large \
  --env FEATURE_FLAG=true \
  "pytest benchmarks/"
```

`--env` values are stored with the job, so do not pass secrets.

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
