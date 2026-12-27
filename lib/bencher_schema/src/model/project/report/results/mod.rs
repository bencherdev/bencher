use std::{
    collections::{HashMap, HashSet},
    future::pending,
    panic::resume_unwind,
};

use bencher_adapter::{
    AdapterError, AdapterResults, AdapterResultsArray, Settings as AdapterSettings,
    results::{
        adapter_metrics::{AdapterMetric, AdapterMetrics, NamedMap},
        adapter_results::{BenchmarkEntries, MeasureUnits, Skipped},
    },
};
use bencher_json::{
    BenchmarkName, BenchmarkNameId, BmfVersion, DateTime, MeasureNameId, MetricName, NameId,
    ParameterKey, ParameterSet, ResourceName, Slug,
    project::report::{
        Adapter, Iteration, JsonAverage, JsonFold, JsonReportSettings, MAX_REPORT_ITERATIONS,
        MAX_REPORT_ROWS, MeasureFilter, ParseOutcome, ReportWarningResource,
    },
};
use diesel::{ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::HttpError;
use slog::Logger;

use crate::macros::sql::last_insert_rowid;
use crate::model::spec::SpecId;
#[cfg(feature = "plus")]
use crate::model::{
    organization::OrganizationId,
    project::{
        series::{SeriesKey, upsert_series_last_seen},
        threshold::{changepoint_pending::PendingReport, changepoint_scan::ChangepointWatch},
    },
};
use crate::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{
        ErrorCode, api_error, is_not_found, issue_error, naming_write_error, past_the_ceiling,
        touched,
    },
    model::project::{
        ProjectId,
        benchmark::{BenchmarkId, QueryBenchmark},
        branch::{BranchId, head::HeadId},
        measure::{MeasureId, QueryMeasure},
        metric::InsertMetric,
        report::report_benchmark::{InsertReportBenchmark, ReportBenchmarkId},
        testbed::TestbedId,
        variant::{QueryVariant, VariantId},
    },
    schema, write_transaction,
};

#[cfg(feature = "plus")]
pub mod counters;
pub mod detector;

use detector::{Detector, Family, PreparedDetection, Threshold};

use super::{QueryReport, ReportId, warning::ReportWarnings};

/// `ReportResults` is used to process the report results.
pub struct ReportResults {
    pub project_id: ProjectId,
    pub branch_id: BranchId,
    pub head_id: HeadId,
    pub testbed_id: TestbedId,
    pub spec_id: Option<SpecId>,
    pub report_id: ReportId,
    /// When the API took the report, which its alerts keep and each series takes as `last_seen`,
    /// so a far-future `end_time` cannot dodge active-series billing.
    pub report_created: DateTime,
    /// Denormalized into each `series_last_seen` row so a billing read is a single index scan.
    #[cfg(feature = "plus")]
    pub organization_id: OrganizationId,
    /// `None` is a new item the creation ceiling refused, which the report skips.
    pub benchmark_cache: HashMap<BenchmarkNameId, Option<BenchmarkId>>,
    pub variant_cache: HashMap<(BenchmarkId, ParameterSet), Option<VariantId>>,
    pub measure_cache: HashMap<MeasureNameId, Option<MeasureId>>,
    pub threshold_cache: HashMap<MeasureId, Vec<Threshold>>,
    /// The thresholds with a changepoint model, by the measure each watches.
    #[cfg(feature = "plus")]
    pub changepoint_cache: HashMap<MeasureId, Vec<ChangepointWatch>>,
    /// Whether the report wrote lines for the changepoint task to scan, once its write
    /// committed.
    #[cfg(feature = "plus")]
    pub pending: bool,
    /// Whether each iteration's write queues the report for the changepoint task. A report that
    /// holds its results whole or not at all is queued by the write that makes it whole instead,
    /// so the task never reads results that a failure or a restart clears.
    #[cfg(feature = "plus")]
    pub queue_each_iteration: bool,
    /// The family of a BMF version 1 report, counted once [`Self::process`] has parsed it.
    pub family: Option<Family>,
    /// How the results parsed, once [`Self::process`] has parsed them.
    pub parse: Option<ParseRecord>,
    /// The counts a runner read of each execution's guest, which [`Self::process`] filters, folds,
    /// and stores with the job's own results once those are parsed.
    #[cfg(feature = "plus")]
    pub counters: counters::RunnerCounters,
}

impl ReportResults {
    pub fn new(
        report: &QueryReport,
        branch_id: BranchId,
        #[cfg(feature = "plus")] organization_id: OrganizationId,
    ) -> Self {
        Self {
            project_id: report.project_id,
            branch_id,
            head_id: report.head_id,
            testbed_id: report.testbed_id,
            spec_id: report.spec_id,
            report_id: report.id,
            report_created: report.created,
            #[cfg(feature = "plus")]
            organization_id,
            benchmark_cache: HashMap::new(),
            variant_cache: HashMap::new(),
            measure_cache: HashMap::new(),
            threshold_cache: HashMap::new(),
            #[cfg(feature = "plus")]
            changepoint_cache: HashMap::new(),
            #[cfg(feature = "plus")]
            pending: false,
            #[cfg(feature = "plus")]
            queue_each_iteration: true,
            family: None,
            parse: None,
            #[cfg(feature = "plus")]
            counters: counters::RunnerCounters::default(),
        }
    }

