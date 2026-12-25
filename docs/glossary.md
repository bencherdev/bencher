# Glossary

Glossary of terms for Bencher concepts.

## Continuous Benchmarking 

- **Run**:
  A single continuous benchmarking invocation which generates a Report.
- **Report**:
  A collection of Benchmarks and their Metrics for a particular Branch and Testbed.
- **Series**:
  A distinct combination of Testbed, Variant, and Measure.
  Each Series has its own Metric history and bills as its own Series.
  A Series does not include a Branch.
- **Line**:
  A Series plotted on one Branch.
  For Changepoint detection, a Line is one Metric name of a Series on one Head under one Spec.
  Each of its points is a version native to the Head (above its Start Point),
  valued at the median of the Line's Metrics on that version and ordered by version number.
- **Formula**:
  A calculation on a Plot.
  Its expression names Variables, and each Variable is bound to a Measure,
  optionally to 1 of its Metric names, or to 1 Parameter.
  A Formula that is only 1 Measure draws that Measure's Lines.
  Any other Formula draws Derived Lines.
- **Derived Line**:
  What a Formula draws for 1 Branch, Testbed, and Variant,
  calculated from the Metrics of each Report.
  It belongs to no Series, so it is never billed,
  and no Threshold or Changepoint Model checks it.
- **Permutation**:
  A unique combination of Branch, Testbed, Benchmark, and Measure.
  A Permutation has a separate Line per Variant of its Benchmark.

## Dimensions

- **Branch**:
  The `git` ref used when running a Report (ie branch name or tag).
- **Head**:
  The current Head for a Branch.
  A Head may reference the most recent Start Point, if there is one.
  A Head is a sub-dimension of a Branch.
- **Start Point**:
  Another Branch at a specific version (and `git` hash, if available).
  Historical Metrics and optionally Thresholds are copied over from the Start Point.
- **Testbed**:
  The name of the testing environment used for a Run.
- **Spec**:
  A hardware specification that describes the resources used for a Run.
  When a Report is created, the Testbed's current Spec at that point in time
  is recorded with the Report.
  Only results from the same Testbed and Spec are used for Thresholds.
  When using Bencher Bare Metal, a Job declares the Spec it needs,
  and a Runner only claims Jobs for Specs it supports.
  A Spec is a sub-dimension of a Testbed.
- **Benchmark**:
  A named performance regression test.
  A Benchmark may be ignored so it does not generate Alerts.
- **Parameter**:
  1 key mapped to 1 JSON scalar.
- **Parameters**:
  The full Parameter Set of 1 Variant.
- **Parameter Set**:
  A map of Parameters.
  Each key maps to a JSON scalar: a string, a number, or a boolean.
  Values are canonicalized, so `16`, `16.0`, and `1.6e1` are the same value.
  A Parameter Set may carry at most 16 keys.
  In a parameters filter, a Parameter Set may name only some keys,
  and it matches every Variant whose Parameters hold the same value for each key it names.
- **Variant**:
  A Benchmark with 1 Parameter Set.
  If no Parameters are declared, a Benchmark has a single Variant
  with empty Parameters.
  A Variant is a sub-dimension of a Benchmark.
- **Measure**:
  The unit of measurement for a Metric.
  For example, `Latency` and `Throughput` with units of
  `nanoseconds (ns)` and `operations / second (ops/s)` respectively.
- **Scale**:
  The units a Measure's values print in besides its own, as a list of steps.
  Each step is a factor and the units at that factor.
  A Scale changes how a value prints, never the value.
- **Metric**:
  A single, point-in-time performance regression test result:
  one named Value collected for a Measure.
  The point estimate is the `value` Metric.
  The former deprecated shape that collected up to three Values:
  `value`, `lower_value`, and `upper_value` is the Metric Triple.
  A Metric is sub-dimension of a Measure.

## Thresholds

- **Threshold**:
  Used to catch performance regressions.
  A Threshold is assigned to a unique combination of: Branch, Testbed, parameters filter, Measure, and Metric name.
  A parameters filter can be specified to select the Variants a Threshold checks.
  A parameters filter is a list of Parameter Sets, and it matches a Variant if any of its Parameter Sets matches that Variant.
  An empty filter matches every Variant.
- **Model**:
  The combination of a Test and its parameters for a Threshold.
- **Changepoint Model**:
  The second Model slot on a Threshold, beside its Model, holding a Model whose Test checks a Line.
  A Model checks a Metric at ingest; a Changepoint Model checks a Line after the fact.
  Which slot a Model belongs in follows from its Test, and the Threshold's key does not change.
- **Test**:
  Used by a Threshold to detect performance regressions.
  For example, a z-score or t-test.
- **Boundary**:
  A Model must have a Lower Boundary, Upper Boundary, or both.
  A Lower Boundary is used when a smaller value would indicate a performance regression.
  An Upper Boundary is used when a larger value would indicate a performance regression.
