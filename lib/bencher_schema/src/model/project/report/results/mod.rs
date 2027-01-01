use std::{
    collections::{HashMap, HashSet},
    future::pending,
    panic::resume_unwind,
};

use bencher_adapter::{
    AdapterResults,
    results::{
        adapter_metrics::{AdapterMetric, AdapterMetrics, NamedMap},
        adapter_results::{BenchmarkEntries, MeasureUnits, Skipped},
    },
};
use bencher_json::{
    BenchmarkName, BenchmarkNameId, BmfVersion, DateTime, MeasureNameId, MeasureSlug, MetricName,
    NameId, ParameterKey, ParameterSet, ResourceName, Slug,
    project::{
        measure::MeasureUuid,
        report::{
            Adapter, Iteration, JsonReportSettings, MAX_REPORT_COMPARISONS, MeasureFilter,
            ReportWarningResource,
        },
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
        project_setup::{QueryProjectSetup, SetupWrite},
        series::{SeriesKey, upsert_series_last_seen},
        threshold::{changepoint_pending::PendingReport, changepoint_scan::ChangepointWatch},
    },
};
use crate::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{
        ErrorCode, api_error, is_not_found, issue_error, naming_write_error, past_the_ceiling,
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
pub mod held;
pub mod reader;

#[cfg(feature = "plus")]
use counters::RunnerCounters;
use detector::{Detector, Family, PreparedDetection, Threshold, data::Histories};
use held::{HeldResults, ReportLimits};
pub use reader::ParseRecord;
use reader::ResultsReader;

use super::{QueryReport, ReportId, creations::ReportCreations, warning::ReportWarnings};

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
    /// What the report created before its results, such as a measure of its thresholds, and what it
    /// creates for them.
    pub creations: ReportCreations,
    pub threshold_cache: HashMap<MeasureId, Vec<Threshold>>,
    /// What the thresholds compare the report's results with.
    pub histories: Histories,
    /// The thresholds with a changepoint model, by the measure each watches.
    #[cfg(feature = "plus")]
    pub changepoint_cache: HashMap<MeasureId, Vec<ChangepointWatch>>,
    /// Whether the report wrote lines for the changepoint task to scan, once its write
    /// committed.
    #[cfg(feature = "plus")]
    pub pending: bool,
    /// Whether each iteration's write queues the report for the changepoint task. A report whose
    /// results a later try can clear is queued by the write that makes it whole instead, so no scan
    /// that the report asks for counts results that then go.
    #[cfg(feature = "plus")]
    pub queue_each_iteration: bool,
    #[cfg(feature = "plus")]
    pub written: Written,
    /// The family of a BMF version 1 report, counted once [`Self::process`] has parsed it.
    pub family: Option<Family>,
    /// How the results parsed, once [`Self::process`] has parsed them.
    pub parse: Option<ParseRecord>,
    /// The counts a runner read of each execution's guest, which [`Self::process`] filters, folds,
    /// and stores with the job's own results once those are parsed.
    #[cfg(feature = "plus")]
    pub counters: RunnerCounters,
}

/// What the iterations that have committed hold.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Copy, Default)]
pub struct Written {
    /// A metric.
    pub measured: bool,
    /// A result that was compared with those of other reports.
    pub limited: bool,
}