    /// Process report results by iterating over each iteration sequentially, where each
    /// iteration holds the payloads it returned, in order.
    ///
    /// The sequential per-iteration processing is load-bearing:
    /// each iteration performs a Phase 1 read (querying historical metrics via `metrics_data()`)
    /// followed by a Phase 2 write (committing new metrics).
    /// Iteration N+1's boundary detection must see iteration N's committed metrics,
    /// so iterations cannot be collapsed into a single deferred transaction.
    #[expect(
        clippy::too_many_arguments,
        reason = "cfg features add extra params, as does the report payload version"
    )]
    pub async fn process(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        iterations: &[Vec<&str>],
        adapter: Adapter,
        settings: JsonReportSettings,
        report_version: ReportBmfVersion,
        warnings: &mut ReportWarnings,
        #[cfg(feature = "plus")] usage: &mut u32,
    ) -> Result<(), HttpError> {
        #[cfg(feature = "otel")]
        let process_start = context.clock.now();

        self.load_thresholds(context).await?;

        // Each payload parses on its own, so the parse the report records is the same
        // whether an iteration returned one payload or several.
        let payloads: Vec<&str> = iterations.iter().flatten().copied().collect();
        let mut results_array =
            parse_payloads(&payloads, adapter, &settings, report_version, warnings)
                .await
                .inspect_err(|_| self.parse = Some(ParseRecord::FAILED))?;
        self.parse = Some(ParseRecord::parsed(&results_array, warnings));
        // Each payload names its benchmarks before the merge, so a value merges by the name it is
        // stored under.
        if report_version.version == BmfVersion::V1 {
            results_array.name_benchmarks(settings.benchmark_prefix.as_ref());
        }
        let (mut results_array, replaced) =
            results_array.merge_iterations(iterations.iter().map(Vec::len));
        warnings.ignore_with_count(ReportWarningResource::Metric, replaced);

        // The runner's counts are lines like the job's own: the filter, the fold, and the
        // thresholds treat both alike.
        #[cfg(feature = "plus")]
        let mut counters = std::mem::take(&mut self.counters);
        if let Some(measures) = &settings.measures {
            self.keep_measures(log, context, measures, &mut results_array)
                .await?;
            #[cfg(feature = "plus")]
            self.keep_measures(log, context, measures, &mut counters.results)
                .await?;
        }

        let skipped = results_array.skipped();

        // Fold is a BMF v0 operation and nothing else: the mean of per iteration
        // `p99` values is not the `p99` of the pooled sample. A v1 payload with fold
        // requested warns and ingests unfolded, one `report_benchmark` row per
        // iteration, because a harness upgrade must never turn a pipeline red.
        #[cfg_attr(
            not(feature = "plus"),
            expect(unused_mut, reason = "only a runner's counts join the results")
        )]
        let (mut results_array, mut unfoldable) =
            number_or_fold(iteration_numbers(iterations), results_array, settings.fold);
        // Folded apart from the job's own results, since a mean divides by the executions it is
        // over, and those with counts are not always those with results. Merged ahead of the
        // family, which a threshold on a count joins like any other line.
        #[cfg(feature = "plus")]
        if !counters.results.inner.is_empty() {
            let (counters, unfoldable_counters) =
                number_or_fold(counters.numbers, counters.results, settings.fold);
            unfoldable |= unfoldable_counters;
            counters::merge_counters(&mut results_array, counters);
        }
        if unfoldable {
            warnings.ignore_with_count(ReportWarningResource::Fold, 1);
        }

        // The whole report is parsed, so it is cut, and its family is counted, before the first
        // verdict.
        let checks = self.checks(context, &results_array).await?;
        let cut = cut_results(&mut results_array, &checks);
        let family = (report_version.version == BmfVersion::V1)
            .then(|| count_family(&results_array, &checks));
        self.family = family;
        self.warn_of_skipped(log, skipped + cut, warnings);

        for (iteration, results) in results_array {
            self.results(
                log,
                context,
                iteration,
                results,
                warnings,
                #[cfg(feature = "plus")]
                usage,
            )
            .await?;
        }

        #[cfg(feature = "otel")]
        {
            let duration_secs = process_start.elapsed_secs(context.clock.now());
            bencher_otel::ApiMeter::record(
                bencher_otel::ApiHistogram::ReportProcessDuration,
                duration_secs,
            );
        }

        Ok(())
    }

    /// The report's thresholds, by the measure each checks, and those with a changepoint model,
    /// by the measure each watches.
    async fn load_thresholds(&mut self, context: &ApiContext) -> Result<(), HttpError> {
        self.threshold_cache =
            Threshold::load(auth_conn!(context), self.branch_id, self.testbed_id).map_err(|e| {
                issue_error(
                    "Failed to load report thresholds",
                    "Failed to load the thresholds for a report:",
                    e,
                )
            })?;
        #[cfg(feature = "plus")]
        {
            self.changepoint_cache =
                ChangepointWatch::load(auth_conn!(context), self.branch_id, self.testbed_id)
                    .map_err(|e| {
                        issue_error(
                            "Failed to load report changepoint thresholds",
                            "Failed to load the thresholds with a changepoint model for a report:",
                            e,
                        )
                    })?;
        }
        Ok(())
    }

    async fn results(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        iteration: Iteration,
        results: AdapterResults,
        warnings: &mut ReportWarnings,
        #[cfg(feature = "plus")] usage: &mut u32,
    ) -> Result<(), HttpError> {
        let prepared_variants = self
            .prepare(log, context, iteration, results, warnings)
            .await?;

        // Compute metric count once before acquiring write lock. Metrics collapse
        // into their measure's point estimate, so this counts exactly the rows
        // `QueryMetric::usage` reads back: one per measure that named a `value`.
        let iteration_metric_count: i32 = prepared_variants
            .iter()
            .map(|variant| {
                i32::try_from(
                    variant
                        .measures
                        .iter()
                        .filter(|measure| measure.named.contains_key(&MetricName::value()))
                        .count(),
                )
                .unwrap_or(i32::MAX)
            })
            .fold(0i32, i32::saturating_add);

        #[cfg(feature = "plus")]
        let watched = prepared_variants.iter().any(|prepared| prepared.watched);

        // Phase 2: Write all data in a single transaction.
        #[cfg(feature = "otel")]
        let write_start = context.clock.now();

        write_transaction!(context, |conn| {
            // Series (testbed x benchmark x variant x measure) seen in this iteration,
            // upserted into the active-series cache in this same transaction so the
            // cache cannot drift from the metrics it bills.
            #[cfg(feature = "plus")]
            let mut series_keys: Vec<SeriesKey> = Vec::new();
            for prepared in prepared_variants {
                // The series this variant touches, taken before it is written out.
                #[cfg(feature = "plus")]
                let variant_series = prepared.series_keys(self.testbed_id);
                write_variant(conn, prepared, self.report_created)?;
                #[cfg(feature = "plus")]
                series_keys.extend(variant_series);
            }

            // Upsert metric count summary (count computed before acquiring write lock)
            super::upsert_metric_count(conn, self.report_id, iteration_metric_count)?;

            // Refresh each seen series' last_seen to this report's creation time, in the
            // same transaction as the metric inserts above. The series keys are distinct
            // within an iteration; repeats across iterations are idempotent.
            #[cfg(feature = "plus")]
            for series in series_keys {
                upsert_series_last_seen(
                    conn,
                    self.organization_id,
                    self.project_id,
                    series,
                    self.report_created,
                )?;
            }

            #[cfg(feature = "plus")]
            if watched && self.queue_each_iteration {
                PendingReport::insert(conn, self.report_id, context.clock.now())?;
            }
            diesel::QueryResult::Ok(())
        })
        .map_err(|e| {
            result_write_error(
                "Failed to write report results",
                "Failed to write report results in batch transaction:",
                e,
            )
        })?;

        #[cfg(feature = "otel")]
        {
            let duration_secs = write_start.elapsed_secs(context.clock.now());
            bencher_otel::ApiMeter::record(
                bencher_otel::ApiHistogram::ReportWriteDuration,
                duration_secs,
            );
        }

        #[cfg(feature = "plus")]
        {
            *usage =
                usage.saturating_add(u32::try_from(iteration_metric_count).unwrap_or(u32::MAX));
            self.pending |= watched;
        }

        Ok(())
    }

    /// Phase 1: Pre-compute all data using read connections.
    /// Resolve IDs (`get_or_create`), fetch historical data, compute boundaries.
    async fn prepare(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        iteration: Iteration,
        results: AdapterResults,
        warnings: &mut ReportWarnings,
    ) -> Result<Vec<PreparedVariant>, HttpError> {
        let units = results.units;
        let mut prepared_variants = Vec::with_capacity(results.inner.len());

        // A BMF v1 entry that names no measure measured nothing, so it writes
        // nothing: its variant is never resolved, it writes no
        // `report_benchmark` row, it touches no series, and it bills nothing.
        //
        // Gated on the version because BMF v0 says the same thing with `{"bench": {}}`
        // and has always written that row on the benchmark's empty variant.
        // Skipping every empty variant would move a v0 payload, which this whole
        // layer promises not to do.
        let skip_empty_variants = results.version == BmfVersion::V1;

        for (benchmark, entries) in results.inner {
            // If benchmark name is ignored then strip the special suffix before querying
            let (benchmark, ignore_benchmark) = strip_ignore_suffix(benchmark);
            let Some(benchmark_id) = self.benchmark_id(log, context, benchmark).await? else {
                warnings.skip(ReportWarningResource::Benchmark);
                continue;
            };
            // A benchmark reports one result per variant, and
            // each is its own `report_benchmark` row with its own series history.
            for (parameters, metrics) in entries {
                if skip_empty_variants && metrics.inner.is_empty() {
                    continue;
                }
                let Some(prepared) = self
                    .prepare_variant(
                        log,
                        context,
                        iteration,
                        benchmark_id,
                        ignore_benchmark,
                        parameters,
                        metrics,
                        &units,
                        warnings,
                    )
                    .await?
                else {
                    continue;
                };
                // A v1 variant whose every measure the ceiling refused measured nothing too.
                if skip_empty_variants && prepared.measures.is_empty() {
                    continue;
                }
                prepared_variants.push(prepared);
            }
        }

        Ok(prepared_variants)
    }

    /// Phase 1: Prepare all data for a single variant (reads + compute only),
    /// or `None` if the creation ceiling refused the variant.
    #[expect(
        clippy::too_many_arguments,
        reason = "a variant is a benchmark, its parameters, and its metrics with their units"
    )]
    async fn prepare_variant(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        iteration: Iteration,
        benchmark_id: BenchmarkId,
        ignore_benchmark: bool,
        parameters: ParameterSet,
        metrics: AdapterMetrics,
        units: &MeasureUnits,
        warnings: &mut ReportWarnings,
    ) -> Result<Option<PreparedVariant>, HttpError> {
        // Resolved here in Phase 1, alongside the benchmark and the measures, so the
        // Phase 2 write transaction stays read free and never nests a transaction.
        let Some(variant_id) = self
            .variant_id(log, context, benchmark_id, parameters.clone())
            .await?
        else {
            warnings.skip(ReportWarningResource::Variant);
            return Ok(None);
        };

        let insert_report_benchmark =
            InsertReportBenchmark::from_json(self.report_id, iteration, benchmark_id, variant_id);

        let mut prepared_measures = Vec::with_capacity(metrics.inner.len());
        #[cfg(feature = "plus")]
        let mut watched = false;
        for (measure_key, metric) in metrics.inner {
            let units = units.get(&measure_key);
            let Some(measure_id) = self.measure_id(log, context, measure_key, units).await? else {
                warnings.skip(ReportWarningResource::Measure);
                continue;
            };
            let named = metric.inner;

            let mut detections: HashMap<MetricName, Vec<PreparedDetection>> = HashMap::new();
            for threshold in self.threshold_cache.get(&measure_id).into_iter().flatten() {
                if !threshold.checks(&parameters) {
                    continue;
                }
                let Some(value) = named.get(&threshold.metric).copied() else {
                    warnings.skip(ReportWarningResource::Threshold);
                    continue;
                };
                let name = threshold.metric.clone();
                let detector = Detector {
                    report_id: self.report_id,
                    head_id: self.head_id,
                    testbed_id: self.testbed_id,
                    spec_id: self.spec_id,
                    measure_id,
                    threshold: threshold.clone(),
                    family: self.family,
                };
                let detection = detector.prepare_detection(
                    log,
                    auth_conn!(context),
                    benchmark_id,
                    variant_id,
                    value.into_inner(),
                    ignore_benchmark,
                )?;
                detections.entry(name).or_default().push(detection);
            }

            #[cfg(feature = "plus")]
            {
                watched |= ChangepointWatch::watching(
                    self.changepoint_cache
                        .get(&measure_id)
                        .map_or(&[][..], Vec::as_slice),
                    &parameters,
                    &named,
                )
                .next()
                .is_some();
            }

            prepared_measures.push(PreparedMeasure {
                measure_id,
                named,
                detections,
            });
        }

        Ok(Some(PreparedVariant {
            insert_report_benchmark,
            measures: prepared_measures,
            #[cfg(feature = "plus")]
            watched,
        }))
    }

    /// The thresholds that check each measure of the results. A measure the project does not hold
    /// yet has no threshold, so it is looked up and never created.
    async fn checks(
        &self,
        context: &ApiContext,
        results_array: &[(Iteration, AdapterResults)],
    ) -> Result<Checks<'_>, HttpError> {
        let mut checks = Checks::new();
        if self.threshold_cache.is_empty() {
            return Ok(checks);
        }
        let conn = auth_conn!(context);
        for (_, results) in results_array {
            for metrics in results.inner.values().flat_map(BenchmarkEntries::values) {
                for measure in metrics.inner.keys() {
                    if checks.contains_key(measure) {
                        continue;
                    }
                    // A read error must fail the report, not count the measure as not held.
                    let measure_id = QueryMeasure::find_name_id(measure, |eq_name_id| {
                        schema::measure::table
                            .filter(schema::measure::project_id.eq(self.project_id))
                            .filter(eq_name_id)
                            .select(schema::measure::id)
                            .first::<MeasureId>(conn)
                    })
                    .optional()
                    .map_err(|e| {
                        issue_error(
                            "Failed to count the checks of the report",
                            &format!(
                                "Failed to resolve a measure to count the checks of report ({}):",
                                self.report_id
                            ),
                            e,
                        )
                    })?;
                    let thresholds = measure_id
                        .and_then(|measure_id| self.threshold_cache.get(&measure_id))
                        .map_or(&[][..], Vec::as_slice);
                    checks.insert(measure.clone(), thresholds);
                }
            }
        }
        Ok(checks)
    }

    /// Log and count what the report skips, and warn of it. The adapter counts what it skipped, but
    /// only here are the providers in scope.
    fn warn_of_skipped(&self, log: &Logger, skipped: Skipped, warnings: &mut ReportWarnings) {
        let report_id = self.report_id;
        if !skipped.is_empty() {
            slog::warn!(
                log,
                "Skipped what failed to parse or passed a limit for report ({report_id}): {skipped:?}"
            );
        }
        let Skipped {
            benchmarks,
            variants,
            measures,
            metrics,
        } = skipped;
        #[cfg(feature = "otel")]
        if metrics > 0 {
            bencher_otel::ApiMeter::increment_by(
                bencher_otel::ApiCounter::MetricNamesDropped,
                u64::try_from(metrics).unwrap_or(u64::MAX),
            );
        }
        warnings.skip_with_count(ReportWarningResource::Benchmark, benchmarks);
        warnings.skip_with_count(ReportWarningResource::Variant, variants);
        warnings.skip_with_count(ReportWarningResource::Measure, measures);
        warnings.skip_with_count(ReportWarningResource::Metric, metrics);
    }

    /// Resolve each listed measure as a report resolves any measure, creating it if needed, then
    /// drop every result measure that is not one of them, before any metric is stored.
    async fn keep_measures(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        measures: &MeasureFilter,
        results_array: &mut AdapterResultsArray,
    ) -> Result<(), HttpError> {
        if measures.measures().is_empty() {
            return Ok(());
        }
        let mut listed = HashSet::with_capacity(measures.measures().len());
        // A listed measure the creation ceiling refused stays, so its results warn of the skip.
        let mut kept = HashSet::new();
        for measure in measures.measures() {
            let measure_id = if let NameId::Uuid(_) = measure {
                self.held_measure(context, measure).await?
            } else {
                let units = results_array
                    .inner
                    .iter()
                    .find_map(|results| results.units.get(measure));
                let measure_id = self
                    .measure_id(log, context, measure.clone(), units)
                    .await?;
                if measure_id.is_none() {
                    kept.insert(measure.clone());
                }
                measure_id
            };
            listed.extend(measure_id);
        }
        for measure in results_array.measures() {
            if let Some(measure_id) = self.held_measure(context, measure).await?
                && listed.contains(&measure_id)
            {
                kept.insert(measure.clone());
            }
        }
        results_array.retain_measures(|measure| kept.contains(measure));
        Ok(())
    }

    /// The measure the project holds by `measure`, found without creating it.
    async fn held_measure(
        &self,
        context: &ApiContext,
        measure: &MeasureNameId,
    ) -> Result<Option<MeasureId>, HttpError> {
        QueryMeasure::from_name_id(auth_conn!(context), self.project_id, measure)
            .map(|measure| Some(measure.id))
            .or_else(|e| if is_not_found(&e) { Ok(None) } else { Err(e) })
    }

    async fn benchmark_id(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        benchmark: BenchmarkNameId,
    ) -> Result<Option<BenchmarkId>, HttpError> {
        Ok(if let Some(id) = self.benchmark_cache.get(&benchmark) {
            *id
        } else {
            let benchmark_id = past_the_ceiling(
                log,
                QueryBenchmark::get_or_create(context, self.project_id, &benchmark).await,
            )?;
            self.benchmark_cache.insert(benchmark, benchmark_id);
            benchmark_id
        })
    }

    /// The variant's row, keyed on both the benchmark and its parameters:
    /// one benchmark has many variants.
    async fn variant_id(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        benchmark_id: BenchmarkId,
        parameters: ParameterSet,
    ) -> Result<Option<VariantId>, HttpError> {
        let key = (benchmark_id, parameters);
        Ok(if let Some(id) = self.variant_cache.get(&key) {
            *id
        } else {
            let variant_id = past_the_ceiling(
                log,
                QueryVariant::get_or_create(context, self.project_id, benchmark_id, &key.1).await,
            )?;
            self.variant_cache.insert(key, variant_id);
            variant_id
        })
    }

    async fn measure_id(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        measure: MeasureNameId,
        units: Option<&ResourceName>,
    ) -> Result<Option<MeasureId>, HttpError> {
        Ok(if let Some(id) = self.measure_cache.get(&measure) {
            *id
        } else {
            let measure_id = past_the_ceiling(
                log,
                QueryMeasure::get_or_create_with_units(context, self.project_id, &measure, units)
                    .await,
            )?;
            self.measure_cache.insert(measure, measure_id);
            measure_id
        })
    }
}

