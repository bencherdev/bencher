use std::collections::{BTreeMap, HashMap};

use bencher_json::{
    BenchmarkName, BenchmarkNameId, BenchmarkPrefix, BmfVersion, JsonNewMetric, MeasureNameId,
    ParameterSet, ResourceName,
    project::{
        measure::built_in::{self, BuiltInMeasure as _},
        report::Adapter,
    },
};

use super::{
    adapter_metrics::{AdapterMetric, AdapterMetrics, MetricsMap},
    foldable::{FoldableMap, FoldableResults},
    small_map::SmallMap,
};

/// Everything one results payload reported.
///
/// A benchmark name maps to its variants rather than straight to its
/// measures, because BMF v1 lets one benchmark report several variants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdapterResults {
    pub inner: ResultsMap,
    /// The benchmark of a harness whose output names nothing for the whole test, which takes its
    /// name from the run's benchmark prefix once the server reads it.
    pub nameless: Option<NamelessBenchmark>,
    /// The BMF version these results were parsed from.
    /// Fold is a v0 only operation, so this is what gates it.
    pub version: BmfVersion,
    /// The leaf adapter that parsed these results, which only a version 1 leaf records.
    pub resolved_adapter: Option<Adapter>,
    /// What the adapter skipped instead of parsing.
    /// The log line and the counter belong to ingest, where the providers are in scope.
    pub skipped: Skipped,
    /// The unit of each measure a leaf named at run time, which only a new measure takes.
    pub units: MeasureUnits,
}

pub type ResultsMap = BTreeMap<BenchmarkNameId, BenchmarkEntries>;

/// A benchmark with no name of its own, named by the run's benchmark prefix trimmed of trailing
/// whitespace, else by its harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamelessBenchmark {
    pub harness: &'static str,
    pub entries: BenchmarkEntries,
}

pub type MeasureUnits = HashMap<MeasureNameId, ResourceName>;

/// How many of each resource a payload skipped: a benchmark whose name fails
/// validation, a variant whose parameters do, a measure or a metric whose name
/// does, and a metric past the per measure cap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skipped {
    pub benchmarks: usize,
    pub variants: usize,
    pub measures: usize,
    pub metrics: usize,
}

impl Skipped {
    pub fn is_empty(&self) -> bool {
        let Self {
            benchmarks,
            variants,
            measures,
            metrics,
        } = *self;
        benchmarks == 0 && variants == 0 && measures == 0 && metrics == 0
    }
}

impl std::ops::Add for Skipped {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        let Self {
            benchmarks,
            variants,
            measures,
            metrics,
        } = self;
        Self {
            benchmarks: benchmarks + rhs.benchmarks,
            variants: variants + rhs.variants,
            measures: measures + rhs.measures,
            metrics: metrics + rhs.metrics,
        }
    }
}

/// Every variant one benchmark reported, keyed by its canonical parameters.
///
/// Empty parameters are the key every BMF v0 adapter uses, since a v0
/// payload only ever reports one variant per benchmark.
pub type BenchmarkEntries = SmallMap<ParameterSet, AdapterMetrics>;

impl From<ResultsMap> for AdapterResults {
    fn from(inner: ResultsMap) -> Self {
        Self {
            inner,
            nameless: None,
            version: BmfVersion::V0,
            resolved_adapter: None,
            skipped: Skipped::default(),
            units: MeasureUnits::new(),
        }
    }
}

/// Folded results are BMF v0 again, with each metric triple spelled back out as
/// its conventional names.
///
/// The round trip through [`AdapterResults::into_foldable`] and back is lossless
/// because fold only ever runs on a v0 payload, which is exactly this shape.
impl From<FoldableResults> for AdapterResults {
    fn from(results: FoldableResults) -> Self {
        let mut results_map = ResultsMap::new();
        for ((benchmark, parameters), metrics) in results.inner {
            let metrics = metrics
                .into_iter()
                .map(|(measure, metric)| (measure, AdapterMetric::from(metric)))
                .collect::<MetricsMap>();
            results_map
                .entry(benchmark)
                .or_default()
                .insert(parameters, metrics.into());
        }
        results_map.into()
    }
}

