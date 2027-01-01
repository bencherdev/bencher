# Bencher CLI Reference

## `bencher run` Flags

### Project and Branch

| Flag | Env Var | Default | Purpose |
|------|---------|---------|---------|
| `--project <slug>` | `BENCHER_PROJECT` | | Project slug or UUID |
| `--ci-on-the-fly` | | | Auto-create project in CI (use with a user API key) |
| `--branch <name>` | `BENCHER_BRANCH` | | Branch name/slug/UUID (auto-created) |
| `--hash <hash>` | | HEAD | Git commit hash |
| `--start-point <branch>` | | | Base branch for new branch |
| `--start-point-hash <hash>` | | | Full git hash for start point |
| `--start-point-max-versions <n>` | | 64 | Historical versions to include |
| `--start-point-clone-thresholds` | | | Clone thresholds from start point |
| `--start-point-reset` | | | Reset branch head to empty |
| `--start-point-idempotency-key <key>` | `BENCHER_START_POINT_IDEMPOTENCY_KEY` | GitHub Actions run attempt | Resets with the same key share one branch head |

### Benchmark Configuration

| Flag | Env Var | Default | Purpose |
|------|---------|---------|---------|
| `--testbed <name>` | `BENCHER_TESTBED` | | Testbed name/slug/UUID (auto-created) |
| `--adapter <name>` | `BENCHER_ADAPTER` | `magic` | Benchmark harness adapter, read at the project's BMF version (`json_v0` and `json_v1` set the version) |
| `--average <type>` | | | Suggested central tendency, BMF version 0 only (ignored at version 1 with a warning on the report) |
| `--iter <n>` | | 1 | Number of run iterations |
| `--fold <fn>` | | | Aggregate function (requires `--iter`), BMF version 0 only (ignored at version 1 with a warning on the report) |
| `--measure <measure>` | | | Measure to keep (repeatable); every other measure is dropped before it is stored |
| `--backdate <epoch>` | | | Backdate report (seconds since epoch) |
| `--allow-failure` | | | Allow benchmark command failure |

### Thresholds

| Flag | Purpose |
|------|---------|
| `--threshold-measure <measure>` | Measure for threshold |
| `--threshold-metric <metric>` | Metric the threshold checks, needed at BMF version 1, which new projects use: a group without it creates no threshold and the report warns, but with the `changepoint` test, or once any group names a metric or parameters, `bencher run` stops with an error. Refused at version 0 |
| `--threshold-parameters <json>` | Parameters filter, a JSON object such as `'{"size": 64}'`; the threshold checks only the variants it matches, BMF version 1 only |
| `--threshold-test <model>` | Statistical test model; `changepoint` sets the threshold's changepoint model (Bencher Plus) |
| `--threshold-min-sample-size <n>` | Minimum historical sample size |
| `--threshold-max-sample-size <n>` | Maximum historical sample size |
| `--threshold-window <secs>` | Time window in seconds |
| `--threshold-upper-boundary <val>` | Upper boundary value |
| `--threshold-lower-boundary <val>` | Lower boundary value |
| `--threshold-significance <p>` | Largest p value of a changepoint, `changepoint` test only and required there; `_` for other groups |
| `--threshold-confirmations <n>` | Scans with new data that confirm a changepoint, 1 to 20, default 5, `changepoint` test only |
| `--thresholds-reset` | Reset all unspecified thresholds |
| `--error-on-alert` / `--err` | Exit non-zero on alert (conflicts with `--detach`) |

### Command Execution

| Flag | Env Var | Purpose |
|------|---------|---------|
| `--build-time` | | Track build time |
| `--file <path>` | | Read output from file (repeatable) |
| `--file-size <path>` | | Track file size (repeatable) |
| `--shell <path>` | | Shell command path |
| `--flag <flag>` | | Shell command flag |
| `--exec` | | Run as executable, not shell command |
| (trailing args) | `BENCHER_CMD` | Benchmark command |

### Output

| Flag | Default | Purpose |
|------|---------|---------|
| `--format <fmt>` | `human` | Output format: human, json, html |
| `--quiet` / `-q` | | Only output final report |
| `--dry-run` | | Validate without saving |

### CI Integration

| Flag | Purpose |
|------|---------|
| `--github-actions <token>` | GitHub Actions PR comments |
| `--ci-only-thresholds` | Post only if threshold exists |
| `--ci-only-on-alert` | Post only on alert |
| `--ci-id <id>` | Labels the job's Report row in the PR comment, replaces the project name in the GitHub Check name |
| `--ci-number <n>` | Issue/PR number |