/// Parse each payload on its own with `adapter`, at the report's BMF version and settings, or
/// refuse them as a report refuses results it cannot read.
///
/// The parse runs on the blocking pool, so that a long one never holds a thread that serves other
/// requests.
pub async fn parse_payloads(
    payloads: &[&str],
    adapter: Adapter,
    settings: &JsonReportSettings,
    report_version: ReportBmfVersion,
    warnings: &mut ReportWarnings,
) -> Result<AdapterResultsArray, HttpError> {
    let adapter_settings = adapter_settings_at(settings.average, report_version.version, warnings);
    let payloads: Vec<String> = payloads.iter().copied().map(ToOwned::to_owned).collect();
    let (results_array, reserved_key) = on_blocking_pool(move || {
        let payloads: Vec<&str> = payloads.iter().map(String::as_str).collect();
        AdapterResultsArray::new(&payloads, adapter, adapter_settings).map(|results_array| {
            let reserved_key = results_array
                .reserved_parameter_key()
                .map(ToOwned::to_owned);
            (results_array, reserved_key)
        })
    })
    .await
    .map_err(|e| match e {
        // The adapter is right and the version is wrong, so no adapter hint.
        AdapterError::BmfVersion { parsed, .. } => report_version.refusal(parsed),
        AdapterError::V1Only(adapter) => report_version.v1_only(adapter),
        // The refusal names the adapter that reads these results, or the adapter is right and
        // the harness reports the run failed, so no adapter hint.
        AdapterError::JmhLookalike(_) | AdapterError::FailedRun { .. } => api_error(ErrorCode::AdapterFailed,
            format!("Failed to convert results with adapter ({adapter} | {settings:?}): {e}"),
        ),
        AdapterError::Valid(_) | AdapterError::BenchmarkUnits(_) | AdapterError::Convert(_) => {
            api_error(ErrorCode::AdapterFailed, format!(
                "Failed to convert results with adapter ({adapter} | {settings:?}): {e}\n\nAre you sure {adapter} is the right adapter?\nRead more about adapters here: https://bencher.dev/docs/concepts/adapters/"
            ))
        },
    })?;
    if let Some(key) = reserved_key {
        return Err(reserved_parameter_key_error(&key));
    }
    Ok(results_array)
}