/// The metrics of a benchmark's empty variant, created if absent.
///
/// Every adapter but `json_v1` reports one variant per benchmark and does not
/// need to know that parameters exist.
fn empty_set(results_map: &mut ResultsMap, benchmark_name: BenchmarkName) -> &mut AdapterMetrics {
    results_map
        .entry(BenchmarkNameId::new_name(benchmark_name))
        .or_default()
        .or_default(ParameterSet::default())
}

#[derive(Debug, Clone)]
pub enum AdapterMeasure {
    Latency(JsonNewMetric),
    Throughput(JsonNewMetric),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DotNetMeasure {
    Latency(JsonNewMetric),
    Gen0Collects(JsonNewMetric),
    Gen1Collects(JsonNewMetric),
    Gen2Collects(JsonNewMetric),
    TotalOperations(JsonNewMetric),
    Allocated(JsonNewMetric),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IaiMeasure {
    Instructions(JsonNewMetric),
    L1Accesses(JsonNewMetric),
    L2Accesses(JsonNewMetric),
    RamAccesses(JsonNewMetric),
    EstimatedCycles(JsonNewMetric),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GungraunMeasure {
    /*
     * Callgrind tool:
     */
    Instructions(JsonNewMetric),
    L1Hits(JsonNewMetric),
    L2Hits(JsonNewMetric),
    LLHits(JsonNewMetric), // renamed from L2 Hits
    RamHits(JsonNewMetric),
    TotalReadWrite(JsonNewMetric),
    EstimatedCycles(JsonNewMetric),
    GlobalBusEvents(JsonNewMetric),        // Ge
    DataCacheReads(JsonNewMetric),         // Dr
    DataCacheWrites(JsonNewMetric),        // Dw
    L1InstrCacheReadMisses(JsonNewMetric), // I1mr
    L1DataCacheReadMisses(JsonNewMetric),  // D1mr
    L1DataCacheWriteMisses(JsonNewMetric), // D1mw
    LLInstrCacheReadMisses(JsonNewMetric), // ILmr
    LLDataCacheReadMisses(JsonNewMetric),  // DLmr
    LLDataCacheWriteMisses(JsonNewMetric), // DLmw
    L1InstrCacheMissRate(JsonNewMetric),   // I1MissRate
    LLInstrCacheMissRate(JsonNewMetric),   // LLiMissRate
    L1DataCacheMissRate(JsonNewMetric),    // D1MissRate
    LLDataCacheMissRate(JsonNewMetric),    // LLdMissRate
    LLCacheMissRate(JsonNewMetric),        // LLMissRate
    L1HitRate(JsonNewMetric),
    LLHitRate(JsonNewMetric),
    RamHitRate(JsonNewMetric),
    NumberSystemCalls(JsonNewMetric),               // SysCount
    TimeSystemCalls(JsonNewMetric),                 // SysTime
    CpuTimeSystemCalls(JsonNewMetric),              // SysCpuTime
    ExecutedConditionalBranches(JsonNewMetric),     // Bc
    MispredictedConditionalBranches(JsonNewMetric), // Bcm
    ExecutedIndirectBranches(JsonNewMetric),        // Bi
    MispredictedIndirectBranches(JsonNewMetric),    // Bim
    DirtyMissInstructionRead(JsonNewMetric),        // ILdmr
    DirtyMissDataRead(JsonNewMetric),               // DLdmr
    DirtyMissDataWrite(JsonNewMetric),              // DLdmw
    L1BadTemporalLocality(JsonNewMetric),           // AcLoss1
    LLBadTemporalLocality(JsonNewMetric),           // AcLoss2
    L1BadSpatialLocality(JsonNewMetric),            // SpLoss1
    LLBadSpatialLocality(JsonNewMetric),            // SpLoss2

    /*
     * DHAT tool:
     */
    TotalBytes(JsonNewMetric),
    TotalBlocks(JsonNewMetric),
    TotalUnits(JsonNewMetric),
    TotalEvents(JsonNewMetric),
    TotalLifetimes(JsonNewMetric),
    AtTGmaxBytes(JsonNewMetric),
    AtTGmaxBlocks(JsonNewMetric),
    AtTEndBytes(JsonNewMetric),
    AtTEndBlocks(JsonNewMetric),
    ReadsBytes(JsonNewMetric),
    WritesBytes(JsonNewMetric),
    MaximumBytes(JsonNewMetric),
    MaximumBlocks(JsonNewMetric),

    /*
     * Memcheck tool:
     */
    MemcheckErrors(JsonNewMetric),
    MemcheckContexts(JsonNewMetric),
    MemcheckSuppressedErrors(JsonNewMetric),
    MemcheckSuppressedContexts(JsonNewMetric),

    /*
     * Helgrind tool:
     */
    HelgrindErrors(JsonNewMetric),
    HelgrindContexts(JsonNewMetric),
    HelgrindSuppressedErrors(JsonNewMetric),
    HelgrindSuppressedContexts(JsonNewMetric),

    /*
     * Drd tool:
     */
    DrdErrors(JsonNewMetric),
    DrdContexts(JsonNewMetric),
    DrdSuppressedErrors(JsonNewMetric),
    DrdSuppressedContexts(JsonNewMetric),

    /*
     * Perf tool: an event, as the output labels it
     */
    Perf(String, JsonNewMetric, PerfStatistic),

    /*
     * Unknown
     */
    Unknown,
}

/// What a perf event's number is: one measurement, or the mean of the samples
/// gungraun took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfStatistic {
    Value,
    Mean,
}

/// The gungraun tool that ran a benchmark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GungraunTool {
    Callgrind,
    Cachegrind,
    Dhat,
    Memcheck,
    Helgrind,
    Drd,
    Massif,
    Bbv,
    Perf,
}

impl AdapterResults {
    pub fn new(benchmark_metrics: Vec<(BenchmarkName, AdapterMeasure)>) -> Option<Self> {
        if benchmark_metrics.is_empty() {
            return None;
        }

        let mut results_map = ResultsMap::new();
        for (benchmark_name, measure) in benchmark_metrics {
            let (resource_id, json_metric) = match measure {
                AdapterMeasure::Latency(json_metric) => {
                    (built_in::default::Latency::name_id(), json_metric)
                },
                AdapterMeasure::Throughput(json_metric) => {
                    (built_in::default::Throughput::name_id(), json_metric)
                },
            };
            empty_set(&mut results_map, benchmark_name)
                .inner
                .insert(resource_id, json_metric.into());
        }

        Some(results_map.into())
    }