impl ReportResults {
    pub fn new(
        report: &QueryReport,
        now: DateTime,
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
            creations: ReportCreations::new(report.project_id),
            threshold_cache: HashMap::new(),
            histories: Histories::new(report, now, MAX_REPORT_COMPARISONS),
            #[cfg(feature = "plus")]
            changepoint_cache: HashMap::new(),
            #[cfg(feature = "plus")]
            pending: false,
            #[cfg(feature = "plus")]
            queue_each_iteration: true,
            #[cfg(feature = "plus")]
            written: Written::default(),
            family: None,
            parse: None,
            #[cfg(feature = "plus")]
            counters: RunnerCounters::default(),
        }
    }

    /// Process report results by iterating over each iteration sequentially, where each
    /// iteration holds the payloads it returned, in order.
    ///
    /// The sequential per-iteration processing is load-bearing: iteration N+1 is compared with the
    /// results of iteration N too, which join the [`Histories`] as iteration N is checked.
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

        let bmf_version = report_version.version;
        let empty = || HeldResults::new(ReportLimits::MAX, settings.fold, bmf_version);
        let mut reader = ResultsReader::new(adapter, &settings, report_version, warnings);
        let mut held = reader
            .read_all(iterations, empty())
            .await
            .inspect_err(|_| self.parse = Some(ParseRecord::FAILED))?;
        let has_results = reader.has_results();
        let parse = reader
            .record(warnings)
            .inspect_err(|_| self.parse = Some(ParseRecord::FAILED))?;
        self.parse = Some(parse);

        // The runner's counts are lines like the job's own: the filter, the fold, and the
        // thresholds treat both alike.
        #[cfg(feature = "plus")]
        let mut counters = std::mem::take(&mut self.counters);
        if let Some(measures) = &settings.measures
            && !measures.measures().is_empty()
        {
            // Only now is every payload read, so a report that is refused creates no measure, and
            // a new one takes its unit from whichever payload has it.
            let names = self
                .listed_names(log, context, measures, reader.units())
                .await?;
            #[cfg(feature = "plus")]
            counters
                .results
                .retain_measures(|measure| names.contains(measure));
            held = if held.is_past_limits() {
                // What it let go of may be of a listed measure, so the payloads are read again.
                drop(held);
                reader
                    .read_all(iterations, empty().of_measures(names))
                    .await?
            } else {
                held.of_measures(names)
            };
        }

        #[cfg_attr(
            not(feature = "plus"),
            expect(unused_mut, reason = "only a runner's counts join the results")
        )]
        let (mut results_array, mut skipped) = on_blocking_pool(move || held.finish()).await;
        // Folded apart from the job's own results, since a mean divides by the executions it is
        // over, and those with counts are not always those with results. Merged ahead of the
        // family, which a threshold on a count joins like any other line.
        #[cfg(feature = "plus")]
        let has_results = has_results || !counters.numbers.is_empty();
        #[cfg(feature = "plus")]
        {
            let RunnerCounters { numbers, results } = counters;
            let mut held = empty();
            for (number, results) in numbers.into_iter().zip(results.inner) {
                held.push(number, results);
            }
            let (counters, skipped_counters) = held.finish();
            counters::merge_counters(&mut results_array, counters);
            skipped = skipped + skipped_counters;
        }
        // Fold is a BMF v0 operation and nothing else: the mean of per iteration
        // `p99` values is not the `p99` of the pooled sample. A v1 payload with fold
        // requested warns and ingests unfolded, one `report_benchmark` row per
        // iteration, because a harness upgrade must never turn a pipeline red.
        if settings.fold.is_some() && bmf_version == BmfVersion::V1 && has_results {
            warnings.ignore_with_count(ReportWarningResource::Fold, 1);
        }

        // The whole report is read, so it is cut, and its family is counted, before the first
        // verdict.
        let checks = self.checks(context, &results_array).await?;
        let cut = ReportLimits::MAX.cut(&mut results_array, |parameters, measure, metric| {
            metric.inner.len() + checks_of(&checks, parameters, measure, metric).count()
        });
        let family = (bmf_version == BmfVersion::V1).then(|| count_family(&results_array, &checks));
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

    /// Whether the setup of the report's project counts what the report has: a metric that stays.
    #[cfg(feature = "plus")]
    pub fn is_kept(&self, is_whole: bool) -> bool {
        // A report that is queued only once whole keeps nothing before
        self.written.measured && (is_whole || self.queue_each_iteration)
    }

    /// Without Bencher Plus no project has a setup.
    #[cfg(not(feature = "plus"))]
    #[expect(clippy::unused_self, reason = "the same call with Bencher Plus")]
    pub fn is_kept(&self, _is_whole: bool) -> bool {
        false
    }

    /// Record what the report has reached in its project's setup, in the transaction of its last
    /// write.
    #[cfg(feature = "plus")]
    pub fn record_setup(
        &self,
        conn: &mut DbConnection,
        context: &ApiContext,
        report: &QueryReport,
        is_whole: bool,
    ) {
        if !self.is_kept(is_whole) {
            return;
        }
        let write = SetupWrite {
            is_whole,
            limited: self.written.limited,
        };
        let now = context.clock.now();
        QueryProjectSetup::beside(conn, report.project_id, |conn| {
            QueryProjectSetup::record(conn, &context.github_actions, report, write, now)
        });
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
        #[cfg(feature = "plus")]
        let measured = prepared_variants.iter().any(PreparedVariant::has_metric);
        #[cfg(feature = "plus")]
        let limited = prepared_variants.iter().any(|prepared| prepared.limited);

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
            self.written.measured |= measured;
            self.written.limited |= limited;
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
        #[cfg(feature = "plus")]
        let mut limited = false;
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
                    head_id: self.head_id,
                    testbed_id: self.testbed_id,
                    spec_id: self.spec_id,
                    measure_id,
                    threshold: threshold.clone(),
                    family: self.family,
                };
                let history =
                    self.histories
                        .next_check(log, auth_conn!(context), &detector, variant_id)?;
                let Some(history) = history else {
                    warnings.skip(ReportWarningResource::Threshold);
                    continue;
                };
                let value = value.into_inner();
                let detection =
                    detector.prepare_detection(log, history.results(), value, ignore_benchmark)?;
                // A later check of the line is compared with the report's own results too
                #[cfg(feature = "plus")]
                {
                    limited |= !history.has_own() && detection.has_limit();
                }
                history.add(iteration, value);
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
            #[cfg(feature = "plus")]
            limited,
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

    /// Every name that results may have for a measure that the report lists. Each of those is
    /// resolved as a report resolves any measure, and created if needed, in its unit in `units`.
    async fn listed_names(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        measures: &MeasureFilter,
        units: &MeasureUnits,
    ) -> Result<HashSet<MeasureNameId>, HttpError> {
        let mut listed = HashSet::with_capacity(measures.measures().len());
        let mut names = HashSet::new();
        for measure in measures.measures() {
            let measure_id = if let NameId::Uuid(_) = measure {
                self.held_measure(context, measure).await?
            } else {
                let measure_id = self
                    .measure_id(log, context, measure.clone(), units.get(measure))
                    .await?;
                // A listed measure the creation ceiling refused stays, so its results warn of the
                // skip.
                if measure_id.is_none() {
                    names.insert(measure.clone());
                }
                measure_id
            };
            listed.extend(measure_id);
        }
        let held = schema::measure::table
            .filter(schema::measure::id.eq_any(&listed))
            .select((
                schema::measure::uuid,
                schema::measure::slug,
                schema::measure::name,
            ))
            .load::<(MeasureUuid, MeasureSlug, ResourceName)>(auth_conn!(context))
            .map_err(|e| {
                issue_error(
                    "Failed to load the listed measures",
                    &format!(
                        "Failed to load the measures that report ({}) lists:",
                        self.report_id
                    ),
                    e,
                )
            })?;
        for (uuid, slug, name) in held {
            // A name that is also a slug finds the measure of that slug first.
            if let Ok(by_name) = name.as_ref().parse().map(NameId::Slug)
                && let Some(measure_id) = self.held_measure(context, &by_name).await?
                && listed.contains(&measure_id)
            {
                names.insert(by_name);
            }
            names.extend([NameId::Uuid(uuid), NameId::Slug(slug), NameId::Name(name)]);
        }
        Ok(names)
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
                QueryBenchmark::get_or_create(context, &mut self.creations, &benchmark).await,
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
                QueryVariant::get_or_create(context, &mut self.creations, benchmark_id, &key.1)
                    .await,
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
                QueryMeasure::get_or_create_with_units(
                    context,
                    &mut self.creations,
                    &measure,
                    units,
                )
                .await,
            )?;
            self.measure_cache.insert(measure, measure_id);
            measure_id
        })
    }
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
    /// Whether the first check of a line in the report has a limit in this variant.
    #[cfg(feature = "plus")]
    limited: bool,
}