/// A client wrote a parameter key only Bencher writes, which the error names with every character
/// that does not show escaped.
pub fn reserved_parameter_key_error(key: &str) -> HttpError {
    api_error(
        ErrorCode::ParameterKeyReserved,
        format!(
            "The parameter key `{key}` is reserved: only Bencher writes a key that reads as if it starts with `{prefix}`, in any case or compatible form.",
            key = key.escape_debug(),
            prefix = ParameterKey::RESERVED_PREFIX,
        ),
    )
}

/// What `work` returns, run on the blocking pool. A panic in `work` goes on in the caller, as if
/// the caller had run it.
///
/// Only the end of the runtime cancels `work`, and it ends the caller too, so the caller then waits
/// for that. An error would be recorded as results that do not parse, which nothing found out.
async fn on_blocking_pool<T, F>(work: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(output) => output,
        Err(error) => match error.try_into_panic() {
            Ok(panic) => resume_unwind(panic),
            Err(_cancelled) => pending().await,
        },
    }
}

/// The settings a report reads its results with: no average at version 1, where every average
/// a harness reports is its own metric, so a requested one is ignored with a warning.
fn adapter_settings_at(
    average: Option<JsonAverage>,
    bmf_version: BmfVersion,
    warnings: &mut ReportWarnings,
) -> AdapterSettings {
    if bmf_version == BmfVersion::V1 && average.is_some() {
        warnings.ignore_with_count(ReportWarningResource::Average, 1);
        return AdapterSettings::new(None, bmf_version);
    }
    AdapterSettings::new(average, bmf_version)
}