    pub fn new_latency(benchmark_metrics: Vec<(BenchmarkName, JsonNewMetric)>) -> Option<Self> {
        Self::new(
            benchmark_metrics
                .into_iter()
                .map(|(benchmark_name, json_metric)| {
                    (benchmark_name, AdapterMeasure::Latency(json_metric))
                })
                .collect(),
        )
    }

    pub fn new_throughput(benchmark_metrics: Vec<(BenchmarkName, JsonNewMetric)>) -> Option<Self> {
        Self::new(
            benchmark_metrics
                .into_iter()
                .map(|(benchmark_name, json_metric)| {
                    (benchmark_name, AdapterMeasure::Throughput(json_metric))
                })
                .collect(),
        )
    }

    /// Create results where each benchmark may report multiple default measures
    /// (e.g. both `Latency` and `Throughput`).
    pub fn new_measures(
        benchmark_metrics: Vec<(BenchmarkName, Vec<AdapterMeasure>)>,
    ) -> Option<Self> {
        if benchmark_metrics.is_empty() {
            return None;
        }

        let mut results_map = ResultsMap::new();
        for (benchmark_name, measures) in benchmark_metrics {
            let metrics_value = empty_set(&mut results_map, benchmark_name);
            for measure in measures {
                let (resource_id, metric) = match measure {
                    AdapterMeasure::Latency(json_metric) => {
                        (built_in::default::Latency::name_id(), json_metric)
                    },
                    AdapterMeasure::Throughput(json_metric) => {
                        (built_in::default::Throughput::name_id(), json_metric)
                    },
                };
                metrics_value.inner.insert(resource_id, metric.into());
            }
        }

        Some(results_map.into())
    }

    pub fn new_iai(benchmark_metrics: Vec<(BenchmarkName, Vec<IaiMeasure>)>) -> Option<Self> {
        if benchmark_metrics.is_empty() {
            return None;
        }

        let mut results_map = ResultsMap::new();
        for (benchmark_name, metrics) in benchmark_metrics {
            let metrics_value = empty_set(&mut results_map, benchmark_name);
            for metric in metrics {
                let (resource_id, metric) = metric.into_measure();
                metrics_value.inner.insert(resource_id, metric.into());
            }
        }

        Some(results_map.into())
    }

