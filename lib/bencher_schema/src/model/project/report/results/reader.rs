//! How a report's payloads become its results.

use bencher_adapter::{
    AdapterError, AdapterResults, AdapterResultsArray, Settings as AdapterSettings,
    results::adapter_results::MeasureUnits,
};
use bencher_json::{
    BmfVersion,
    project::report::{
        Adapter, Iteration, JsonAverage, JsonReportSettings, MeasureFilter, ParseOutcome,
        ReportWarningResource,
    },
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::HttpError;

use super::{ReportBmfVersion, held::HeldResults, on_blocking_pool, reserved_parameter_key_error};
use crate::{
    context::DbConnection,
    error::{ErrorCode, api_error, touched},
    model::project::report::{ReportId, warning::ReportWarnings},
    schema,
};

/// About how many bytes of payloads are read in 1 go: enough that many short iterations do not each
/// cost a trip to the blocking pool, and few enough that a copy of them is small.
const READ_BYTES: usize = 1 << 16;

/// An iteration's number and the payloads it returned, in order.
type Payloads = (Iteration, Vec<String>);

/// The next iterations that returned a payload, with about [`READ_BYTES`], or `None` when none is
/// left.
///
/// An iteration keeps its number even after one that returned nothing, so the same iteration of 2
/// reports holds the same number.
fn next_batch<'a, I>(iterations: &mut I) -> Option<Vec<Payloads>>
where
    I: Iterator<Item = (usize, &'a Vec<&'a str>)>,
{
    let mut bytes = 0;
    let mut batch = Vec::new();
    for (number, payloads) in iterations {
        if payloads.is_empty() {
            continue;
        }
        let payloads: Vec<String> = payloads.iter().copied().map(ToOwned::to_owned).collect();
        bytes += payloads.iter().map(String::len).sum::<usize>();
        batch.push((number.into(), payloads));
        if bytes >= READ_BYTES {
            break;
        }
    }
    (!batch.is_empty()).then_some(batch)
}

/// Reads a report's payloads with its adapter, at its BMF version and settings, or refuses them as
/// a report refuses results it cannot read.
///
/// A report's payloads may be many times what it stores of them, so they are read some at a time,
/// and what the report says of all of them is counted here.
pub struct ResultsReader<'a> {
    adapter: Adapter,
    settings: &'a JsonReportSettings,
    adapter_settings: AdapterSettings,
    report_version: ReportBmfVersion,
    read: Read,
}

/// What the payloads read so far have in all.
#[derive(Debug, Default)]
struct Read {
    payloads: usize,
    /// The leaf adapter that the first payload resolved to.
    resolved_adapter: Option<Adapter>,
    /// How many payloads resolved to another.
    mixed_adapters: usize,
    has_metrics: bool,
    /// The first parameter key that only Bencher writes.
    reserved_key: Option<String>,
    /// How many values a later payload of an iteration replaced.
    replaced: usize,
    /// The first unit that an iteration gives each measure that the report lists.
    units: MeasureUnits,
}

impl<'a> ResultsReader<'a> {
    pub fn new(
        adapter: Adapter,
        settings: &'a JsonReportSettings,
        report_version: ReportBmfVersion,
        warnings: &mut ReportWarnings,
    ) -> Self {
        Self {
            adapter,
            settings,
            adapter_settings: adapter_settings_at(
                settings.average,
                report_version.version,
                warnings,
            ),
            report_version,
            read: Read::default(),
        }
    }

    /// Read the payloads of all `iterations` into `held`, some at a time.
    pub async fn read_all(
        &mut self,
        iterations: &[Vec<&str>],
        mut held: HeldResults,
    ) -> Result<HeldResults, HttpError> {
        let mut iterations = iterations.iter().enumerate();
        while let Some(batch) = next_batch(&mut iterations) {
            held = self.read(batch, held).await?;
        }
        Ok(held)
    }