/// The number of each iteration that returned a payload. An iteration keeps its number even
/// after one that returned nothing, so the same iteration of 2 reports holds the same number.
fn iteration_numbers(iterations: &[Vec<&str>]) -> Vec<Iteration> {
    iterations
        .iter()
        .enumerate()
        .filter(|(_, payloads)| !payloads.is_empty())
        .map(|(number, _)| number.into())
        .collect()
}

/// Each iteration's results under its number, or 1 iteration that folds them all with `fold`, and
/// whether results that cannot fold were left as they are. No results fold into no iteration.
fn number_or_fold(
    numbers: Vec<Iteration>,
    results_array: AdapterResultsArray,
    fold: Option<JsonFold>,
) -> (Vec<(Iteration, AdapterResults)>, bool) {
    let (results_array, unfoldable) = if let Some(fold) = fold
        && !results_array.inner.is_empty()
    {
        match results_array.foldable() {
            Ok(foldable) => {
                let folded = foldable.fold(fold).into();
                return (vec![(Iteration::default(), folded)], false);
            },
            Err(results_array) => (results_array, true),
        }
    } else {
        (results_array, false)
    };
    let numbered = numbers.into_iter().zip(results_array.inner).collect();
    (numbered, unfoldable)
}

/// The thresholds that check each measure of a report's results, as the results name it.
type Checks<'a> = HashMap<MeasureNameId, &'a [Threshold]>;

/// The thresholds that check a metric of a measure at a variant.
fn checks_of<'a>(
    checks: &Checks<'a>,
    parameters: &ParameterSet,
    measure: &MeasureNameId,
    metric: &AdapterMetric,
) -> impl Iterator<Item = &'a Threshold> {
    let thresholds = checks.get(measure).copied().unwrap_or_default();
    thresholds.iter().filter(move |threshold| {
        threshold.checks(parameters) && metric.inner.contains_key(&threshold.metric)
    })
}

/// Cut the results to the first ones that a report stores, up to [`MAX_REPORT_ITERATIONS`] and
/// [`MAX_REPORT_ROWS`], and return what is cut, counted as skipped.
fn cut_results(
    results_array: &mut Vec<(Iteration, AdapterResults)>,
    checks: &Checks<'_>,
) -> Skipped {
    let mut cut = Skipped::default();
    let mut left = MAX_REPORT_ROWS;
    let mut kept = 0;
    for (index, (_, results)) in results_array.iter_mut().enumerate() {
        if index == MAX_REPORT_ITERATIONS {
            left = 0;
        }
        cut = cut
            + results.cut(&mut left, |parameters, measure, metric| {
                metric.inner.len() + checks_of(checks, parameters, measure, metric).count()
            });
        if left > 0 || !results.is_empty() {
            kept = index + 1;
        }
    }
    results_array.truncate(kept);
    cut
}

/// Count each check a threshold will make in the report into its family, whether or not the line
/// has the history to test.
fn count_family(results_array: &[(Iteration, AdapterResults)], checks: &Checks<'_>) -> Family {
    let mut family = Family::default();
    for (_, results) in results_array {
        for (parameters, metrics) in results.inner.values().flatten() {
            for (measure, metric) in &metrics.inner {
                for threshold in checks_of(checks, parameters, measure, metric) {
                    family.count(&threshold.model);
                }
            }
        }
    }
    family
}