    pub fn new_dotnet(benchmark_metrics: Vec<(BenchmarkName, Vec<DotNetMeasure>)>) -> Option<Self> {
        if benchmark_metrics.is_empty() {
            return None;
        }

        let mut results_map = ResultsMap::new();
        for (benchmark_name, measure) in benchmark_metrics {
            let metrics_value = empty_set(&mut results_map, benchmark_name);
            for metric in measure {
                let (resource_id, metric) = match metric {
                    DotNetMeasure::Latency(json_metric) => {
                        (built_in::default::Latency::name_id(), json_metric)
                    },
                    DotNetMeasure::Allocated(json_metric) => {
                        (built_in::dotnet::Allocated::name_id(), json_metric)
                    },
                    DotNetMeasure::Gen0Collects(json_metric) => {
                        (built_in::dotnet::Gen0Collects::name_id(), json_metric)
                    },
                    DotNetMeasure::Gen1Collects(json_metric) => {
                        (built_in::dotnet::Gen1Collects::name_id(), json_metric)
                    },
                    DotNetMeasure::Gen2Collects(json_metric) => {
                        (built_in::dotnet::Gen2Collects::name_id(), json_metric)
                    },
                    DotNetMeasure::TotalOperations(json_metric) => {
                        (built_in::dotnet::TotalOperations::name_id(), json_metric)
                    },
                };
                metrics_value.inner.insert(resource_id, metric.into());
            }
        }

        Some(results_map.into())
    }

    pub fn new_gungraun(
        benchmark_metrics: Vec<(BenchmarkName, Vec<GungraunMeasure>)>,
    ) -> Option<Self> {
        if benchmark_metrics.is_empty() {
            return None;
        }

        let mut results_map = ResultsMap::new();
        for (benchmark_name, metrics) in benchmark_metrics {
            let metrics_value = empty_set(&mut results_map, benchmark_name);
            for metric in metrics {
                if let Some((resource_id, metric)) = metric.into_measure() {
                    metrics_value.inner.insert(resource_id, metric.into());
                }
            }
        }

        Some(results_map.into())
    }

    #[cfg(test)]
    pub fn get(&self, key: &str) -> Option<&AdapterMetrics> {
        use std::str::FromStr as _;

        self.entry(&BenchmarkNameId::new_name(
            BenchmarkName::from_str(key).ok()?,
        ))
    }

    /// The metrics a benchmark reported with empty parameters.
    #[cfg(test)]
    pub fn entry(&self, benchmark: &BenchmarkNameId) -> Option<&AdapterMetrics> {
        self.inner.get(benchmark)?.get(&ParameterSet::default())
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty() && self.nameless.is_none()
    }

    /// Whether any measure of any variant holds a metric.
    pub fn has_metrics(&self) -> bool {
        self.entries()
            .flat_map(BenchmarkEntries::values)
            .flat_map(|metrics| metrics.inner.values())
            .any(|metric| !metric.inner.is_empty())
    }

    pub(crate) fn measures(&self) -> impl Iterator<Item = &MeasureNameId> {
        self.entries()
            .flat_map(BenchmarkEntries::values)
            .flat_map(|metrics| metrics.inner.keys())
    }

    pub(crate) fn retain_measures<F>(&mut self, keep: &F)
    where
        F: Fn(&MeasureNameId) -> bool,
    {
        self.inner
            .retain(|_, entries| retain_entries(entries, keep));
        if let Some(nameless) = &mut self.nameless
            && !retain_entries(&mut nameless.entries, keep)
        {
            self.nameless = None;
        }
    }

    pub(crate) fn prefix_benchmarks(&mut self, prefix: &BenchmarkPrefix) {
        for (benchmark, entries) in std::mem::take(&mut self.inner) {
            if let Some(benchmark) = prefixed(prefix, benchmark) {
                self.inner.insert(benchmark, entries);
            } else {
                self.skipped.benchmarks += 1;
            }
        }
    }

    /// Name the benchmark with no name of its own: `prefix` trimmed of trailing whitespace when
    /// that leaves any, else its harness. A variant the benchmark of that name already holds is
    /// skipped and counted.
    pub(crate) fn name_nameless(&mut self, prefix: Option<&BenchmarkPrefix>) {
        let Some(NamelessBenchmark { harness, entries }) = self.nameless.take() else {
            return;
        };
        let name = prefix
            .map(|prefix| prefix.as_ref().trim_end())
            .filter(|name| !name.is_empty())
            .unwrap_or(harness);
        let Ok(name) = name.parse::<BenchmarkName>() else {
            self.skipped.benchmarks += 1;
            return;
        };
        let variants = self
            .inner
            .entry(BenchmarkNameId::new_name(name))
            .or_default();
        for (parameters, metrics) in entries {
            if variants.contains_key(&parameters) {
                self.skipped.variants += 1;
            } else {
                variants.insert(parameters, metrics);
            }
        }
    }