    /// Read a batch into `held`, which then lets go of what the report does not store.
    ///
    /// It is read on the blocking pool, so that a long read never holds a thread that serves other
    /// requests.
    async fn read(
        &mut self,
        batch: Vec<Payloads>,
        mut held: HeldResults,
    ) -> Result<HeldResults, HttpError> {
        let (adapter, adapter_settings) = (self.adapter, self.adapter_settings);
        let settings = self.settings.clone();
        let mut read = std::mem::take(&mut self.read);
        let (read, held) = on_blocking_pool(move || {
            let held = batch
                .into_iter()
                .try_for_each(|(number, payloads)| {
                    let results =
                        read.iteration(&payloads, adapter, adapter_settings, &settings)?;
                    if let Some(results) = results {
                        held.push(number, results);
                    }
                    Ok(())
                })
                .map(|()| {
                    held.limit();
                    held
                });
            (read, held)
        })
        .await;
        self.read = read;
        held.map_err(|e| self.refusal(&e))
    }

    /// Whether there was a payload to read.
    pub fn has_results(&self) -> bool {
        self.read.payloads > 0
    }

    /// The unit that the results give each measure that the report lists, if any.
    pub fn units(&self) -> &MeasureUnits {
        &self.read.units
    }

    /// The record of results that were all read. It keeps the first payload's leaf adapter, and
    /// warns of every payload that resolved to another.
    pub fn record(&self, warnings: &mut ReportWarnings) -> Result<ParseRecord, HttpError> {
        let Read {
            payloads: _,
            resolved_adapter,
            mixed_adapters,
            has_metrics,
            reserved_key,
            replaced,
            units: _,
        } = &self.read;
        if let Some(key) = reserved_key {
            return Err(reserved_parameter_key_error(key));
        }
        warnings.ignore_with_count(ReportWarningResource::Adapter, *mixed_adapters);
        warnings.ignore_with_count(ReportWarningResource::Metric, *replaced);
        Ok(ParseRecord {
            resolved_adapter: *resolved_adapter,
            outcome: if *has_metrics {
                ParseOutcome::Parsed
            } else {
                ParseOutcome::Empty
            },
        })
    }

    fn refusal(&self, error: &AdapterError) -> HttpError {
        let Self {
            adapter,
            settings,
            report_version,
            ..
        } = self;
        match error {
            // The adapter is right and the version is wrong, so no adapter hint.
            AdapterError::BmfVersion { parsed, .. } => report_version.refusal(*parsed),
            AdapterError::V1Only(adapter) => report_version.v1_only(*adapter),
            // The refusal names the adapter that reads these results, or the adapter is right and
            // the harness reports the run failed, so no adapter hint.
            AdapterError::JmhLookalike(_) | AdapterError::FailedRun { .. } => api_error(
                ErrorCode::AdapterFailed,
                format!(
                    "Failed to convert results with adapter ({adapter} | {settings:?}): {error}"
                ),
            ),
            AdapterError::Valid(_) | AdapterError::BenchmarkUnits(_) | AdapterError::Convert(_) => {
                api_error(
                    ErrorCode::AdapterFailed,
                    format!(
                        "Failed to convert results with adapter ({adapter} | {settings:?}): {error}\n\nAre you sure {adapter} is the right adapter?\nRead more about adapters here: https://bencher.dev/docs/concepts/adapters/"
                    ),
                )
            },
        }
    }
}