/// How a report's results parsed, as the report records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseRecord {
    pub resolved_adapter: Option<Adapter>,
    pub outcome: ParseOutcome,
}

impl ParseRecord {
    pub const FAILED: Self = Self {
        resolved_adapter: None,
        outcome: ParseOutcome::Failed,
    };

    /// The record of results that parsed, which keeps the first iteration's leaf
    /// adapter and warns of every iteration that resolved to another.
    fn parsed(results_array: &AdapterResultsArray, warnings: &mut ReportWarnings) -> Self {
        warnings.ignore_with_count(
            ReportWarningResource::Adapter,
            results_array.mixed_adapters(),
        );
        Self {
            resolved_adapter: results_array.resolved_adapter(),
            outcome: if results_array.has_metrics() {
                ParseOutcome::Parsed
            } else {
                ParseOutcome::Empty
            },
        }
    }

    pub fn update(self, conn: &mut DbConnection, report_id: ReportId) -> diesel::QueryResult<()> {
        let Self {
            resolved_adapter,
            outcome,
        } = self;
        diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
            .set((
                schema::report::resolved_adapter.eq(resolved_adapter),
                schema::report::parse_outcome.eq(outcome),
            ))
            .execute(conn)
            .and_then(touched)
            .map(drop)
    }
}

/// The [`naming_write_error`] of a write of a report's results.
pub(super) fn result_write_error(
    title: &str,
    body: &str,
    error: diesel::result::Error,
) -> HttpError {
    naming_write_error(
        "the report, or a benchmark, variant, measure, threshold, or model that its results name,",
        title,
        body,
        error,
    )
}

/// The BMF version a report reads its results at, and where that version came from.
#[derive(Debug, Clone, Copy)]
pub struct ReportBmfVersion {
    pub version: BmfVersion,
    pub source: BmfVersionSource,
}

impl ReportBmfVersion {
    /// The version a report declared, or else its project's.
    pub fn new(declared: Option<BmfVersion>, project: BmfVersion) -> Self {
        if let Some(version) = declared {
            Self {
                version,
                source: BmfVersionSource::Declared,
            }
        } else {
            Self {
                version: project,
                source: BmfVersionSource::Project,
            }
        }
    }

    /// The version a remote job's results are read at: its report's, then its job config's, then
    /// version 0.
    pub fn job(report: Option<BmfVersion>, config: Option<BmfVersion>) -> Self {
        Self {
            version: report.or(config).unwrap_or_default(),
            source: BmfVersionSource::Job,
        }
    }

    /// The 400 for results that parsed at the other version, naming every fix this server
    /// takes.
    fn refusal(self, parsed: BmfVersion) -> HttpError {
        let Self { version, source } = self;
        api_error(
            ErrorCode::BmfVersionMismatch,
            match source {
                BmfVersionSource::Declared => format!(
                    "Results parsed as BMF version {parsed}, but the report declared `bmf_version` {version}. Send BMF version {version} results, or declare `bmf_version` {parsed}. {} {}",
                    move_sentence(parsed),
                    cli_sentence(parsed)
                ),
                BmfVersionSource::Project => format!(
                    "Results parsed as BMF version {parsed}, but the report declared no `bmf_version`, so it was read at its project's BMF version, {version}. Send BMF version {version} results, or declare `bmf_version` {parsed} through the API. {} {}",
                    move_sentence(parsed),
                    cli_sentence(parsed)
                ),
                BmfVersionSource::Job => format!(
                    "Results parsed as BMF version {parsed}, but the remote job was accepted at BMF version {version}. Send BMF version {version} results, or run the job again at BMF version {parsed}: declare `bmf_version` {parsed} through the API, or, for a run that declares none, have {} move the project to BMF version {parsed} with `bencher project update --bmf-version {parsed}`.",
                    mover(parsed)
                ),
            },
        )
    }

    /// The 400 for an adapter that reads results at version 1 only, on a report read at
    /// version 0.
    fn v1_only(self, adapter: Adapter) -> HttpError {
        let Self { version, source } = self;
        let to = BmfVersion::V1;
        api_error(
            ErrorCode::BmfVersionMismatch,
            match source {
                BmfVersionSource::Declared => format!(
                    "`{adapter}` reads results at BMF version {to} only, but the report declared `bmf_version` {version}. Declare `bmf_version` {to} to read them. {}",
                    move_sentence(to)
                ),
                BmfVersionSource::Project => format!(
                    "`{adapter}` reads results at BMF version {to} only, and this project is at BMF version {version}. A user who can edit the project can move it to BMF version {to} with `bencher project update --bmf-version {to}`."
                ),
                BmfVersionSource::Job => format!(
                    "`{adapter}` reads results at BMF version {to} only, and the remote job was accepted at BMF version {version}. Run the job again at BMF version {to}: declare `bmf_version` {to} through the API, or, for a run that declares none, have {} move the project to BMF version {to} with `bencher project update --bmf-version {to}`.",
                    mover(to)
                ),
            },
        )
    }
}

/// The project's move to `to`, which fixes a declared version too, as the `bencher` CLI declares
/// the version it reads from the project.
fn move_sentence(to: BmfVersion) -> String {
    let mover = if to == BmfVersion::V1 {
        "A user who can edit the project can also move it"
    } else {
        "A server admin can also move the project"
    };
    format!("{mover} to BMF version {to} with `bencher project update --bmf-version {to}`.")
}

/// The `bencher` CLI's fix, read both by a current CLI and by one too old to know the flag.
fn cli_sentence(parsed: BmfVersion) -> String {
    format!(
        "With a current `bencher` CLI, pass `--adapter json_v{parsed}` (upgrade if it does not know the flag)."
    )
}

/// Who can move a project to `to`: a user who can edit it moves it to version 1, and only a
/// server admin moves it anywhere else.
fn mover(to: BmfVersion) -> &'static str {
    if to == BmfVersion::V1 {
        "a user who can edit the project"
    } else {
        "a server admin"
    }
}

/// Where a report's BMF version came from.
#[derive(Debug, Clone, Copy)]
pub enum BmfVersionSource {
    /// The report declared it.
    Declared,
    /// The report declared none, so it is its project's.
    Project,
    /// A remote job's run pinned it when the run was accepted.
    Job,
}