### Bare Metal (Bencher Plus)

| Flag | Purpose |
|------|---------|
| `--image <ref>` | OCI image reference |
| `--spec <slug>` | Hardware spec |
| `--spec-reset` | Reset testbed spec (requires `--testbed`, conflicts with `--image`) |
| `--entrypoint <cmd>` | Container entrypoint override |
| `--env KEY=VALUE` | Environment variable (repeatable) |
| `--profile` | Count the job's instructions and cycles, and run it once more to take a CPU profile (see [bare-metal.md](./bare-metal.md#profiles)) |
| `--job-timeout <secs>` | Maximum execution time |
| `--job-poll-interval <secs>` | Poll interval |
| `--detach` | Submit without waiting (conflicts with `--job-poll-interval` and `--error-on-alert`) |
| `--callback-url <url>` | `https` URL that Bencher sends one request to when the detached job finishes, only for a claimed project of an organization with a Bencher Plus plan, and otherwise the callback is skipped; use only a URL the user provides (requires `--image` and `--detach`, conflicts with `--github-actions`) |
| `--callback-header '<NAME: VALUE>'` | Callback request header, quoted as one argument; use only headers the user provides (repeatable, requires `--callback-url`) |
| `--callback-body '<json>'` | Callback JSON body, quoted as one argument: `{{ job.uuid }}`, `{{ job.status }}`, `{{ report.uuid }}`, `{{ project.uuid }}`, `{{ project.name }}`, and `{{ project.slug }}` are replaced anywhere inside a string, a string that is exactly `{{ report }}` becomes the whole report (once per body), and any other name in braces is refused; optional, and without it the body is the report (requires `--callback-url`) |
| `--job <uuid>` | Wait for a submitted job, then post its results (requires `--project`; `--job-timeout` is the wait budget; refuses report options, including from `BENCHER_BRANCH`, `BENCHER_TESTBED`, `BENCHER_ADAPTER`, and `BENCHER_CMD`) |

### Backend

| Flag | Env Var | Default | Purpose |
|------|---------|---------|---------|
| `--host <url>` | `BENCHER_HOST` | `https://api.bencher.dev` | API host |
| `--token <jwt>` | `BENCHER_API_TOKEN` | | User API token (JWT). Deprecated; use `--key` |
| `--key <key>` | `BENCHER_API_KEY` | | Bencher API key: user (`bencher_user_*`) or project (`bencher_run_*`); project keys need `--project` or `--image` |
| `--insecure-host` | | | Skip TLS certificate verification, for a self-hosted server with a self-signed certificate. Use only on a secure network with verified sources: it exposes the connection to man-in-the-middle attacks |
| `--native-tls` | | | Use platform native TLS certificates |
| `--timeout <secs>` | | 15 | Request timeout (1-900) |
| `--attempts <n>` | | 35 | Request attempts |
| `--retry-after <secs>` | | 1 | Initial backoff time (1-900) |
| `--max-retry-after <secs>` | | 30 | Max backoff time (1-900) |
| `--strict` | | | Strictly parse JSON responses |

## Adapters