    /// Every benchmark's variants, the one with no name of its own included.
    fn entries(&self) -> impl Iterator<Item = &BenchmarkEntries> {
        self.inner
            .values()
            .chain(self.nameless.iter().map(|nameless| &nameless.entries))
    }

    /// Whether these results are a BMF v0 payload, which is what fold operates on.
    pub(crate) fn is_foldable(&self) -> bool {
        self.version == BmfVersion::V0
    }

    /// The BMF v0 view of these results, only ever taken once [`Self::is_foldable`] holds.
    pub(crate) fn into_foldable(self) -> FoldableResults {
        let mut fold_map = FoldableMap::with_capacity(self.inner.len());
        for (benchmark, entries) in self.inner {
            for (parameters, metrics) in entries {
                let metrics = metrics
                    .inner
                    .into_iter()
                    .filter_map(|(measure, metric)| Some((measure, metric.triple()?)))
                    .collect();
                fold_map.insert((benchmark.clone(), parameters), metrics);
            }
        }
        fold_map.into()
    }

    /// Merge the results of a later payload of the same iteration into these, and return how
    /// many of these values the later payload replaced.
    ///
    /// A value is keyed where it is stored: its benchmark, its parameters, and its measure, and
    /// at BMF v1 also its metric name, so a later payload replaces only a value it repeats.
    /// A BMF v0 measure is one metric, so a later payload replaces it whole.
    /// Each payload names its benchmarks first, so neither holds a nameless benchmark.
    pub(crate) fn merge(&mut self, later: Self) -> usize {
        let Self {
            inner,
            nameless,
            version: _,
            resolved_adapter: _,
            skipped,
            units,
        } = later;
        debug_assert!(
            self.nameless.is_none() && nameless.is_none(),
            "results merge once their benchmarks are named"
        );
        self.skipped = self.skipped + skipped;
        self.units.extend(units);

        let by_name = self.version == BmfVersion::V1;
        let mut replaced = 0;
        for (benchmark, entries) in inner {
            let held_entries = self.inner.entry(benchmark).or_default();
            for (parameters, metrics) in entries {
                let held_metrics = held_entries.or_default(parameters);
                for (measure, metric) in metrics.inner {
                    let Some(held_metric) = held_metrics.inner.get_mut(&measure) else {
                        held_metrics.inner.insert(measure, metric);
                        continue;
                    };
                    if by_name {
                        for (name, value) in metric.inner {
                            if held_metric.inner.insert(name, value).is_some() {
                                replaced += 1;
                            }
                        }
                    } else {
                        *held_metric = metric;
                        replaced += 1;
                    }
                }
            }
        }
        replaced
    }

    /// Keep the first results whose rows fit in the `left` rows, and return what is cut, counted as
    /// skipped. They are taken by benchmark, variant, and measure, and the first that does not fit
    /// ends them, so the same results are always cut the same.
    ///
    /// `rows` is how many rows a measure takes, which it takes all or none of. A benchmark, a
    /// variant, or a measure that holds nothing still takes 1, so there is no end of them either.
    /// The benchmarks are named first, so there is no nameless one.
    pub fn cut<F>(&mut self, left: &mut usize, rows: F) -> Skipped
    where
        F: Fn(&ParameterSet, &MeasureNameId, &AdapterMetric) -> usize,
    {
        debug_assert!(
            self.nameless.is_none(),
            "results are cut once their benchmarks are named"
        );
        let mut cut = Skipped::default();
        self.inner.retain(|_, entries| {
            if entries.is_empty() {
                return takes(left, 1) || {
                    cut.benchmarks += 1;
                    false
                };
            }
            entries.retain(|parameters, metrics| {
                if metrics.inner.is_empty() {
                    return takes(left, 1) || {
                        cut.variants += 1;
                        false
                    };
                }
                metrics.inner.retain(|measure, metric| {
                    let kept = takes(left, rows(parameters, measure, metric).max(1));
                    if !kept && metric.inner.is_empty() {
                        cut.measures += 1;
                    } else if !kept {
                        cut.metrics += metric.inner.len();
                    }
                    kept
                });
                !metrics.inner.is_empty()
            });
            !entries.is_empty()
        });
        cut
    }