impl Read {
    /// The results of 1 iteration, with those of its payloads merged in order, or `None` if it
    /// returned no payload.
    fn iteration(
        &mut self,
        payloads: &[String],
        adapter: Adapter,
        adapter_settings: AdapterSettings,
        settings: &JsonReportSettings,
    ) -> Result<Option<AdapterResults>, AdapterError> {
        let payloads: Vec<&str> = payloads.iter().map(String::as_str).collect();
        // Each payload parses on its own, so the parse the report records is the same
        // whether an iteration returned one payload or several.
        let mut results = AdapterResultsArray::new(&payloads, adapter, adapter_settings)?;
        for payload in &results.inner {
            if self.payloads == 0 {
                self.resolved_adapter = payload.resolved_adapter;
            }
            self.payloads += 1;
            let is_mixed = payload.resolved_adapter != self.resolved_adapter;
            self.mixed_adapters += usize::from(is_mixed);
        }
        self.has_metrics |= results.has_metrics();
        if self.reserved_key.is_none() {
            self.reserved_key = results.reserved_parameter_key().map(ToOwned::to_owned);
        }
        // Each payload names its benchmarks before the merge, so a value merges by the name it is
        // stored under.
        if adapter_settings.bmf_version == BmfVersion::V1 {
            results.name_benchmarks(settings.benchmark_prefix.as_ref());
        }
        let (mut merged, replaced) = results.merge_iterations([payloads.len()]);
        self.replaced += replaced;
        let Some(mut results) = merged.inner.pop() else {
            return Ok(None);
        };
        for measure in settings.measures.iter().flat_map(MeasureFilter::measures) {
            if let Some(unit) = results.units.get(measure) {
                self.units
                    .entry(measure.clone())
                    .or_insert_with(|| unit.clone());
            }
        }
        // They still hold the unit of each measure of a benchmark that its prefix made too long.
        results.retain_units();
        Ok(Some(results))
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

#[cfg(test)]
mod tests {
    use bencher_json::{
        BenchmarkName, BmfVersion, MeasureNameId,
        project::report::{
            Adapter, Iteration, JsonAverage, JsonReportSettings, JsonReportWarning, ParseOutcome,
            ReportWarningAction, ReportWarningResource,
        },
    };
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use dropshot::HttpError;

    use super::{
        AdapterSettings, ParseRecord, READ_BYTES, Read, ResultsReader, adapter_settings_at,
        next_batch,
    };
    use crate::{
        model::project::report::{
            results::{
                ReportBmfVersion,
                held::{HeldResults, ReportLimits},
            },
            warning::{ReportWarnings, get_report_warnings},
        },
        schema,
        test_util::{
            create_base_entities, create_branch_with_head, create_head_version, create_report,
            create_testbed, create_version, setup_test_db,
        },
    };

    /// An iteration that returned nothing is left out and keeps its number, and a batch ends with
    /// the iteration that fills it, however large that is.
    ///
    /// Kills: iterations numbered by their place in what is read, a batch of 1 iteration only, one
    /// that holds them all, and an empty batch that ends the read before its last iteration.
    #[test]
    fn next_batch_takes_iterations_until_it_is_full() {
        let large = "l".repeat(2 * READ_BYTES);
        let half = "h".repeat(READ_BYTES >> 1);
        let iterations: Vec<Vec<&str>> = vec![
            vec![],
            vec!["a", "b"],
            vec![&large],
            vec![&half],
            vec![],
            vec![&half],
            vec!["c"],
            vec![],
        ];
        let mut iterations = iterations.iter().enumerate();
        let mut batches = Vec::new();
        while let Some(batch) = next_batch(&mut iterations) {
            let numbers: Vec<(u32, usize)> = batch
                .into_iter()
                .map(|(number, payloads)| (number.0, payloads.len()))
                .collect();
            batches.push(numbers);
        }
        assert_eq!(
            batches,
            [vec![(1, 2), (2, 1)], vec![(3, 1), (5, 1)], vec![(6, 1)]]
        );
    }

    /// A report whose iterations resolve to different leaves records the first,
    /// and warns once for each iteration whose leaf it set aside.
    ///
    /// Kills: a reader that starts anew with each batch.
    #[tokio::test]
    async fn parse_record_keeps_the_first_leaf_and_warns_of_the_rest() {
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

        let settings = JsonReportSettings::default();
        let mut warnings = ReportWarnings::default();
        let mut reader = ResultsReader::new(
            Adapter::Magic,
            &settings,
            ReportBmfVersion::new(Some(BmfVersion::V1), BmfVersion::V1),
            &mut warnings,
        );
        assert!(!reader.has_results());
        let batches = [
            ["{}", "BenchmarkA 1 1 ns/op\n"],
            ["{}", "a time: [1 ns 1 ns 1 ns]\n"],
        ];
        read_in(&mut reader, &batches)
            .await
            .expect("Failed to read the payloads");
        assert!(reader.has_results());
        let parse = reader
            .record(&mut warnings)
            .expect("Failed to record the read");
        assert_eq!(
            parse,
            ParseRecord {
                resolved_adapter: Some(Adapter::JsonV1),
                outcome: ParseOutcome::Parsed,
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
        assert_eq!(
            recorded,
            (Some(Adapter::JsonV1), Some(ParseOutcome::Parsed))
        );
        assert_eq!(
            get_report_warnings(&mut conn, report_id).expect("Failed to read the warnings"),
            Some(vec![JsonReportWarning {
                resource: ReportWarningResource::Adapter,
                action: ReportWarningAction::Ignore,
                count: 2,
            }])
        );
    }

    /// Read these payloads of 1 iteration each, batch by batch.
    async fn read_in<const N: usize>(
        reader: &mut ResultsReader<'_>,
        batches: &[[&str; N]],
    ) -> Result<HeldResults, HttpError> {
        let mut held = HeldResults::new(ReportLimits::MAX, None, BmfVersion::V1);
        for batch in batches {
            let batch = batch
                .iter()
                .map(|payload| (Iteration::default(), vec![(*payload).to_owned()]))
                .collect();
            held = reader.read(batch, held).await?;
        }
        Ok(held)
    }

    /// What the iterations have in all is the same however they are read: 1 with a metric is
    /// enough for a report that parsed, and the first key that only Bencher writes refuses it.
    ///
    /// Kills: a report of its last iteration alone, or of its last batch.
    #[tokio::test]
    async fn a_record_is_of_all_iterations() {
        let keyed = |key: &str| {
            format!(r#"{{"b":[{{"parameters":{{"{key}":1}},"measures":{{"m":{{"value":1}}}}}}]}}"#)
        };
        let (plain, first, second) = (keyed("size"), keyed("bencher.a"), keyed("bencher.b"));
        for (payloads, expected) in [
            ([&plain, "{}"], Ok(ParseOutcome::Parsed)),
            (["{}", &plain], Ok(ParseOutcome::Parsed)),
            (["{}", "{}"], Ok(ParseOutcome::Empty)),
            ([&first, &plain], Err("`bencher.a`")),
            ([&plain, &second], Err("`bencher.b`")),
            ([&first, &second], Err("`bencher.a`")),
        ] {
            let [one, two] = payloads;
            for in_1_batch in [true, false] {
                let settings = JsonReportSettings::default();
                let version = ReportBmfVersion::new(None, BmfVersion::V1);
                let warnings = &mut ReportWarnings::default();
                let mut reader = ResultsReader::new(Adapter::JsonV1, &settings, version, warnings);
                let read = if in_1_batch {
                    read_in(&mut reader, &[[one, two]]).await
                } else {
                    read_in(&mut reader, &[[one], [two]]).await
                };
                drop(read.expect("Failed to read the payloads"));
                let case = format!("{payloads:?} in 1 batch: {in_1_batch}");
                match (reader.record(warnings), expected) {
                    (Ok(record), Ok(outcome)) => assert_eq!(record.outcome, outcome, "{case}"),
                    (Err(error), Err(key)) => {
                        assert!(error.external_message.contains(key), "{case}: {error}");
                    },
                    (record, _) => panic!("{case}: {record:?}"),
                }
            }
        }
    }

    /// A listed measure takes the first unit that an iteration gives it, also when its benchmark is
    /// skipped for the length of its name. The iteration then holds no unit of it.
    ///
    /// Kills: the unit of a later iteration, a unit that is lost with its benchmark, the units of
    /// measures that are not listed, and units that are held for benchmarks that are not.
    #[test]
    fn a_listed_measure_takes_its_first_unit() {
        let listed: MeasureNameId = "listed".parse().unwrap();
        let settings = JsonReportSettings {
            measures: Some(vec![listed.clone()].into()),
            benchmark_prefix: Some("p".parse().unwrap()),
            ..JsonReportSettings::default()
        };
        let adapter_settings = AdapterSettings::new(None, BmfVersion::V1);
        for (length, held_units) in [(1, 2), (BenchmarkName::MAX_LEN, 0)] {
            let benchmark = "b".repeat(length);
            let mut read = Read::default();
            for unit in ["first", "second"] {
                let run = format!(
                    r#"[{{"jmhVersion":"1.37","benchmark":"{benchmark}","mode":"avgt","primaryMetric":{{"score":1,"scoreUnit":"ns/op"}},"secondaryMetrics":{{"listed":{{"score":1,"scoreUnit":"{unit}"}},"other":{{"score":1,"scoreUnit":"other"}}}}}}]"#
                );
                let results = read
                    .iteration(&[run], Adapter::JavaJmh, adapter_settings, &settings)
                    .expect("Failed to read the payload")
                    .expect("Missing the iteration");
                assert_eq!(results.units.len(), held_units, "a name of {length} bytes");
            }
            assert_eq!(
                read.units,
                [(listed.clone(), "first".parse().unwrap())].into()
            );
        }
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
}