/// Pre-computed data for a single variant within a report iteration.
struct PreparedVariant {
    insert_report_benchmark: InsertReportBenchmark,
    measures: Vec<PreparedMeasure>,
    /// Whether a changepoint model watches a line of this variant.
    #[cfg(feature = "plus")]
    watched: bool,
}

impl PreparedVariant {
    /// The series this variant bills: one per measure, however many names the
    /// measure carried.
    #[cfg(feature = "plus")]
    fn series_keys(&self, testbed_id: TestbedId) -> Vec<SeriesKey> {
        self.measures
            .iter()
            .map(|prepared_measure| SeriesKey {
                testbed_id,
                benchmark_id: self.insert_report_benchmark.benchmark_id,
                variant_id: self.insert_report_benchmark.variant_id,
                measure_id: prepared_measure.measure_id,
            })
            .collect()
    }
}

/// Phase 2: write one variant's `report_benchmark` row, every named metric row
/// under it, and the boundary and alert its point estimate earned.
///
/// Runs inside the ingest write transaction and opens none of its own.
fn write_variant(
    conn: &mut DbConnection,
    prepared: PreparedVariant,
    report_created: DateTime,
) -> diesel::QueryResult<()> {
    let PreparedVariant {
        insert_report_benchmark,
        measures,
        #[cfg(feature = "plus")]
            watched: _,
    } = prepared;
    let report_id = insert_report_benchmark.report_id;

    diesel::insert_into(schema::report_benchmark::table)
        .values(&insert_report_benchmark)
        .execute(conn)?;
    let report_benchmark_id: ReportBenchmarkId =
        diesel::select(last_insert_rowid()).get_result(conn)?;

    for prepared_measure in measures {
        let PreparedMeasure {
            measure_id,
            named,
            mut detections,
        } = prepared_measure;

        let mut insert_named = Vec::with_capacity(named.len());
        for (name, value) in named {
            let insert_metric = InsertMetric::named(
                report_benchmark_id,
                measure_id,
                name.clone(),
                value.into_inner(),
            );
            let Some(prepared_detections) = detections.remove(&name) else {
                insert_named.push(insert_metric);
                continue;
            };
            diesel::insert_into(schema::metric::table)
                .values(&insert_metric)
                .execute(conn)?;
            let metric_id = diesel::select(last_insert_rowid()).get_result(conn)?;
            for prepared_detection in prepared_detections {
                prepared_detection.write(conn, report_id, report_created, metric_id)?;
            }
        }

        if !insert_named.is_empty() {
            diesel::insert_into(schema::metric::table)
                .values(&insert_named)
                .execute(conn)?;
        }
    }

    Ok(())
}

/// Pre-computed data for a single measure at one variant.
struct PreparedMeasure {
    measure_id: MeasureId,
    /// Every metric the measure reported, in lexicographic order.
    named: NamedMap,
    detections: HashMap<MetricName, Vec<PreparedDetection>>,
}

fn strip_ignore_suffix(benchmark: BenchmarkNameId) -> (BenchmarkNameId, bool) {
    match benchmark {
        BenchmarkNameId::Uuid(uuid) => (BenchmarkNameId::Uuid(uuid), false),
        BenchmarkNameId::Slug(slug) => {
            // If the benchmark name ends with `-bencher-ignore`, strip the suffix and mark as ignored.
            // This value will be considered a name and not a slug for backwards compatibility.
            let slug_name = BenchmarkName::from(Slug::from(slug.clone()));
            let (name, is_ignored) = slug_name.strip_ignore();
            (
                if is_ignored {
                    BenchmarkNameId::Name(name)
                } else {
                    BenchmarkNameId::Slug(slug)
                },
                is_ignored,
            )
        },
        BenchmarkNameId::Name(name) => {
            let (name, is_ignored) = name.strip_ignore();
            (BenchmarkNameId::Name(name), is_ignored)
        },
    }
}

#[cfg(test)]
mod tests {
    use bencher_adapter::{AdapterResults, AdapterResultsArray};
    use bencher_json::{
        BenchmarkNameId, BmfVersion,
        project::report::{
            Adapter, JsonAverage, JsonReportSettings, JsonReportWarning, ParseOutcome,
            ReportWarningAction, ReportWarningResource,
        },
        runner::{JsonIterationOutput, JsonJobConfig},
    };
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use std::{
        future::poll_fn,
        pin::pin,
        sync::mpsc,
        task::{Context, Poll, Waker},
    };

    use super::{
        ParseRecord, ReportBmfVersion, adapter_settings_at, counters::RunnerCounters,
        on_blocking_pool, parse_payloads, strip_ignore_suffix,
    };
    use crate::{
        model::project::report::warning::{ReportWarnings, get_report_warnings},
        schema,
        test_util::{
            create_base_entities, create_branch_with_head, create_head_version, create_report,
            create_testbed, create_version, setup_test_db,
        },
    };