    /// Cut every measure to the per measure cap, counting each name cut as skipped.
    pub(crate) fn truncate(&mut self) {
        for metric in self
            .inner
            .values_mut()
            .chain(
                self.nameless
                    .iter_mut()
                    .map(|nameless| &mut nameless.entries),
            )
            .flat_map(BenchmarkEntries::values_mut)
            .flat_map(|metrics| metrics.inner.values_mut())
        {
            self.skipped.metrics += metric.truncate();
        }
    }
}

/// Take `rows` of the `left` rows, or all that is left when they do not fit. Returns whether they
/// fit.
fn takes(left: &mut usize, rows: usize) -> bool {
    let rest = left.checked_sub(rows);
    *left = rest.unwrap_or_default();
    rest.is_some()
}

/// Keep only the measures `keep` holds to, and whether the benchmark stays: one that held variants
/// and holds none once they are gone does not.
fn retain_entries<F>(entries: &mut BenchmarkEntries, keep: &F) -> bool
where
    F: Fn(&MeasureNameId) -> bool,
{
    let held = !entries.is_empty();
    entries.retain(|_, metrics| {
        let held = !metrics.inner.is_empty();
        metrics.inner.retain(|measure, _| keep(measure));
        !held || !metrics.inner.is_empty()
    });
    !held || !entries.is_empty()
}

/// The key `benchmark` becomes with `prefix` in front, read as a payload reads a key: a slug while
/// it is one, else a name, or `None` past the name limit. A UUID names no benchmark by name, so it
/// keeps.
fn prefixed(prefix: &BenchmarkPrefix, benchmark: BenchmarkNameId) -> Option<BenchmarkNameId> {
    let name = match benchmark {
        BenchmarkNameId::Uuid(_) => return Some(benchmark),
        BenchmarkNameId::Slug(slug) => {
            let name = format!("{prefix}{slug}");
            if let Ok(slug) = name.parse() {
                return Some(BenchmarkNameId::Slug(slug));
            }
            name
        },
        BenchmarkNameId::Name(name) => format!("{prefix}{name}"),
    };
    name.parse().ok().map(BenchmarkNameId::Name)
}

impl IaiMeasure {
    pub(crate) fn into_measure(self) -> (MeasureNameId, JsonNewMetric) {
        match self {
            Self::Instructions(json_metric) => {
                (built_in::iai::Instructions::name_id(), json_metric)
            },
            Self::L1Accesses(json_metric) => (built_in::iai::L1Accesses::name_id(), json_metric),
            Self::L2Accesses(json_metric) => (built_in::iai::L2Accesses::name_id(), json_metric),
            Self::RamAccesses(json_metric) => (built_in::iai::RamAccesses::name_id(), json_metric),
            Self::EstimatedCycles(json_metric) => {
                (built_in::iai::EstimatedCycles::name_id(), json_metric)
            },
        }
    }
}

impl GungraunMeasure {
    /// The built-in measure and metric of a known counter, or `None` for any other.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over all GungraunMeasure variants"
    )]
    pub(crate) fn into_measure(self) -> Option<(MeasureNameId, JsonNewMetric)> {
        match self {
            // Callgrind/Cachgrind
            Self::Instructions(json_metric) => {
                Some((built_in::gungraun::Instructions::name_id(), json_metric))
            },
            Self::L1Hits(json_metric) => Some((built_in::gungraun::L1Hits::name_id(), json_metric)),
            Self::L2Hits(json_metric) => Some((built_in::gungraun::L2Hits::name_id(), json_metric)),
            Self::LLHits(json_metric) => Some((built_in::gungraun::LLHits::name_id(), json_metric)),
            Self::RamHits(json_metric) => {
                Some((built_in::gungraun::RamHits::name_id(), json_metric))
            },
            Self::TotalReadWrite(json_metric) => {
                Some((built_in::gungraun::TotalReadWrite::name_id(), json_metric))
            },
            Self::EstimatedCycles(json_metric) => {
                Some((built_in::gungraun::EstimatedCycles::name_id(), json_metric))
            },
            Self::GlobalBusEvents(json_metric) => {
                Some((built_in::gungraun::GlobalBusEvents::name_id(), json_metric))
            },
            Self::DataCacheReads(json_metric) => {
                Some((built_in::gungraun::Dr::name_id(), json_metric))
            },
            Self::DataCacheWrites(json_metric) => {
                Some((built_in::gungraun::Dw::name_id(), json_metric))
            },
            Self::L1InstrCacheReadMisses(json_metric) => {
                Some((built_in::gungraun::I1mr::name_id(), json_metric))
            },
            Self::L1DataCacheReadMisses(json_metric) => {
                Some((built_in::gungraun::D1mr::name_id(), json_metric))
            },
            Self::L1DataCacheWriteMisses(json_metric) => {
                Some((built_in::gungraun::D1mw::name_id(), json_metric))
            },
            Self::LLInstrCacheReadMisses(json_metric) => {
                Some((built_in::gungraun::ILmr::name_id(), json_metric))
            },
            Self::LLDataCacheReadMisses(json_metric) => {
                Some((built_in::gungraun::DLmr::name_id(), json_metric))
            },
            Self::LLDataCacheWriteMisses(json_metric) => {
                Some((built_in::gungraun::DLmw::name_id(), json_metric))
            },
            Self::L1InstrCacheMissRate(json_metric) => {
                Some((built_in::gungraun::I1MissRate::name_id(), json_metric))
            },
            Self::LLInstrCacheMissRate(json_metric) => {
                Some((built_in::gungraun::LLiMissRate::name_id(), json_metric))
            },
            Self::L1DataCacheMissRate(json_metric) => {
                Some((built_in::gungraun::D1MissRate::name_id(), json_metric))
            },
            Self::LLDataCacheMissRate(json_metric) => {
                Some((built_in::gungraun::LLdMissRate::name_id(), json_metric))
            },
            Self::LLCacheMissRate(json_metric) => {
                Some((built_in::gungraun::LLMissRate::name_id(), json_metric))
            },
            Self::L1HitRate(json_metric) => {
                Some((built_in::gungraun::L1HitRate::name_id(), json_metric))
            },
            Self::LLHitRate(json_metric) => {
                Some((built_in::gungraun::LLHitRate::name_id(), json_metric))
            },
            Self::RamHitRate(json_metric) => {
                Some((built_in::gungraun::RamHitRate::name_id(), json_metric))
            },
            Self::NumberSystemCalls(json_metric) => {
                Some((built_in::gungraun::SysCount::name_id(), json_metric))
            },
            Self::TimeSystemCalls(json_metric) => {
                Some((built_in::gungraun::SysTime::name_id(), json_metric))
            },
            Self::CpuTimeSystemCalls(json_metric) => {
                Some((built_in::gungraun::SysCpuTime::name_id(), json_metric))
            },
            Self::ExecutedConditionalBranches(json_metric) => {
                Some((built_in::gungraun::Bc::name_id(), json_metric))
            },
            Self::MispredictedConditionalBranches(json_metric) => {
                Some((built_in::gungraun::Bcm::name_id(), json_metric))
            },
            Self::ExecutedIndirectBranches(json_metric) => {
                Some((built_in::gungraun::Bi::name_id(), json_metric))
            },
            Self::MispredictedIndirectBranches(json_metric) => {
                Some((built_in::gungraun::Bim::name_id(), json_metric))
            },
            Self::DirtyMissInstructionRead(json_metric) => {
                Some((built_in::gungraun::ILdmr::name_id(), json_metric))
            },
            Self::DirtyMissDataRead(json_metric) => {
                Some((built_in::gungraun::DLdmr::name_id(), json_metric))
            },
            Self::DirtyMissDataWrite(json_metric) => {
                Some((built_in::gungraun::DLdmw::name_id(), json_metric))
            },
            Self::L1BadTemporalLocality(json_metric) => {
                Some((built_in::gungraun::AcCost1::name_id(), json_metric))
            },
            Self::LLBadTemporalLocality(json_metric) => {
                Some((built_in::gungraun::AcCost2::name_id(), json_metric))
            },
            Self::L1BadSpatialLocality(json_metric) => {
                Some((built_in::gungraun::SpLoss1::name_id(), json_metric))
            },
            Self::LLBadSpatialLocality(json_metric) => {
                Some((built_in::gungraun::SpLoss2::name_id(), json_metric))
            },
            // DHAT
            Self::TotalBytes(json_metric) => {
                Some((built_in::gungraun::TotalBytes::name_id(), json_metric))
            },
            Self::TotalBlocks(json_metric) => {
                Some((built_in::gungraun::TotalBlocks::name_id(), json_metric))
            },
            Self::TotalUnits(json_metric) => {
                Some((built_in::gungraun::TotalUnits::name_id(), json_metric))
            },
            Self::TotalEvents(json_metric) => {
                Some((built_in::gungraun::TotalEvents::name_id(), json_metric))
            },
            Self::TotalLifetimes(json_metric) => {
                Some((built_in::gungraun::TotalLifetimes::name_id(), json_metric))
            },
            Self::AtTGmaxBytes(json_metric) => {
                Some((built_in::gungraun::AtTGmaxBytes::name_id(), json_metric))
            },
            Self::AtTGmaxBlocks(json_metric) => {
                Some((built_in::gungraun::AtTGmaxBlocks::name_id(), json_metric))
            },
            Self::AtTEndBytes(json_metric) => {
                Some((built_in::gungraun::AtTEndBytes::name_id(), json_metric))
            },
            Self::AtTEndBlocks(json_metric) => {
                Some((built_in::gungraun::AtTEndBlocks::name_id(), json_metric))
            },
            Self::ReadsBytes(json_metric) => {
                Some((built_in::gungraun::ReadsBytes::name_id(), json_metric))
            },
            Self::WritesBytes(json_metric) => {
                Some((built_in::gungraun::WritesBytes::name_id(), json_metric))
            },
            Self::MaximumBytes(json_metric) => {
                Some((built_in::gungraun::MaximumBytes::name_id(), json_metric))
            },
            Self::MaximumBlocks(json_metric) => {
                Some((built_in::gungraun::MaximumBlocks::name_id(), json_metric))
            },
            // Memcheck
            Self::MemcheckErrors(json_metric) => {
                Some((built_in::gungraun::MemcheckErrors::name_id(), json_metric))
            },
            Self::MemcheckContexts(json_metric) => {
                Some((built_in::gungraun::MemcheckContexts::name_id(), json_metric))
            },
            Self::MemcheckSuppressedErrors(json_metric) => Some((
                built_in::gungraun::MemcheckSuppressedErrors::name_id(),
                json_metric,
            )),
            Self::MemcheckSuppressedContexts(json_metric) => Some((
                built_in::gungraun::MemcheckSuppressedContexts::name_id(),
                json_metric,
            )),
            // Helgrind
            Self::HelgrindErrors(json_metric) => {
                Some((built_in::gungraun::HelgrindErrors::name_id(), json_metric))
            },
            Self::HelgrindContexts(json_metric) => {
                Some((built_in::gungraun::HelgrindContexts::name_id(), json_metric))
            },
            Self::HelgrindSuppressedErrors(json_metric) => Some((
                built_in::gungraun::HelgrindSuppressedErrors::name_id(),
                json_metric,
            )),
            Self::HelgrindSuppressedContexts(json_metric) => Some((
                built_in::gungraun::HelgrindSuppressedContexts::name_id(),
                json_metric,
            )),
            // Drd
            Self::DrdErrors(json_metric) => {
                Some((built_in::gungraun::DrdErrors::name_id(), json_metric))
            },
            Self::DrdContexts(json_metric) => {
                Some((built_in::gungraun::DrdContexts::name_id(), json_metric))
            },
            Self::DrdSuppressedErrors(json_metric) => Some((
                built_in::gungraun::DrdSuppressedErrors::name_id(),
                json_metric,
            )),
            Self::DrdSuppressedContexts(json_metric) => Some((
                built_in::gungraun::DrdSuppressedContexts::name_id(),
                json_metric,
            )),
            Self::Perf(..) | Self::Unknown => None,
        }
    }
}

impl GungraunTool {
    /// gungraun's own name for the tool.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Callgrind => "callgrind",
            Self::Cachegrind => "cachegrind",
            Self::Dhat => "dhat",
            Self::Memcheck => "memcheck",
            Self::Helgrind => "helgrind",
            Self::Drd => "drd",
            Self::Massif => "massif",
            Self::Bbv => "bbv",
            Self::Perf => "perf",
        }
    }
}