- **Check**:
  A Threshold checks a Metric: its Model runs its Test against the Line history
  and calculates Boundary Limits.
- **Boundary Limit**:
  Each Boundary is used to calculate a Boundary Limit
  for each new Metric that a Threshold checks.
- **Family**:
  The tests a corrected threshold model makes in one report, on one side:
  each matching threshold, on each line, in each iteration.
  At BMF version 1, a t-test, z-score, or log-normal boundary covers the whole family.
- **Alert**:
  An Alert is generated when a new Metric is
  below a Lower Boundary Limit or above an Upper Boundary Limit.
  An Alert is not generated when the Benchmark is ignored.
- **Changepoint**:
  A version at which a Line stepped, found after the fact by Apache Otava's method
  on a side that a Boundary of the Changepoint Model guards.
  It is held as a candidate that no user sees until as many scans of its Line with new data find it
  as its Changepoint Model's `confirmations` sets, 5 unless it sets them.
  Each scan up to then is kept with what it measured, and the confirming scan's numbers never change.
  It is active, dismissed by a user, silenced when its Head is replaced,
  or withdrawn when a later scan moves the step or no longer finds it.
  A Changepoint whose confirming scans withdrew another on the same side supersedes it: the step moved.
  It is built to find steps; a ramp is often flagged as one step inside it.
- **Alert Digest**:
  The daily email that lists each user's new Alerts across every Project they belong to:
  at most 8 per Project, then a count of the rest and of the Alerts outstanding from previous days.
  With Plus, each Project also lists its new Changepoints grouped by version, at most 8 versions,
  and a step that moves is listed at its new version, marked with the version it moved from,
  and a step that returns to its version is marked as confirmed again.
  It goes out at the hour each user picks in their own time zone,
  sends nothing on a day with no new Alert or Changepoint, and each user can turn it off.
  "Digest" alone stays the OCI content hash.
- **Usage Alert**:
  The email that tells an organization's Leaders that its usage nears or passes a price tier or the Bare Metal amount:
  80% of a Benchmark Series tier and the tier's upper bound, or 80% and 100% of a dollar amount of Bare Metal.
  Each step sends at most one email in each billing period.
  A Usage Alert never limits usage.
  "Alert" alone stays the crossing of a Threshold.

## Bare Metal

- **Runner**: 
  A remote benchmark executor that runs on dedicated, bare metal hardware.
  The runner opens a single WebSocket connection to the API server,
  claims Jobs that match its Specs, executes them, and reports back results.
- **Job**:
  Tracks the lifecycle of a remote benchmark execution request.
  A Job moves through: pending, claimed, and running, then completed and processed.
  It can end failed or canceled instead, and it is unknown while the server has lost contact with its Runner.
  A completed Job's results are processed into a Report.
  Processed, failed, and canceled are terminal.
- **Execution**:
  One run of one Image in one fresh microVM on one Runner, and the unit a Runner is given.
  A Job's iteration is 1 Execution, and a Job that asks for a Profile has 1 more.
- **Iteration**:
  What `--iter` counts.
  For a Job, 1 Execution.
  Different iterations of one Job may run on different Runners of the same Spec.
- **Unknown**:
  The state in which the server has lost contact with the Runner of an Execution and does not yet know its outcome.
  A Job is unknown while it has an unknown Execution and no other Execution in flight.
  It resolves when the Runner speaks again or when the Execution's deadline passes.
- **Claim**:
  A Runner claims the next Execution of a Job.
  A Job declares the Spec it needs, and a Runner only claims Jobs for Specs it supports.
  An Execution that its Runner never started goes back to the queue, and its Job with it.
- **Image**:
  An OCI container image of benchmark code and its dependencies.
- **Sandbox**:
  An isolation mechanism that allows for safe multi-tenancy on a Runner.
  Sandboxed Jobs run in a Firecracker microVM.
  Non-sandboxed Jobs must be trusted and run directly on the host.
- **Host Tuning**:
  Changes made to the Runner's bare metal server to achieve consistent benchmark results.
- **Counter**:
  A hardware event count, such as instructions or cycles, that the runner reads from outside the microVM for the whole VM, less the count of an empty VM.
  The job cannot see or change it.
- **Profile**:
  Samples of where a job spent its time, taken by Bencher in an execution of its own whose results enter no report, and stored as a `.pprof` artifact.
  A Report compares its Profile with an earlier one, and a Changepoint compares the Profiles on the two sides of its step.
- **Callback**:
  An HTTP request Bencher sends once when a bare metal Job reaches a terminal state, supplied with the Run.
  A Callback operates like a per-Run webhook.
- **Attach**:
  `bencher run --job`, which waits for a submitted Job and posts its results as the submitting Run would have.
- **Linked Repository**:
  The one GitHub repository of a Project, linked in the Project's Settings by a user with push access to it.
  Bencher posts the GitHub Check and pull request comment of a detached Run to it, with a token it mints from its GitHub App.