The metric to threshold first for each adapter, and the harness notes, are in
[local-runs.md](./local-runs.md#adapters).

| Adapter | Language | Tool |
|---------|----------|------|
| `magic` | Any | Auto-detect |
| `json` | Any | Bencher Metric Format (BMF), at the project's version |
| `json_v0` | Any | BMF version 0, on any project |
| `json_v1` | Any | BMF version 1, on any project |
| `c_sharp_dot_net` | C# | BenchmarkDotNet |
| `cpp_catch2` | C++ | Catch2 |
| `cpp_google` | C++ | Google Benchmark |
| `dart_benchmark_harness` | Dart | benchmark_harness |
| `go_bench` | Go | `go test -bench` |
| `java_jmh` | Java | JMH |
| `js_benchmark` | JavaScript | Benchmark.js |
| `js_deno` | JavaScript | `deno bench --json` (BMF version 1 only) |
| `js_mitata` | JavaScript | mitata (BMF version 1 only) |
| `js_time` | JavaScript | console.time/timeEnd |
| `js_tinybench` | JavaScript | tinybench (BMF version 1 only) |
| `js_vitest` | JavaScript | Vitest |
| `python_asv` | Python | ASV |
| `python_pytest` | Python | pytest-benchmark |
| `ruby_benchmark` | Ruby | Benchmark module |
| `ruby_benchmark_ips` | Ruby | benchmark-ips (BMF version 1 only) |
| `rust_bench` | Rust | libtest bench (nightly) |
| `rust_criterion` | Rust | Criterion.rs |
| `rust_divan` | Rust | Divan (BMF version 1 only) |
| `rust_iai` | Rust | Iai |
| `rust_gungraun` | Rust | Gungraun (alias: `rust_iai_callgrind`) |
| `shell_hyperfine` | Shell | Hyperfine |

## Threshold Models

| Model | Slug | Use Case | Key Params |
|-------|------|----------|------------|
| Static | `static` | Fixed value | `lower_boundary`, `upper_boundary` |
| Percentage | `percentage` | % change from mean | `upper_boundary` (e.g., 0.10 = 10%) |
| z-score | `z_score` (alias: `z`) | Normal, large samples | `upper_boundary` (cumulative %) |
| Student's t | `t_test` (alias: `t`) | Normal, small samples | `upper_boundary` (cumulative %) |
| Log Normal | `log_normal` | Right-skewed (latency) | `upper_boundary` (cumulative %) |
| IQR | `iqr` | Outlier-robust | `upper_boundary` (IQR multiplier) |
| Delta IQR | `delta_iqr` | Change-based IQR | `upper_boundary` (delta multiplier) |

## Environment Variables

| Variable | Purpose |
|----------|---------|
| `BENCHER_API_KEY` | Bencher API key: user (`bencher_user_*`) or project (`bencher_run_*`) |
| `BENCHER_API_TOKEN` | User API token (JWT). Deprecated; use `BENCHER_API_KEY` |
| `BENCHER_HOST` | API host URL |
| `BENCHER_PROJECT` | Default project |
| `BENCHER_BRANCH` | Default branch |
| `BENCHER_TESTBED` | Default testbed |
| `BENCHER_ADAPTER` | Default adapter |
| `BENCHER_CMD` | Default benchmark command |

## Sign In

```bash
bencher init           # sign in and set up the repository of this directory: --project, --no-browser, --code, --wait
bencher auth login     # sign in through the browser: --no-browser, --admin
bencher auth status    # who is signed in to --host
bencher auth logout    # revoke the sign-in to --host and forget it
bencher auth docker    # sign Docker in to the image registry for 30 minutes: --project
```

The CLI takes the first of these: `--key`, `--token`, CI access, the sign-in.

## Key & Token Management

API keys, both user API keys (`bencher_user_*`) and project API keys (`bencher_run_*`,
for a CI other than GitHub Actions), are created and managed in the Console.
The plaintext key is shown only once, at creation time.

Deprecated user API tokens can no longer be created; existing ones are listed and
revoked in the Console.

## Utility Commands

```bash
# Generate mock benchmark data (verify setup), BMF version 1 with one `value` per measure
bencher mock
# One variant of every benchmark per parameter set (repeatable)
bencher mock --parameters '{"size": 64}'
# BMF version 0
bencher mock --bmf-version 0

# Measure environment noise (`--format json` writes BMF version 1)
bencher noise
bencher noise --format json
# BMF version 0
bencher noise --format json --bmf-version 0
```

At BMF version 1, `bencher noise --format json` writes each jitter measure with the
metric `cov` (its coefficient of variation) beside a `latency` measure with `mean`,
`std_dev`, and `p99`; CPU steal and the noise score write `value`.

## Common Resource Commands

```bash
# Projects
bencher project list <organization>
bencher project view <project>
bencher project create <organization> --name <name>
bencher project update <project> --bmf-version 1  # only a server admin can move it back

# Branches
bencher branch list <project>
bencher branch view <project> <branch>
bencher branch create <project> --name <name>

# Testbeds
bencher testbed list <project>
bencher testbed view <project> <testbed>
bencher testbed create <project> --name <name>

# Benchmarks
bencher benchmark list <project>
bencher benchmark view <project> <benchmark>

# Measures
bencher measure list <project>
bencher measure view <project> <measure>
# --scale is the units values print in besides the measure's own, each with how many of its own units make 1; the default is by the units, [] is none, and measure update takes _ for the default
bencher measure create <project> --name <name> --units 'bits / second (b/s)' --scale '[{"factor": 8000000, "units": "megabytes / second (MB/s)"}]'
bencher measure update <project> <measure> --scale '<json>'

# Reports
bencher report list <project>
bencher report view <project> <report>
# Takes the same adapter and threshold flags as bencher run
bencher report create <project> --branch <branch> --testbed <testbed> --start-time <iso8601> --end-time <iso8601> --results '<results>' --adapter <adapter>

# Artifacts (Bencher Plus); report view lists them. Without --output, writes the artifact's own file name here, unless it starts with a dot; --output - writes to stdout
bencher artifact download <project> <report> <artifact> [--output <path>]

# Alerts
bencher alert list <project>
bencher alert view <project> <alert>

# Thresholds
bencher threshold list <project>
bencher threshold view <project> <threshold>
bencher threshold create <project> --branch <branch> --testbed <testbed> --measure <measure> --metric <metric> [--parameters '<json>'] --test <model> --upper-boundary <val>
# A changepoint model alone, for the base branch, or beside a model when its flags are given too (Bencher Plus); threshold update takes the same flags, and --changepoint-remove, each with --remove-model or --test <model>
bencher threshold create <project> --branch main --testbed <testbed> --measure <measure> --metric <metric> --changepoint-test changepoint --changepoint-max-sample-size 64 --changepoint-upper-boundary 0.05 --changepoint-significance 0.001
# Remove the model and keep the changepoint model
bencher threshold update <project> <threshold> --remove-model
# Remove the changepoint model of a threshold that has no other model
bencher threshold update <project> <threshold> --remove-model --changepoint-remove

# Changepoints (Bencher Plus); list shows active ones unless --status names another
bencher changepoint list <project> [--status active|dismissed|silenced|withdrawn] [--branch <branch>] [--testbed <testbed>] [--benchmark <benchmark>] [--measure <measure>]
bencher changepoint view <project> <changepoint>
bencher changepoint update <project> <changepoint> --status dismissed|active

# Metrics (view only, no list)
bencher metric view <project> <metric>

# Plots
bencher plot list <project>
bencher plot view <project> <plot>
# --branches, --testbeds, --benchmarks, and --measures each take 1 UUID, no name and no list: repeat the option for more than one
# --metric and --parameters are repeatable; without --metric, the plot draws a line for each metric, such as mean, median, and p99
bencher plot create <project> --x-axis date_time --window <secs> --branches <branch-uuid> --testbeds <testbed-uuid> --benchmarks <benchmark-uuid> --measures <measure-uuid> --metric <metric> [--parameters '<json>']
# --formula, repeatable, draws a calculation beside --measures or in place of it; a name reads the measure with that slug, or else the parameter with that key
# No threshold checks a formula's line. To alert when a rate such as 1e9 / latency falls, give the latency metric that the plot draws a percentage threshold with an upper boundary of d / (1 - d) for a fall of d, so 0.25 for 20%, and --threshold-max-sample-size 1
# To alert on the rate itself, add it to the results as a measure before bencher run sends them, and set --threshold-metric to one of its metrics: the alert is on that measure's line. Keep the formula on the plot, since it also draws the runs from before
bencher plot create <project> --x-axis date_time --window <secs> --branches <branch-uuid> --testbeds <testbed-uuid> --benchmarks <benchmark-uuid> --benchmarks <benchmark-uuid> --metric median --formula '{"expression": "1e9 / latency", "units": "operations / second (ops/s)"}'
# Replaces only the sets given; --metric _ alone draws every metric again, --parameters '{}' every variant
bencher plot update <project> <plot> --metric <metric> --parameters '<json>'
# --formula replaces every measure and formula; --measures alone keeps the other formulas, so it draws a measure beside them once a run has reported it
bencher plot update <project> <plot> --formula '<json>'
bencher plot update <project> <plot> --measures <measure-uuid>

# Jobs (Bencher Plus)
bencher job list <project>
bencher job view <project> <job>

# Runners (Bencher Plus)
bencher runner list
bencher runner view <runner>

# Specs (Bencher Plus)
bencher spec list
bencher spec view <spec>

# Archive/Unarchive (branches, testbeds, benchmarks, measures)
bencher archive --project <project> --branch <branch>
bencher unarchive --project <project> --branch <branch>

# Performance query, printed as JSON (--branches, --testbeds, --benchmarks, and --measures each take 1 UUID, no name and no list: repeat the option for more than one)
bencher perf <project> --branches <branch-uuid> --testbeds <testbed-uuid> --benchmarks <benchmark-uuid> --measures <measure-uuid>
```