    fn one_blocking_thread() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .expect("Failed to build the runtime")
    }

    /// What `work` returns, which has to wait for the blocking pool while the pool's only thread is
    /// held, however often the runtime's own thread is free.
    fn on_a_held_pool<F: Future>(work: F) -> F::Output {
        one_blocking_thread().block_on(async {
            let (release, released) = mpsc::sync_channel::<()>(1);
            let hold = tokio::task::spawn_blocking(move || released.recv());
            let mut work = pin!(work);
            for turn in 0..8 {
                let waits = poll_fn(|cx| Poll::Ready(work.as_mut().poll(cx).is_pending())).await;
                assert!(waits, "the work did not wait for the pool at turn {turn}");
                tokio::task::yield_now().await;
            }

            release.send(()).expect("Failed to release the thread");
            hold.await
                .expect("Failed to join the held thread")
                .expect("Failed to hold the thread");
            work.await
        })
    }

    /// Kills: a parse on the thread that polls it, in the caller or in a task of its own.
    #[test]
    fn parse_payloads_runs_on_the_blocking_pool() {
        let results = on_a_held_pool(parse_payloads(
            &[r#"{"bench":{"latency":{"value":1.0}}}"#, "{}"],
            Adapter::JsonV0,
            &JsonReportSettings::default(),
            ReportBmfVersion::new(Some(BmfVersion::V0), BmfVersion::V0),
            &mut ReportWarnings::default(),
        ))
        .expect("Failed to parse the payloads");
        assert_eq!(results.inner.len(), 2);
    }

    /// Kills: a runner's counts put together on the thread that polls it, in the caller or in a
    /// task of its own.
    #[test]
    fn runner_counters_are_made_on_the_blocking_pool() {
        let config: JsonJobConfig = serde_json::from_value(serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": bencher_json::ProjectUuid::new(),
            "image": "registry.bencher.dev/my-project/client:v1",
            "digest": format!("sha256:{}", "0".repeat(64)),
            "timeout": 60,
            "profile": true,
        }))
        .expect("Failed to read the job's config");
        let runs: Vec<JsonIterationOutput> = serde_json::from_value(serde_json::json!([{
            "exit_code": 0,
            "counters": [{
                "event": "instructions",
                "ring": "user",
                "value": 1,
                "raw": 2,
                "baseline": 1,
            }],
        }]))
        .expect("Failed to read the runs");
        let counters = on_a_held_pool(RunnerCounters::new(
            &slog::Logger::root(slog::Discard, slog::o!()),
            &config,
            BmfVersion::V1,
            &runs,
        ));
        assert_eq!(counters.results.inner.len(), 1);
    }

    /// Kills: a panic on the pool that becomes an error, which a caller would record as results
    /// that it cannot read, or that is lost.
    #[tokio::test]
    async fn on_blocking_pool_goes_on_with_a_panic() {
        let error = tokio::spawn(on_blocking_pool(|| panic!("the parse panicked")))
            .await
            .map(|()| "no panic")
            .expect_err("the caller panics");
        assert_eq!(
            error.into_panic().downcast_ref::<&str>(),
            Some(&"the parse panicked")
        );
    }

    /// Work that a runtime which is shutting down cancels gives its caller nothing.
    ///
    /// Kills: a cancelled parse that becomes an error, which a caller would record as results that
    /// it cannot read.
    #[test]
    fn on_blocking_pool_ends_with_its_runtime() {
        let runtime = one_blocking_thread();
        let handle = runtime.handle().clone();
        runtime.shutdown_background();
        let _guard = handle.enter();
        let mut work = pin!(on_blocking_pool(|| ()));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(work.as_mut().poll(&mut cx).is_pending());
    }

    /// A report whose iterations resolve to different leaves records the first,
    /// and warns once for each iteration whose leaf it set aside.
    #[test]
    fn parse_record_keeps_the_first_leaf_and_warns_of_the_rest() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000020",
        );
        let testbed_id = create_testbed(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000030",
            "localhost",
            "localhost",
        );
        let version_id = create_version(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000040",
            0,
            None,
        );
        create_head_version(&mut conn, branch.head_id, version_id);
        let report_id = create_report(
            &mut conn,
            "00000000-0000-0000-0000-000000000050",
            base.project_id,
            branch.head_id,
            version_id,
            testbed_id,
        );

        let results_array = AdapterResultsArray::from_iterations(
            [
                Adapter::JsonV1,
                Adapter::RustBench,
                Adapter::JsonV1,
                Adapter::RustCriterion,
            ]
            .map(|leaf| AdapterResults {
                resolved_adapter: Some(leaf),
                ..AdapterResults::default()
            })
            .to_vec(),
        );
        let mut warnings = ReportWarnings::default();
        let parse = ParseRecord::parsed(&results_array, &mut warnings);
        assert_eq!(
            parse,
            ParseRecord {
                resolved_adapter: Some(Adapter::JsonV1),
                outcome: ParseOutcome::Empty,
            }
        );

        parse
            .update(&mut conn, report_id)
            .expect("Failed to record the parse");
        warnings
            .insert(&mut conn, report_id)
            .expect("Failed to write the warnings");
        let recorded: (Option<Adapter>, Option<ParseOutcome>) = schema::report::table
            .filter(schema::report::id.eq(report_id))
            .select((
                schema::report::resolved_adapter,
                schema::report::parse_outcome,
            ))
            .first(&mut conn)
            .expect("Failed to read the report");
        assert_eq!(recorded, (Some(Adapter::JsonV1), Some(ParseOutcome::Empty)));
        assert_eq!(
            get_report_warnings(&mut conn, report_id).expect("Failed to read the warnings"),
            Some(vec![JsonReportWarning {
                resource: ReportWarningResource::Adapter,
                action: ReportWarningAction::Ignore,
                count: 2,
            }])
        );
    }

    /// Kills: an average at version 1 that still reaches the adapter or is ignored without a
    /// warning, a warning at version 1 with no average, and an average at version 0 that is
    /// dropped, changed, or warned of.
    #[test]
    fn adapter_settings_at_withholds_the_average_at_version_1() {
        let mut warnings = ReportWarnings::default();
        let settings =
            adapter_settings_at(Some(JsonAverage::Median), BmfVersion::V0, &mut warnings);
        assert!(
            matches!(settings.average, Some(JsonAverage::Median)),
            "{settings:?}"
        );
        assert_eq!(settings.bmf_version, BmfVersion::V0);
        assert_eq!(warnings, ReportWarnings::default());

        let settings = adapter_settings_at(None, BmfVersion::V1, &mut warnings);
        assert!(settings.average.is_none(), "{settings:?}");
        assert_eq!(settings.bmf_version, BmfVersion::V1);
        assert_eq!(warnings, ReportWarnings::default());

        let settings =
            adapter_settings_at(Some(JsonAverage::Median), BmfVersion::V1, &mut warnings);
        assert!(settings.average.is_none(), "{settings:?}");
        assert_eq!(settings.bmf_version, BmfVersion::V1);
        let mut expected = ReportWarnings::default();
        expected.ignore_with_count(ReportWarningResource::Average, 1);
        assert_eq!(warnings, expected);
    }

    #[test]
    fn strip_ignore_suffix_with_suffix() {
        let name: BenchmarkNameId = "my-bench-bencher-ignore".parse().unwrap();
        let (stripped, is_ignored) = strip_ignore_suffix(name);
        assert!(is_ignored);
        assert_eq!(stripped.to_string(), "my-bench");
    }

    #[test]
    fn strip_ignore_suffix_without_suffix() {
        let name: BenchmarkNameId = "my-bench".parse().unwrap();
        let (original, is_ignored) = strip_ignore_suffix(name);
        assert!(!is_ignored);
        assert_eq!(original.to_string(), "my-bench");
    }
}