impl PreparedVariant {
    #[cfg(feature = "plus")]
    fn has_metric(&self) -> bool {
        self.measures
            .iter()
            .any(|prepared_measure| !prepared_measure.named.is_empty())
    }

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
        #[cfg(feature = "plus")]
            limited: _,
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
    use bencher_json::{
        BenchmarkNameId, BmfVersion,
        project::report::{Adapter, JsonReportSettings},
        runner::{JsonIterationOutput, JsonJobConfig},
    };
    use std::{
        future::poll_fn,
        pin::pin,
        sync::mpsc,
        task::{Context, Poll, Waker},
    };

    use super::{
        HeldResults, ReportBmfVersion, ReportLimits, ResultsReader, counters::RunnerCounters,
        on_blocking_pool, strip_ignore_suffix,
    };
    use crate::model::project::report::warning::ReportWarnings;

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
    fn a_batch_is_read_on_the_blocking_pool() {
        let settings = JsonReportSettings::default();
        let mut reader = ResultsReader::new(
            Adapter::JsonV0,
            &settings,
            ReportBmfVersion::new(Some(BmfVersion::V0), BmfVersion::V0),
            &mut ReportWarnings::default(),
        );
        let iterations = [r#"{"bench":{"latency":{"value":1.0}}}"#, "{}"].map(|run| vec![run]);
        let held = HeldResults::new(ReportLimits::MAX, None, BmfVersion::V0);
        let held = on_a_held_pool(reader.read_all(&iterations, held))
            .expect("Failed to read the payloads");
        assert_eq!(held.finish().0.len(), 2);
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
