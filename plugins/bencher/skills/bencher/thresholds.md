# Thresholds and Alerts

Thresholds define statistical boundaries for benchmark results.
When a new result exceeds the boundary, Bencher generates an alert,
signaling a potential performance regression.

## Inline Threshold Creation

Every example here assumes the user has run `bencher auth login` or set
`BENCHER_API_KEY` to an API key (see [Authentication](./SKILL.md#authentication)).

The simplest way to configure thresholds is inline with `bencher run`:
```bash
bencher run \
  --adapter rust_criterion \
  --threshold-measure latency \
  --threshold-metric typical \
  --threshold-test percentage \
  --threshold-max-sample-size 1 \
  --threshold-upper-boundary 0.20 \
  "cargo bench"
```

This creates (or updates) a threshold for the `typical` metric of the `latency`
measure that alerts at 20% worse than the newest result before it. This command has no
start point, so the next run on the same branch is compared with this one.

## Choosing the Boundary

On the base branch, use a [changepoint model](#changepoint-detection), with the same numbers
on every machine. On a pull request's run, or on the user's own computer, use the
`percentage` test, and take its boundary from the machine that runs the benchmarks:

| Machine | Boundary |
|---------|----------|
| Bare Metal | `0.05` |
| Shared CI runner (GitHub's hosted runners, GitLab, CircleCI, Buildkite hosted agents), the user's own computer, or not known | `0.20` |
| Any machine, for an exact metric: a file size, or the instructions that Iai and Gungraun count | `0.05` |

A shared machine runs other work, so its results move more from run to run. The
Boundary is `--threshold-upper-boundary` where lower is better, such as latency, and
`--threshold-lower-boundary` where higher is better, such as throughput. A percentage
test needs only 1 earlier result.

Give each percentage threshold `--threshold-max-sample-size 1`: the run is compared with the newest result
alone, so an older change does not stay in the comparison. On a pull request's run, add
`--start-point <base branch>` and `--start-point-reset`, so that result is the base branch's
(see [ci.md](./ci.md#pull-request-runs-on-pr)). Without a start point, it is the run before on the same
branch, so a slow drift passes: the base branch's changepoint model finds it.

## Choosing the Metric

At BMF version 1, where every new project starts, a harness adapter writes each
measure with the named metrics its harness reports (`median`, `mean`, `p99`, ...),
and a threshold checks one of them. Name it with `--threshold-metric`: for the
adapter's main measure, start with its **threshold first** metric from the adapter
table in [local-runs.md](./local-runs.md#adapters); for another measure, the
harness's page, which the [harnesses page](https://bencher.dev/docs/harnesses/) links,
lists the metrics it writes. Take `value` if it is there, or else `median`, `mean`,
`window_mean`, or the first other metric in alphabetical order that is not an
interval bound, such as `typical_ci_lower`. While no threshold checks the measure,
the PR comment and the run output show the metrics a changepoint model watches, or
else pick the metric they show in the same order.
`bencher mock`, `--build-time`, `--file-size`, and BMF JSON that writes `value`
take `--threshold-metric value`.

At version 1, a threshold flag group without `--threshold-metric` creates no
threshold: the run lands, and the run output and the PR comment show a
skipped-threshold warning with a hint that names `--threshold-metric`. With the
`changepoint` test, `bencher run` stops with an error instead. Once any
group names a metric or parameters, every group needs a metric.

At BMF version 0, `bencher run`'s threshold flags check `value`, and the CLI
refuses `--threshold-metric` and `--threshold-parameters` before it runs the
benchmarks or sends the report.
To move a version 0 project to version 1, see
[local-runs.md](./local-runs.md#bmf-version).

## Choosing the Variants

At version 1, a benchmark has a variant for each set of parameters it runs with,
and a threshold checks every variant unless `--threshold-parameters` filters them.
The filter is a JSON object that matches every variant whose parameters hold the
same value for each key it names:
```bash
bencher run \
  --adapter python_pytest \
  --file results.json \
  --threshold-measure latency \
  --threshold-metric median \
  --threshold-parameters '{"size": 64}' \
  --threshold-test percentage \
  --threshold-max-sample-size 1 \
  --threshold-upper-boundary 0.20 \
  "pytest --benchmark-json results.json"
```

## Fail CI on Alert

Add `--error-on-alert` (alias `--err`) to exit non-zero when an alert fires:
```bash
bencher run \
  --adapter rust_criterion \
  --threshold-measure latency \
  --threshold-metric typical \
  --threshold-test percentage \
  --threshold-max-sample-size 1 \
  --threshold-upper-boundary 0.20 \
  --error-on-alert \
  "cargo bench"
```

## Statistical Models

| Model | Slug | Best For | Key Params |
|-------|------|----------|------------|
| Static | `static` | Fixed-value thresholds | `lower_boundary`, `upper_boundary` (absolute values) |
| Percentage | `percentage` | Percentage change from mean, the test to start with | `upper_boundary` (e.g., 0.20 = 20% regression) |
| z-score | `z_score` (alias: `z`) | Normal distribution, large samples (>30) | `upper_boundary` (cumulative percentage, e.g., 0.99) |
| Student's t-test | `t_test` (alias: `t`) | Normal distribution, small samples (<30) | `upper_boundary` (cumulative percentage, e.g., 0.99) |
| Log Normal | `log_normal` | Log-normal distributions (common in latency) | `upper_boundary` (cumulative percentage) |
| Interquartile Range | `iqr` | Skewed data, outlier-robust | `upper_boundary` (IQR multiplier, e.g., 3.0) |
| Delta IQR | `delta_iqr` | Change-based IQR | `upper_boundary` (delta IQR multiplier) |
| Changepoint | `changepoint` | Steps on the base branch, found after the fact (Bencher Plus) | `max_sample_size` (window), `significance`, `upper_boundary` (relative change, e.g., 0.05); see [Changepoint Detection](#changepoint-detection) |

## Choosing a Model

- **Start here:** `percentage`, with the boundary of the machine (see [Choosing the Boundary](#choosing-the-boundary))
- **A limit that follows the noise:** `t_test`, whose limit is wide after a noisy history and narrow after a quiet one. After a history that never varies, any worse result alerts
- **Right-skewed data:** `log_normal`
- **Outliers:** `iqr` or `delta_iqr`
- **Known fixed limits:** `static` with exact boundary values

## Boundary Configuration

Thresholds can have a lower boundary, upper boundary, or both:

```bash
# Alert if latency increases (upper only, most common)
--threshold-measure latency --threshold-metric typical --threshold-test percentage \
  --threshold-max-sample-size 1 --threshold-upper-boundary 0.20

# Alert if throughput decreases (lower only)
--threshold-measure throughput --threshold-metric typical --threshold-test percentage \
  --threshold-max-sample-size 1 --threshold-lower-boundary 0.20

# Alert on any change (both)
--threshold-measure latency --threshold-metric typical --threshold-test percentage \
  --threshold-max-sample-size 1 --threshold-lower-boundary 0.20 --threshold-upper-boundary 0.20
```

## Sample Size, Window, and Reset

A threshold checks each new metric against the history of the same branch,
testbed, variant, measure, and metric.

Control the historical data used:
```bash
bencher run \
  --adapter rust_criterion \
  --threshold-measure latency \
  --threshold-metric typical \
  --threshold-test percentage \
  --threshold-max-sample-size 1 \
  --threshold-window 2592000 \
  --threshold-upper-boundary 0.20 \
  "cargo bench"
```

| Flag | Purpose |
|------|---------|
| `--threshold-min-sample-size <n>` | Minimum historical samples required, at most the maximum |
| `--threshold-max-sample-size <n>` | Maximum historical samples to consider |
| `--threshold-window <secs>` | Time window in seconds for historical data |
| `--thresholds-reset` | Reset all unspecified thresholds for the branch and testbed |

Use `_` as a value to leave an option unset for one threshold group
(see [Multiple Measures and Metrics](#multiple-measures-and-metrics)).

The `--start-point-max-versions` flag controls how much history is available
(default: 64 versions). More history gives better statistical confidence
but may include stale data from before an intentional performance change.

## Managing Thresholds via CLI

```bash
# List thresholds for a project
bencher threshold list my-project

# View a specific threshold
bencher threshold view my-project <threshold-uuid>

# Create a threshold outside of bencher run
bencher threshold create my-project \
  --branch feature-branch --testbed localhost \
  --measure latency --metric median --parameters '{"size": 64}' \
  --test percentage --max-sample-size 1 --upper-boundary 0.20

# Create a threshold with only a changepoint model, as for the base branch
bencher threshold create my-project \
  --branch main --testbed localhost \
  --measure latency --metric median \
  --changepoint-test changepoint --changepoint-max-sample-size 64 \
  --changepoint-upper-boundary 0.05 --changepoint-significance 0.001

# Delete a threshold
bencher threshold delete my-project <threshold-uuid>
```

Without `--metric`, `bencher threshold create` checks `value`, and without
`--parameters`, every variant. At BMF version 0, leave out `--metric` and
`--parameters`: a version 0 result has no parameters, and its metrics are `value`
with an optional `lower_value` and `upper_value`, so a threshold with a parameters
filter, or on any other metric, never checks anything.
The metric and the parameters filter are part of what a threshold is:
`bencher threshold update` changes only its model, and another metric or filter
is another threshold.

## Multiple Measures and Metrics

If your benchmark produces multiple measures (e.g., latency and throughput),
or you want to check more than one metric of a measure,
add a threshold flag group for each.
The CLI pairs the nth value of each threshold flag with the nth `--threshold-measure`,
so once a group gives an option, every group gives it.
Every group names its measure, metric, and test;
for `--threshold-parameters`, the sample sizes, the window, or a boundary
that a group goes without, give `_`:
```bash
bencher run \
  --adapter rust_criterion \
  --threshold-measure latency \
  --threshold-metric typical \
  --threshold-test percentage \
  --threshold-max-sample-size 1 \
  --threshold-lower-boundary _ \
  --threshold-upper-boundary 0.20 \
  --threshold-measure throughput \
  --threshold-metric typical \
  --threshold-test percentage \
  --threshold-max-sample-size 1 \
  --threshold-lower-boundary 0.20 \
  --threshold-upper-boundary _ \
  "cargo bench"
```

## Changepoint Detection

A changepoint is a version at which a line (one benchmark, variant, measure, and
metric on one branch and testbed) stepped to a new level and held there. A threshold's
changepoint model finds it after the fact, with Apache Otava's method, so it catches the
steps on the base branch that no pull request check saw (Bencher Plus, BMF version 1).

A threshold holds a changepoint model in its own slot beside its model. In `bencher run`,
set it with `--threshold-test changepoint`, on the base branch only. Each pull request has a
percentage threshold of its own instead (see [ci.md](./ci.md)).
Start from the docs model: a window of 64, a significance of 0.001, and a boundary of 0.05
on the side where a regression lies (upper for latency, lower for throughput), with the
default 5 confirmations:
```bash
bencher run \
  --branch main \
  --adapter rust_criterion \
  --threshold-measure latency \
  --threshold-metric typical \
  --threshold-test changepoint \
  --threshold-upper-boundary 0.05 \
  --threshold-max-sample-size 64 \
  --threshold-significance 0.001 \
  "cargo bench"
```

| Flag | For a changepoint model |
|------|-------------------------|
| `--threshold-measure <measure>` | Required: the measure to watch, such as `latency` |
| `--threshold-metric <metric>` | Required: a metric of that measure, such as `median` |
| `--threshold-max-sample-size <n>` | Required: the window, points per scan window, 2 to 1000 |
| `--threshold-significance <p>` | Required: the largest p value of a step, above 0 and below 1 |
| `--threshold-upper-boundary` / `--threshold-lower-boundary` | At least one: the smallest relative change that counts; only a side with a boundary is recorded |
| `--threshold-confirmations <n>` | Optional: scans with new data that must find a step, 1 to 20, default 5 |
| `--threshold-min-sample-size <n>` | Optional: points a line needs before it is scanned |
| `--threshold-window` | Refused: the window is counted in points |

If one run gives several groups, each option goes in every group, with `_` in a group that does
not use it, such as `--threshold-significance _` in a percentage group.

Outside `bencher run`, `bencher threshold create` and `bencher threshold update` take
`--changepoint-test changepoint` with `--changepoint-max-sample-size`,
`--changepoint-significance`, `--changepoint-upper-boundary`,
`--changepoint-lower-boundary`, `--changepoint-min-sample-size`, and
`--changepoint-confirmations`; `bencher threshold update --changepoint-remove` removes it.
`bencher threshold create` needs `--test`, `--changepoint-test`, or both, and
`bencher threshold update` needs `--test` or `--remove-model`.

How it behaves:
- A point of a line is a version, valued at the median of the line's metrics at that
  version, in version order, with history filtered by the testbed's spec.
- After each report, Bencher scans the lines it wrote. A new step is held as a candidate
  that nobody sees until the confirmations are met, then it is `active`. It never fails
  the run, `--error-on-alert` ignores it, and no PR comment shows it; new changepoints
  reach users in the daily alert digest, which Self-Hosted sends only with SMTP configured.
- A step that moves is withdrawn and confirmed again at its new version, still one
  changepoint. Statuses: `active`, `dismissed` (by a user), `silenced` (its branch head
  was replaced), `withdrawn` (its step moved or vanished). Only `active` and `dismissed`
  change by hand: `bencher changepoint update <project> <changepoint> --status dismissed`.
- `--thresholds-reset` clears both slots of every threshold the run does not name. In a
  report sent as JSON with `reset`, a changepoint entry with a typo is skipped with a
  warning, so the reset deletes that threshold's existing changepoint model.

Docs: https://bencher.dev/docs/concepts/changepoints/ and
https://bencher.dev/docs/guides/detect-changepoints/
