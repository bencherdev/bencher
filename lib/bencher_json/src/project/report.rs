use std::{collections::HashMap, fmt};

use bencher_valid::{
    BenchmarkPrefix, BmfVersion, DateTime, DateTimeMillis, GitHash, MetricName, Model, ModelTest,
};
use ordered_float::OrderedFloat;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de, de::Visitor};

use crate::{
    BranchNameId, JsonAlert, JsonBenchmark, JsonBoundary, JsonBranch, JsonMeasure,
    JsonMetricTriple, JsonProject, JsonPubProjectKey, JsonPubUser, JsonTestbed, MeasureNameId,
    MetricUuid, ParameterFilterInput, ParameterSet, ParameterSetInput, TestbedNameId,
    ThresholdUuid, VariantUuid,
    urlencoded::{UrlEncodedError, from_urlencoded, to_urlencoded},
};
#[cfg(feature = "plus")]
use crate::{
    organization::plan::JsonReportLicense,
    project::{artifact::JsonArtifact, profile::JsonReportProfile},
    runner::job::JobUuid,
};

use super::{branch::JsonUpdateStartPoint, threshold::JsonThresholdModel};

crate::typed_uuid::typed_uuid!(ReportUuid);
crate::typed_uuid::typed_uuid!(ReportIdempotencyKey);

#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewReport {
    /// Branch UUID, slug, or name.
    /// If the branch does not exist, it will be created.
    pub branch: BranchNameId,
    /// Full `git` commit hash.
    /// All reports with the same `git` commit hash will be considered part of the same branch version.
    /// This can be useful for tracking the performance of a specific commit across multiple testbeds.
    pub hash: Option<GitHash>,
    /// The start point for the report branch.
    /// If the branch does not exist, the start point will be used to create a new branch.
    /// If the branch already exists and the start point is not provided, the current branch will be used.
    /// If the branch already exists and the start point provided is different, a new branch head will be created from the new start point.
    /// If a new branch or new branch head is created with a start point,
    /// historical branch versions from the start point branch will be shallow copied over to the new branch.
    /// That is, historical metrics data for the start point branch will appear in queries for the branch.
    /// For example, pull request branches often use their base branch as their start point branch.
    /// If a new branch is created, it is not kept in sync with the start point branch.
    pub start_point: Option<JsonUpdateStartPoint>,
    /// Testbed UUID, slug, or name.
    /// If the testbed does not exist, it will be created.
    pub testbed: TestbedNameId,
    /// Thresholds to use for the branch, testbed, and measures in the report.
    /// If a threshold does not exist, it will be created.
    /// If a threshold exists and the model is different, it will be updated with the new model.
    /// If a measure name or slug is provided, the measure will be created if it does not exist.
    pub thresholds: Option<JsonReportThresholds>,
    /// Start time for the report. Must be an ISO 8601 formatted string.
    pub start_time: DateTime,
    /// End time for the report. Must be an ISO 8601 formatted string.
    pub end_time: DateTime,
    /// Benchmark harness output, or BMF for the `json` adapters, read at the report's BMF version.
    /// Each item is an iteration.
    /// A report stores its first 1,024 iterations, counted after a `fold`, and at most 65,536 rows,
    /// where each metric is 1 row and each threshold that checks it is 1 more.
    /// The rest is skipped with a `metric` report warning.
    pub results: Vec<String>,
    /// The Bencher Metric Format (BMF) version this report is written in.
    /// The accepted versions are 0 or 1.
    /// If no version is specified, then the project's `bmf_version` is used.
    pub bmf_version: Option<BmfVersion>,
    /// Settings for how to handle the report.
    pub settings: Option<JsonReportSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportThresholds {
    /// The thresholds to create or update for the report's branch and testbed.
    /// At BMF version 0 this is a map of measure UUID, slug, or name to the threshold model to use.
    /// At BMF version 1 this is a list of threshold entries.
    /// If a measure name or slug is provided, the measure will be created if it does not exist.
    /// A `significance` or `confirmations` on a model whose test does not take it is set aside
    /// with a warning.
    pub models: Option<JsonReportThresholdModels>,
    /// Reset the unspecified thresholds of the branch and testbed.
    /// Any thresholds present in the `models` field will still be updated accordingly.
    /// If a threshold already exists and is not present in the `models` field,
    /// its current model will be removed.
    pub reset: Option<bool>,
}

/// The thresholds a report declares, in the shape its BMF version spells them.
///
/// At BMF version 0, a list is a bad request. At BMF version 1, a map names no metric, so each
/// of its entries is skipped with a `threshold` `skip` report warning.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum JsonReportThresholdModels {
    /// BMF version 0: a map of measure to model.
    ///
    /// A map key names a measure and nothing else, so the threshold it addresses is
    /// the bare one: the conventional `value` name of every variant.
    Map(HashMap<MeasureNameId, JsonReportModel>),
    /// BMF version 1: a list of entries.
    ///
    /// An entry names everything a threshold checks, so one measure may carry several
    /// of them.
    List(Vec<JsonReportThresholdEntry>),
}

impl JsonReportThresholdModels {
    /// Whether this declares no threshold at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Map(models) => models.is_empty(),
            Self::List(entries) => entries.is_empty(),
        }
    }
}

/// Hand written because a derived `#[serde(untagged)]` replaces the field error inside
/// either shape with "data did not match any variant".
impl<'de> Deserialize<'de> for JsonReportThresholdModels {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(JsonReportThresholdModelsVisitor)
    }
}

struct JsonReportThresholdModelsVisitor;

impl<'de> Visitor<'de> for JsonReportThresholdModelsVisitor {
    type Value = JsonReportThresholdModels;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "a map of measure to threshold model (BMF version 0) or a list of threshold entries (BMF version 1)",
        )
    }

    fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
    where
        A: de::MapAccess<'de>,
    {
        HashMap::deserialize(de::value::MapAccessDeserializer::new(map))
            .map(JsonReportThresholdModels::Map)
    }

    fn visit_seq<A>(self, seq: A) -> Result<Self::Value, A::Error>
    where
        A: de::SeqAccess<'de>,
    {
        Vec::deserialize(de::value::SeqAccessDeserializer::new(seq))
            .map(JsonReportThresholdModels::List)
    }
}

/// One threshold a BMF version 1 report declares.
///
/// The fields are the dimensions a threshold hangs off that the report does not
/// already state, in their canonical order, and the model to check with.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportThresholdEntry {
    /// The variants this threshold checks, as a parameters filter.
    /// A variant matches when any entry in the filter is a subset of its parameters.
    /// If not set, or set to an empty list, the threshold checks every variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<ParameterFilterInput>,
    /// Measure UUID, slug, or name.
    /// If a measure name or slug is provided, the measure will be created if it does not exist.
    pub measure: MeasureNameId,
    /// The name of the metric this threshold checks.
    /// `value` names the conventional metric.
    pub metric: MetricName,
    /// The threshold model to use.
    /// A model with the `changepoint` test that its types or its rules refuse is skipped with a
    /// warning.
    #[cfg_attr(feature = "schema", schemars(with = "Model"))]
    pub model: JsonReportThresholdEntryModel,
}

/// A model a report declares, read strictly once a `significance` or `confirmations` its test
/// does not take is set aside, whatever its value, so that the report goes on without it.
#[derive(Debug, Clone, Copy)]
pub struct JsonReportModel {
    pub model: Model,
    /// Whether the report wrote a `significance` that the model's test does not take.
    pub ignored_significance: bool,
    /// Whether the report wrote a `confirmations` that the model's test does not take.
    pub ignored_confirmations: bool,
}

impl JsonReportModel {
    fn from_fields(
        test: Option<ModelTest>,
        mut fields: ModelFields,
    ) -> Result<Self, serde_path_to_error::Error<serde_json::Error>> {
        let ignored_significance = test.is_some_and(|test| !test.takes_significance())
            && fields.remove("significance").is_some();
        let ignored_confirmations = test.is_some_and(|test| !test.takes_confirmations())
            && fields.remove("confirmations").is_some();
        Self::read(
            &serde_json::Value::Object(fields),
            ignored_significance,
            ignored_confirmations,
        )
    }

    fn read(
        model: &serde_json::Value,
        ignored_significance: bool,
        ignored_confirmations: bool,
    ) -> Result<Self, serde_path_to_error::Error<serde_json::Error>> {
        serde_path_to_error::deserialize(model).map(|model| Self {
            model,
            ignored_significance,
            ignored_confirmations,
        })
    }
}

impl Serialize for JsonReportModel {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.model.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for JsonReportModel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(JsonReportModelVisitor)
    }
}

struct JsonReportModelVisitor;

impl<'de> Visitor<'de> for JsonReportModelVisitor {
    type Value = JsonReportModel;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("struct Model")
    }

    fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
    where
        A: de::MapAccess<'de>,
    {
        let (test, fields) = model_fields(map)?;
        JsonReportModel::from_fields(test, fields).map_err(de::Error::custom)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: de::SeqAccess<'de>,
    {
        let mut fields = Vec::new();
        while let Some(field) = seq.next_element::<serde_json::Value>()? {
            fields.push(field);
        }
        // A test that cannot be read fails the strict read, which names it.
        let test = fields
            .first()
            .and_then(|test| ModelTest::deserialize(test).ok());
        // Each field a test does not take is found by its place at the end of the array.
        let ignored_confirmations = test.is_some_and(|test| !test.takes_confirmations())
            && fields.len() == MODEL_FIELDS.len()
            && fields.pop().is_some();
        let ignored_significance = test.is_some_and(|test| !test.takes_significance())
            && fields.len() == MODEL_FIELDS.len() - 1
            && fields.pop().is_some();
        JsonReportModel::read(
            &serde_json::Value::Array(fields),
            ignored_significance,
            ignored_confirmations,
        )
        .map_err(de::Error::custom)
    }
}

/// Every field of a model, in the order of its array form, `significance` and `confirmations` the
/// last of them.
const MODEL_FIELDS: [&str; 8] = [
    "test",
    "min_sample_size",
    "max_sample_size",
    "window",
    "lower_boundary",
    "upper_boundary",
    "significance",
    "confirmations",
];

/// The fields a model whose test does not take them sets aside.
const SET_ASIDE_FIELDS: [&str; 2] = ["significance", "confirmations"];

/// A field added to `Model` fails to compile here until `MODEL_FIELDS` and the array read take it.
const _: fn(Model) = |Model {
                          test: _,
                          min_sample_size: _,
                          max_sample_size: _,
                          window: _,
                          lower_boundary: _,
                          upper_boundary: _,
                          significance: _,
                          confirmations: _,
                      }| {};

/// The model of a BMF version 1 threshold entry, as a report reads it.
///
/// A model with the `changepoint` test is read leniently, so a report goes on without it.
/// A model with any other test is read strictly, so a value its types refuse fails the report.
#[derive(Debug, Clone)]
pub enum JsonReportThresholdEntryModel {
    Model(JsonReportModel),
    /// A model with the `changepoint` test that its types or its rules refuse, as written.
    Refused {
        model: serde_json::Value,
        error: String,
    },
}

impl Serialize for JsonReportThresholdEntryModel {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Model(model) => model.serialize(serializer),
            Self::Refused { model, .. } => model.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for JsonReportThresholdEntryModel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(JsonReportThresholdEntryModelVisitor)
    }
}

struct JsonReportThresholdEntryModelVisitor;

impl<'de> Visitor<'de> for JsonReportThresholdEntryModelVisitor {
    type Value = JsonReportThresholdEntryModel;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("struct Model")
    }

    fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
    where
        A: de::MapAccess<'de>,
    {
        let (test, fields) = model_fields(map)?;
        if test != Some(ModelTest::Changepoint) {
            return JsonReportModel::from_fields(test, fields)
                .map(JsonReportThresholdEntryModel::Model)
                .map_err(de::Error::custom);
        }
        let model = serde_json::Value::Object(fields);
        let error = match serde_path_to_error::deserialize::<_, Model>(&model) {
            Ok(read) => match read.validate() {
                Ok(()) => {
                    return Ok(JsonReportThresholdEntryModel::Model(JsonReportModel {
                        model: read,
                        ignored_significance: false,
                        ignored_confirmations: false,
                    }));
                },
                Err(e) => e.to_string(),
            },
            Err(e) => e.to_string(),
        };
        Ok(JsonReportThresholdEntryModel::Refused { model, error })
    }
}

/// Every field of a model as written, its test among them.
type ModelFields = serde_json::Map<String, serde_json::Value>;

/// Reads `test` through the deserializer it is given, so a refused test is named by its full
/// path, and holds every field until the test says how to read the model.
fn model_fields<'de, A>(mut map: A) -> Result<(Option<ModelTest>, ModelFields), A::Error>
where
    A: de::MapAccess<'de>,
{
    let mut fields = ModelFields::new();
    let mut test = None;
    while let Some(key) = map.next_key::<String>()? {
        if key == "test" {
            if test.replace(map.next_value::<ModelTest>()?).is_some() {
                return Err(de::Error::duplicate_field("test"));
            }
        } else {
            let value = map.next_value::<serde_json::Value>()?;
            if fields.insert(key.clone(), value).is_some()
                && let Some(field) = read_once(&key)
            {
                return Err(de::Error::duplicate_field(field));
            }
        }
    }
    if let Some(test) = test {
        let value = serde_json::to_value(test).map_err(de::Error::custom)?;
        fields.insert("test".to_owned(), value);
    }
    Ok((test, fields))
}

/// The field `key` names, if a model refuses to read it twice: any field but those a model whose
/// test does not take them sets aside, so their last value wins as an unknown key's does.
fn read_once(key: &str) -> Option<&'static str> {
    MODEL_FIELDS
        .into_iter()
        .filter(|field| !SET_ASIDE_FIELDS.contains(field))
        .find(|field| *field == key)
}

/// The description a derived schema would have taken from the doc comment, spelled
/// out because a hand written schema takes nothing from it.
#[cfg(feature = "schema")]
const MODELS_DESCRIPTION: &str = "The thresholds a report declares, in the shape its BMF version spells them.\n\nAt BMF version 0, a list is a bad request. At BMF version 1, a map names no metric, so each of its entries is skipped with a `threshold` `skip` report warning.";

/// The two shapes are mutually exclusive, so they are a `oneOf` rather than the
/// `anyOf` a derived untagged enum would emit. A client generator turns an `anyOf`
/// of two objects into one struct of flattened optional members, and a list cannot
/// be flattened into a struct.
#[cfg(feature = "schema")]
impl JsonSchema for JsonReportThresholdModels {
    fn schema_name() -> String {
        "JsonReportThresholdModels".to_owned()
    }

    fn json_schema(generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        use schemars::schema::{Metadata, SchemaObject, SubschemaValidation};

        fn described(
            title: &str,
            description: &str,
            schema: schemars::schema::Schema,
        ) -> schemars::schema::Schema {
            let mut schema = SchemaObject::from(schema);
            schema.metadata = Some(Box::new(Metadata {
                title: Some(title.to_owned()),
                description: Some(description.to_owned()),
                ..Default::default()
            }));
            schema.into()
        }

        SchemaObject {
            metadata: Some(Box::new(Metadata {
                description: Some(MODELS_DESCRIPTION.to_owned()),
                ..Default::default()
            })),
            subschemas: Some(Box::new(SubschemaValidation {
                one_of: Some(vec![
                    described(
                        "Map",
                        "BMF version 0: a map of measure to model. A map key names a measure and nothing else, so the threshold it addresses is the bare one: the conventional `value` name of every variant.",
                        <HashMap<MeasureNameId, Model>>::json_schema(generator),
                    ),
                    described(
                        "List",
                        "BMF version 1: a list of entries. An entry names everything a threshold checks, so one measure may carry several of them.",
                        <Vec<JsonReportThresholdEntry>>::json_schema(generator),
                    ),
                ]),
                ..Default::default()
            })),
            ..Default::default()
        }
        .into()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportSettings {
    /// The benchmark harness adapter for parsing the benchmark results.
    /// If no adapter is specified, then the Magic adapter will be used.
    pub adapter: Option<Adapter>,
    /// Benchmark harness suggested central tendency (ie average).
    /// Some benchmarking harnesses provide multiple averages, such as mean and median.
    /// It is ignored at BMF version 1, where every average is its own metric.
    pub average: Option<JsonAverage>,
    /// Fold multiple results into a single result using the selected operation.
    /// This can be useful for taking the min, max, mean, or median of the benchmark results.
    /// BMF version 0 only; it is ignored with a warning at version 1.
    pub fold: Option<JsonFold>,
    /// The measures to keep from the results, by UUID, slug, or name.
    /// Every other measure is dropped before anything is stored.
    /// A listed name or slug that the project does not hold is created, and a listed UUID it
    /// does not hold is ignored.
    /// Only the first 64 listed are kept, and the report warns of the rest.
    /// If not set, or set to an empty list, every measure is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measures: Option<MeasureFilter>,
    /// The string put in front of every benchmark name, joined with no delimiter,
    /// so `api ` names the benchmark `GET /users` as `api GET /users`.
    /// A benchmark whose prefixed name is too long is skipped, and the report warns of it.
    /// A benchmark given by UUID keeps it. The prefix is ignored at BMF version 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benchmark_prefix: Option<BenchmarkPrefix>,
    /// Parameters added to every benchmark variant at BMF version 1.
    /// The keys must be distinct from the variant's own keys and together they may have at most 16 keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<ParameterSetInput>,
}

/// The most iterations a report stores.
pub const MAX_REPORT_ITERATIONS: usize = 1 << 10;

/// The most rows a report stores: its metrics, and a boundary for each threshold that checks one.
pub const MAX_REPORT_ROWS: usize = 1 << 16;

/// The most results of a line's history that a threshold compares a new result with.
pub const MAX_CHECK_RESULTS: usize = 1 << 13;

/// The most values that all the thresholds of a report compare its results with together.
pub const MAX_REPORT_COMPARISONS: usize = 1 << 22;

/// The most measures a report keeps, enough for every measure one harness reports.
pub const MAX_MEASURE_FILTER_LEN: usize = 64;

/// The measures a report keeps, by UUID, slug, or name: the first `MAX_MEASURE_FILTER_LEN`
/// listed, with the number of entries cut after them.
///
/// The empty list keeps every measure.
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct MeasureFilter {
    measures: Vec<MeasureNameId>,
    #[serde(skip)]
    cut: usize,
}

impl MeasureFilter {
    #[must_use]
    pub fn measures(&self) -> &[MeasureNameId] {
        &self.measures
    }

    #[must_use]
    pub fn cut(&self) -> usize {
        self.cut
    }
}

impl From<Vec<MeasureNameId>> for MeasureFilter {
    fn from(mut measures: Vec<MeasureNameId>) -> Self {
        let cut = measures.len().saturating_sub(MAX_MEASURE_FILTER_LEN);
        measures.truncate(MAX_MEASURE_FILTER_LEN);
        Self { measures, cut }
    }
}

impl<'de> Deserialize<'de> for MeasureFilter {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Vec::<MeasureNameId>::deserialize(deserializer).map(Self::from)
    }
}

/// Written out by hand so the published schema names the list the wire carries.
#[cfg(feature = "schema")]
impl JsonSchema for MeasureFilter {
    fn schema_name() -> String {
        "MeasureFilter".to_owned()
    }

    fn json_schema(generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        Vec::<MeasureNameId>::json_schema(generator)
    }
}

const MAGIC_INT: i32 = 0;
const JSON_INT: i32 = 10;
const JSON_V0_INT: i32 = 11;
const JSON_V1_INT: i32 = 12;
const RUST_INT: i32 = 20;
const RUST_BENCH_INT: i32 = 21;
const RUST_BENCH_JSON_INT: i32 = 211;
const RUST_BENCH_TEXT_INT: i32 = 212;
const RUST_CRITERION_INT: i32 = 22;
const RUST_CRITERION_JSON_INT: i32 = 221;
const RUST_CRITERION_TEXT_INT: i32 = 222;
const RUST_IAI_INT: i32 = 23;
const RUST_GUNGRAUN_INT: i32 = 24;
const RUST_GUNGRAUN_STDOUT_INT: i32 = 25;
const RUST_GUNGRAUN_JSON_INT: i32 = 26;
const RUST_DIVAN_INT: i32 = 27;
const CPP_INT: i32 = 30;
const CPP_GOOGLE_INT: i32 = 31;
const CPP_CATCH2_INT: i32 = 32;
const CPP_CATCH2_XML_INT: i32 = 321;
const CPP_CATCH2_TEXT_INT: i32 = 322;
const CPP_NANOBENCH_INT: i32 = 33;
const CPP_NANOBENCH_JSON_INT: i32 = 331;
const CPP_NANOBENCH_TEXT_INT: i32 = 332;
const GO_INT: i32 = 40;
const GO_BENCH_INT: i32 = 41;
const GO_BENCH_JSON_INT: i32 = 411;
const GO_BENCH_TEXT_INT: i32 = 412;
const JAVA_INT: i32 = 50;
const JAVA_JMH_INT: i32 = 51;
const C_SHARP_INT: i32 = 60;
const C_SHARP_DOT_NET_INT: i32 = 61;
const JS_INT: i32 = 70;
const JS_BENCHMARK_INT: i32 = 71;
const JS_TIME_INT: i32 = 72;
const JS_VITEST_INT: i32 = 73;
const JS_VITEST_V1_INT: i32 = 731;
const JS_VITEST_V5_INT: i32 = 732;
const JS_DENO_INT: i32 = 74;
const JS_MITATA_INT: i32 = 75;
const JS_TINYBENCH_INT: i32 = 76;
const JS_REASSURE_INT: i32 = 77;
const PYTHON_INT: i32 = 80;
const PYTHON_ASV_INT: i32 = 81;
const PYTHON_ASV_JSON_INT: i32 = 811;
const PYTHON_ASV_TEXT_INT: i32 = 812;
const PYTHON_PYTEST_INT: i32 = 82;
const PYTHON_PYPERF_INT: i32 = 83;
const RUBY_INT: i32 = 90;
const RUBY_BENCHMARK_INT: i32 = 91;
const RUBY_BENCHMARK_IPS_INT: i32 = 92;
const SHELL_INT: i32 = 100;
const SHELL_HYPERFINE_INT: i32 = 101;
const SHELL_HYPERFINE_V1_INT: i32 = 102;
const SHELL_HYPERFINE_V2_INT: i32 = 103;
const DART_INT: i32 = 110;
const DART_BENCHMARK_HARNESS_INT: i32 = 111;
const HTTP_K6_INT: i32 = 121;
const HTTP_K6_JSON_INT: i32 = 1211;
const HTTP_K6_JSON_SUMMARY_INT: i32 = 1212;
const HTTP_WRK_INT: i32 = 122;
const HTTP_OHA_INT: i32 = 123;
const HTTP_OHA_JSON_INT: i32 = 1231;
const HTTP_OHA_TEXT_INT: i32 = 1232;
const HTTP_VEGETA_INT: i32 = 124;
const HTTP_VEGETA_JSON_INT: i32 = 1241;
const HTTP_VEGETA_TEXT_INT: i32 = 1242;
const HTTP_AUTOCANNON_INT: i32 = 125;
const HTTP_FORTIO_INT: i32 = 126;
const HTTP_BOMBARDIER_INT: i32 = 127;
const HTTP_LOCUST_INT: i32 = 129;
const HTTP_LOCUST_CSV_INT: i32 = 1291;
const HTTP_LOCUST_JSON_INT: i32 = 1292;
const HTTP_JMETER_INT: i32 = 132;
const HTTP_ARTILLERY_INT: i32 = 133;
const HTTP_GATLING_INT: i32 = 134;
const HTTP_HEY_INT: i32 = 128;
const GRPC_GHZ_INT: i32 = 131;
const GRPC_GHZ_JSON_INT: i32 = 1311;
const GRPC_GHZ_TEXT_INT: i32 = 1312;
const STORAGE_FIO_INT: i32 = 151;
const STORAGE_FIO_JSON_INT: i32 = 1511;
const STORAGE_FIO_TEXT_INT: i32 = 1512;
const NETWORK_IPERF3_INT: i32 = 141;
const SWIFT_BENCHMARK_INT: i32 = 191;
const SWIFT_BENCHMARK_INFLUX_INT: i32 = 1911;
const SWIFT_BENCHMARK_TEXT_INT: i32 = 1912;
const KOTLIN_KOTLINX_INT: i32 = 171;
const PHP_PHPBENCH_INT: i32 = 181;
const HASKELL_CRITERION_INT: i32 = 201;
const WEB_LIGHTHOUSE_INT: i32 = 161;
const SHELL_TIME_INT: i32 = 104;
const SHELL_TIME_GNU_INT: i32 = 1041;
const SHELL_TIME_POSIX_INT: i32 = 1042;

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum Adapter {
    #[default]
    Magic = MAGIC_INT,
    Json = JSON_INT,
    JsonV0 = JSON_V0_INT,
    JsonV1 = JSON_V1_INT,
    Rust = RUST_INT,
    RustBench = RUST_BENCH_INT,
    RustBenchJson = RUST_BENCH_JSON_INT,
    RustBenchText = RUST_BENCH_TEXT_INT,
    RustCriterion = RUST_CRITERION_INT,
    RustCriterionJson = RUST_CRITERION_JSON_INT,
    RustCriterionText = RUST_CRITERION_TEXT_INT,
    RustIai = RUST_IAI_INT,
    // Iai-Callgrind was renamed to Gungraun
    // https://github.com/bencherdev/bencher/issues/619
    #[serde(alias = "rust_iai_callgrind")]
    RustGungraun = RUST_GUNGRAUN_INT,
    RustGungraunStdout = RUST_GUNGRAUN_STDOUT_INT,
    RustGungraunJson = RUST_GUNGRAUN_JSON_INT,
    RustDivan = RUST_DIVAN_INT,
    Cpp = CPP_INT,
    CppGoogle = CPP_GOOGLE_INT,
    CppCatch2 = CPP_CATCH2_INT,
    CppCatch2Xml = CPP_CATCH2_XML_INT,
    CppCatch2Text = CPP_CATCH2_TEXT_INT,
    CppNanobench = CPP_NANOBENCH_INT,
    CppNanobenchJson = CPP_NANOBENCH_JSON_INT,
    CppNanobenchText = CPP_NANOBENCH_TEXT_INT,
    Go = GO_INT,
    GoBench = GO_BENCH_INT,
    GoBenchJson = GO_BENCH_JSON_INT,
    GoBenchText = GO_BENCH_TEXT_INT,
    Java = JAVA_INT,
    JavaJmh = JAVA_JMH_INT,
    CSharp = C_SHARP_INT,
    CSharpDotNet = C_SHARP_DOT_NET_INT,
    Js = JS_INT,
    JsBenchmark = JS_BENCHMARK_INT,
    JsTime = JS_TIME_INT,
    JsVitest = JS_VITEST_INT,
    JsVitestV1 = JS_VITEST_V1_INT,
    JsVitestV5 = JS_VITEST_V5_INT,
    JsDeno = JS_DENO_INT,
    JsMitata = JS_MITATA_INT,
    JsTinybench = JS_TINYBENCH_INT,
    JsReassure = JS_REASSURE_INT,
    Python = PYTHON_INT,
    PythonAsv = PYTHON_ASV_INT,
    PythonAsvJson = PYTHON_ASV_JSON_INT,
    PythonAsvText = PYTHON_ASV_TEXT_INT,
    PythonPytest = PYTHON_PYTEST_INT,
    PythonPyperf = PYTHON_PYPERF_INT,
    Ruby = RUBY_INT,
    RubyBenchmark = RUBY_BENCHMARK_INT,
    RubyBenchmarkIps = RUBY_BENCHMARK_IPS_INT,
    Shell = SHELL_INT,
    ShellHyperfine = SHELL_HYPERFINE_INT,
    ShellHyperfineV1 = SHELL_HYPERFINE_V1_INT,
    ShellHyperfineV2 = SHELL_HYPERFINE_V2_INT,
    Dart = DART_INT,
    DartBenchmarkHarness = DART_BENCHMARK_HARNESS_INT,
    HttpK6 = HTTP_K6_INT,
    HttpK6Json = HTTP_K6_JSON_INT,
    HttpK6JsonSummary = HTTP_K6_JSON_SUMMARY_INT,
    HttpWrk = HTTP_WRK_INT,
    HttpOha = HTTP_OHA_INT,
    HttpOhaJson = HTTP_OHA_JSON_INT,
    HttpOhaText = HTTP_OHA_TEXT_INT,
    HttpVegeta = HTTP_VEGETA_INT,
    HttpVegetaJson = HTTP_VEGETA_JSON_INT,
    HttpVegetaText = HTTP_VEGETA_TEXT_INT,
    HttpAutocannon = HTTP_AUTOCANNON_INT,
    HttpFortio = HTTP_FORTIO_INT,
    HttpBombardier = HTTP_BOMBARDIER_INT,
    HttpLocust = HTTP_LOCUST_INT,
    HttpLocustCsv = HTTP_LOCUST_CSV_INT,
    HttpLocustJson = HTTP_LOCUST_JSON_INT,
    HttpJmeter = HTTP_JMETER_INT,
    HttpArtillery = HTTP_ARTILLERY_INT,
    HttpGatling = HTTP_GATLING_INT,
    HttpHey = HTTP_HEY_INT,
    GrpcGhz = GRPC_GHZ_INT,
    GrpcGhzJson = GRPC_GHZ_JSON_INT,
    GrpcGhzText = GRPC_GHZ_TEXT_INT,
    StorageFio = STORAGE_FIO_INT,
    StorageFioJson = STORAGE_FIO_JSON_INT,
    StorageFioText = STORAGE_FIO_TEXT_INT,
    NetworkIperf3 = NETWORK_IPERF3_INT,
    SwiftBenchmark = SWIFT_BENCHMARK_INT,
    SwiftBenchmarkInflux = SWIFT_BENCHMARK_INFLUX_INT,
    SwiftBenchmarkText = SWIFT_BENCHMARK_TEXT_INT,
    KotlinKotlinx = KOTLIN_KOTLINX_INT,
    PhpPhpbench = PHP_PHPBENCH_INT,
    HaskellCriterion = HASKELL_CRITERION_INT,
    WebLighthouse = WEB_LIGHTHOUSE_INT,
    ShellTime = SHELL_TIME_INT,
    ShellTimeGnu = SHELL_TIME_GNU_INT,
    ShellTimePosix = SHELL_TIME_POSIX_INT,
}

impl Adapter {
    /// Normalize language-level adapters to Magic.
    /// Language-level adapters (e.g. `Rust`, `Cpp`, `Go`) just try all tool-specific adapters
    /// for that language in sequence, which is redundant with `Magic`.
    #[must_use]
    pub fn normalize(self) -> Self {
        match self {
            Self::Rust
            | Self::Cpp
            | Self::Go
            | Self::Java
            | Self::CSharp
            | Self::Js
            | Self::Python
            | Self::Ruby
            | Self::Shell
            | Self::Dart => Self::Magic,
            Self::Magic
            | Self::Json
            | Self::JsonV0
            | Self::JsonV1
            | Self::RustBench
            | Self::RustBenchJson
            | Self::RustBenchText
            | Self::RustCriterion
            | Self::RustCriterionJson
            | Self::RustCriterionText
            | Self::RustIai
            | Self::RustGungraun
            | Self::RustGungraunStdout
            | Self::RustGungraunJson
            | Self::RustDivan
            | Self::CppGoogle
            | Self::CppCatch2
            | Self::CppCatch2Xml
            | Self::CppCatch2Text
            | Self::CppNanobench
            | Self::CppNanobenchJson
            | Self::CppNanobenchText
            | Self::GoBench
            | Self::GoBenchJson
            | Self::GoBenchText
            | Self::JavaJmh
            | Self::CSharpDotNet
            | Self::JsBenchmark
            | Self::JsTime
            | Self::JsVitest
            | Self::JsVitestV1
            | Self::JsVitestV5
            | Self::JsDeno
            | Self::JsMitata
            | Self::JsTinybench
            | Self::JsReassure
            | Self::PythonAsv
            | Self::PythonAsvJson
            | Self::PythonAsvText
            | Self::PythonPytest
            | Self::PythonPyperf
            | Self::RubyBenchmark
            | Self::RubyBenchmarkIps
            | Self::ShellHyperfine
            | Self::ShellHyperfineV1
            | Self::ShellHyperfineV2
            | Self::DartBenchmarkHarness
            | Self::HttpK6
            | Self::HttpK6Json
            | Self::HttpK6JsonSummary
            | Self::HttpWrk
            | Self::HttpOha
            | Self::HttpOhaJson
            | Self::HttpOhaText
            | Self::HttpVegeta
            | Self::HttpVegetaJson
            | Self::HttpVegetaText
            | Self::HttpAutocannon
            | Self::HttpFortio
            | Self::HttpBombardier
            | Self::HttpLocust
            | Self::HttpLocustCsv
            | Self::HttpLocustJson
            | Self::HttpJmeter
            | Self::HttpArtillery
            | Self::HttpGatling
            | Self::HttpHey
            | Self::GrpcGhz
            | Self::GrpcGhzJson
            | Self::GrpcGhzText
            | Self::StorageFio
            | Self::StorageFioJson
            | Self::StorageFioText
            | Self::NetworkIperf3
            | Self::SwiftBenchmark
            | Self::SwiftBenchmarkInflux
            | Self::SwiftBenchmarkText
            | Self::KotlinKotlinx
            | Self::PhpPhpbench
            | Self::HaskellCriterion
            | Self::WebLighthouse
            | Self::ShellTime
            | Self::ShellTimeGnu
            | Self::ShellTimePosix => self,
        }
    }

    /// Every adapter a report can be stored with that is listed as this one.
    #[must_use]
    pub fn listed_from(self) -> Vec<Self> {
        let listed = self.normalize();
        if matches!(listed, Self::Magic) {
            vec![
                Self::Magic,
                Self::Rust,
                Self::Cpp,
                Self::Go,
                Self::Java,
                Self::CSharp,
                Self::Js,
                Self::Python,
                Self::Ruby,
                Self::Shell,
                Self::Dart,
            ]
        } else {
            vec![listed]
        }
    }
}

impl fmt::Display for Adapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Magic => write!(f, "magic"),
            Self::Json => write!(f, "json"),
            Self::JsonV0 => write!(f, "json_v0"),
            Self::JsonV1 => write!(f, "json_v1"),
            Self::Rust => write!(f, "rust"),
            Self::RustBench => write!(f, "rust_bench"),
            Self::RustBenchJson => write!(f, "rust_bench_json"),
            Self::RustBenchText => write!(f, "rust_bench_text"),
            Self::RustCriterion => write!(f, "rust_criterion"),
            Self::RustCriterionJson => write!(f, "rust_criterion_json"),
            Self::RustCriterionText => write!(f, "rust_criterion_text"),
            Self::RustIai => write!(f, "rust_iai"),
            Self::RustGungraun => write!(f, "rust_gungraun"),
            Self::RustGungraunStdout => write!(f, "rust_gungraun_stdout"),
            Self::RustGungraunJson => write!(f, "rust_gungraun_json"),
            Self::RustDivan => write!(f, "rust_divan"),
            Self::Cpp => write!(f, "cpp"),
            Self::CppGoogle => write!(f, "cpp_google"),
            Self::CppCatch2 => write!(f, "cpp_catch2"),
            Self::CppCatch2Xml => write!(f, "cpp_catch2_xml"),
            Self::CppCatch2Text => write!(f, "cpp_catch2_text"),
            Self::CppNanobench => write!(f, "cpp_nanobench"),
            Self::CppNanobenchJson => write!(f, "cpp_nanobench_json"),
            Self::CppNanobenchText => write!(f, "cpp_nanobench_text"),
            Self::Go => write!(f, "go"),
            Self::GoBench => write!(f, "go_bench"),
            Self::GoBenchJson => write!(f, "go_bench_json"),
            Self::GoBenchText => write!(f, "go_bench_text"),
            Self::Java => write!(f, "java"),
            Self::JavaJmh => write!(f, "java_jmh"),
            Self::CSharp => write!(f, "c_sharp"),
            Self::CSharpDotNet => write!(f, "c_sharp_dot_net"),
            Self::Js => write!(f, "js"),
            Self::JsBenchmark => write!(f, "js_benchmark"),
            Self::JsTime => write!(f, "js_time"),
            Self::JsVitest => write!(f, "js_vitest"),
            Self::JsVitestV1 => write!(f, "js_vitest_v1"),
            Self::JsVitestV5 => write!(f, "js_vitest_v5"),
            Self::JsDeno => write!(f, "js_deno"),
            Self::JsMitata => write!(f, "js_mitata"),
            Self::JsTinybench => write!(f, "js_tinybench"),
            Self::JsReassure => write!(f, "js_reassure"),
            Self::Python => write!(f, "python"),
            Self::PythonAsv => write!(f, "python_asv"),
            Self::PythonAsvJson => write!(f, "python_asv_json"),
            Self::PythonAsvText => write!(f, "python_asv_text"),
            Self::PythonPytest => write!(f, "python_pytest"),
            Self::PythonPyperf => write!(f, "python_pyperf"),
            Self::Ruby => write!(f, "ruby"),
            Self::RubyBenchmark => write!(f, "ruby_benchmark"),
            Self::RubyBenchmarkIps => write!(f, "ruby_benchmark_ips"),
            Self::Shell => write!(f, "shell"),
            Self::ShellHyperfine => write!(f, "shell_hyperfine"),
            Self::ShellHyperfineV1 => write!(f, "shell_hyperfine_v1"),
            Self::ShellHyperfineV2 => write!(f, "shell_hyperfine_v2"),
            Self::Dart => write!(f, "dart"),
            Self::DartBenchmarkHarness => write!(f, "dart_benchmark_harness"),
            Self::HttpK6 => write!(f, "http_k6"),
            Self::HttpK6Json => write!(f, "http_k6_json"),
            Self::HttpK6JsonSummary => write!(f, "http_k6_json_summary"),
            Self::HttpWrk => write!(f, "http_wrk"),
            Self::HttpOha => write!(f, "http_oha"),
            Self::HttpOhaJson => write!(f, "http_oha_json"),
            Self::HttpOhaText => write!(f, "http_oha_text"),
            Self::HttpVegeta => write!(f, "http_vegeta"),
            Self::HttpVegetaJson => write!(f, "http_vegeta_json"),
            Self::HttpVegetaText => write!(f, "http_vegeta_text"),
            Self::HttpAutocannon => write!(f, "http_autocannon"),
            Self::HttpFortio => write!(f, "http_fortio"),
            Self::HttpBombardier => write!(f, "http_bombardier"),
            Self::HttpLocust => write!(f, "http_locust"),
            Self::HttpLocustCsv => write!(f, "http_locust_csv"),
            Self::HttpLocustJson => write!(f, "http_locust_json"),
            Self::HttpJmeter => write!(f, "http_jmeter"),
            Self::HttpArtillery => write!(f, "http_artillery"),
            Self::HttpGatling => write!(f, "http_gatling"),
            Self::HttpHey => write!(f, "http_hey"),
            Self::GrpcGhz => write!(f, "grpc_ghz"),
            Self::GrpcGhzJson => write!(f, "grpc_ghz_json"),
            Self::GrpcGhzText => write!(f, "grpc_ghz_text"),
            Self::StorageFio => write!(f, "storage_fio"),
            Self::StorageFioJson => write!(f, "storage_fio_json"),
            Self::StorageFioText => write!(f, "storage_fio_text"),
            Self::NetworkIperf3 => write!(f, "network_iperf3"),
            Self::SwiftBenchmark => write!(f, "swift_benchmark"),
            Self::SwiftBenchmarkInflux => write!(f, "swift_benchmark_influx"),
            Self::SwiftBenchmarkText => write!(f, "swift_benchmark_text"),
            Self::KotlinKotlinx => write!(f, "kotlin_kotlinx"),
            Self::PhpPhpbench => write!(f, "php_phpbench"),
            Self::HaskellCriterion => write!(f, "haskell_criterion"),
            Self::WebLighthouse => write!(f, "web_lighthouse"),
            Self::ShellTime => write!(f, "shell_time"),
            Self::ShellTimeGnu => write!(f, "shell_time_gnu"),
            Self::ShellTimePosix => write!(f, "shell_time_posix"),
        }
    }
}

#[cfg(feature = "db")]
mod adapter {
    use super::{
        Adapter, C_SHARP_DOT_NET_INT, C_SHARP_INT, CPP_CATCH2_INT, CPP_CATCH2_TEXT_INT,
        CPP_CATCH2_XML_INT, CPP_GOOGLE_INT, CPP_INT, CPP_NANOBENCH_INT, CPP_NANOBENCH_JSON_INT,
        CPP_NANOBENCH_TEXT_INT, DART_BENCHMARK_HARNESS_INT, DART_INT, GO_BENCH_INT,
        GO_BENCH_JSON_INT, GO_BENCH_TEXT_INT, GO_INT, GRPC_GHZ_INT, GRPC_GHZ_JSON_INT,
        GRPC_GHZ_TEXT_INT, HASKELL_CRITERION_INT, HTTP_ARTILLERY_INT, HTTP_AUTOCANNON_INT,
        HTTP_BOMBARDIER_INT, HTTP_FORTIO_INT, HTTP_GATLING_INT, HTTP_HEY_INT, HTTP_JMETER_INT,
        HTTP_K6_INT, HTTP_K6_JSON_INT, HTTP_K6_JSON_SUMMARY_INT, HTTP_LOCUST_CSV_INT,
        HTTP_LOCUST_INT, HTTP_LOCUST_JSON_INT, HTTP_OHA_INT, HTTP_OHA_JSON_INT, HTTP_OHA_TEXT_INT,
        HTTP_VEGETA_INT, HTTP_VEGETA_JSON_INT, HTTP_VEGETA_TEXT_INT, HTTP_WRK_INT, JAVA_INT,
        JAVA_JMH_INT, JS_BENCHMARK_INT, JS_DENO_INT, JS_INT, JS_MITATA_INT, JS_REASSURE_INT,
        JS_TIME_INT, JS_TINYBENCH_INT, JS_VITEST_INT, JS_VITEST_V1_INT, JS_VITEST_V5_INT, JSON_INT,
        JSON_V0_INT, JSON_V1_INT, KOTLIN_KOTLINX_INT, MAGIC_INT, NETWORK_IPERF3_INT,
        PHP_PHPBENCH_INT, PYTHON_ASV_INT, PYTHON_ASV_JSON_INT, PYTHON_ASV_TEXT_INT, PYTHON_INT,
        PYTHON_PYPERF_INT, PYTHON_PYTEST_INT, RUBY_BENCHMARK_INT, RUBY_BENCHMARK_IPS_INT, RUBY_INT,
        RUST_BENCH_INT, RUST_BENCH_JSON_INT, RUST_BENCH_TEXT_INT, RUST_CRITERION_INT,
        RUST_CRITERION_JSON_INT, RUST_CRITERION_TEXT_INT, RUST_DIVAN_INT, RUST_GUNGRAUN_INT,
        RUST_GUNGRAUN_JSON_INT, RUST_GUNGRAUN_STDOUT_INT, RUST_IAI_INT, RUST_INT,
        SHELL_HYPERFINE_INT, SHELL_HYPERFINE_V1_INT, SHELL_HYPERFINE_V2_INT, SHELL_INT,
        SHELL_TIME_GNU_INT, SHELL_TIME_INT, SHELL_TIME_POSIX_INT, STORAGE_FIO_INT,
        STORAGE_FIO_JSON_INT, STORAGE_FIO_TEXT_INT, SWIFT_BENCHMARK_INFLUX_INT,
        SWIFT_BENCHMARK_INT, SWIFT_BENCHMARK_TEXT_INT, WEB_LIGHTHOUSE_INT,
    };

    #[derive(Debug, thiserror::Error)]
    pub enum AdapterError {
        #[error("Invalid adapter value: {0}")]
        Invalid(i32),
    }

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for Adapter
    where
        DB: diesel::backend::Backend,
        i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            match self {
                Self::Magic => MAGIC_INT.to_sql(out),
                Self::Json => JSON_INT.to_sql(out),
                Self::JsonV0 => JSON_V0_INT.to_sql(out),
                Self::JsonV1 => JSON_V1_INT.to_sql(out),
                Self::Rust => RUST_INT.to_sql(out),
                Self::RustBench => RUST_BENCH_INT.to_sql(out),
                Self::RustBenchJson => RUST_BENCH_JSON_INT.to_sql(out),
                Self::RustBenchText => RUST_BENCH_TEXT_INT.to_sql(out),
                Self::RustCriterion => RUST_CRITERION_INT.to_sql(out),
                Self::RustCriterionJson => RUST_CRITERION_JSON_INT.to_sql(out),
                Self::RustCriterionText => RUST_CRITERION_TEXT_INT.to_sql(out),
                Self::RustIai => RUST_IAI_INT.to_sql(out),
                Self::RustGungraun => RUST_GUNGRAUN_INT.to_sql(out),
                Self::RustGungraunStdout => RUST_GUNGRAUN_STDOUT_INT.to_sql(out),
                Self::RustGungraunJson => RUST_GUNGRAUN_JSON_INT.to_sql(out),
                Self::RustDivan => RUST_DIVAN_INT.to_sql(out),
                Self::Cpp => CPP_INT.to_sql(out),
                Self::CppGoogle => CPP_GOOGLE_INT.to_sql(out),
                Self::CppCatch2 => CPP_CATCH2_INT.to_sql(out),
                Self::CppCatch2Xml => CPP_CATCH2_XML_INT.to_sql(out),
                Self::CppCatch2Text => CPP_CATCH2_TEXT_INT.to_sql(out),
                Self::CppNanobench => CPP_NANOBENCH_INT.to_sql(out),
                Self::CppNanobenchJson => CPP_NANOBENCH_JSON_INT.to_sql(out),
                Self::CppNanobenchText => CPP_NANOBENCH_TEXT_INT.to_sql(out),
                Self::Go => GO_INT.to_sql(out),
                Self::GoBench => GO_BENCH_INT.to_sql(out),
                Self::GoBenchJson => GO_BENCH_JSON_INT.to_sql(out),
                Self::GoBenchText => GO_BENCH_TEXT_INT.to_sql(out),
                Self::Java => JAVA_INT.to_sql(out),
                Self::JavaJmh => JAVA_JMH_INT.to_sql(out),
                Self::CSharp => C_SHARP_INT.to_sql(out),
                Self::CSharpDotNet => C_SHARP_DOT_NET_INT.to_sql(out),
                Self::Js => JS_INT.to_sql(out),
                Self::JsBenchmark => JS_BENCHMARK_INT.to_sql(out),
                Self::JsTime => JS_TIME_INT.to_sql(out),
                Self::JsVitest => JS_VITEST_INT.to_sql(out),
                Self::JsVitestV1 => JS_VITEST_V1_INT.to_sql(out),
                Self::JsVitestV5 => JS_VITEST_V5_INT.to_sql(out),
                Self::JsDeno => JS_DENO_INT.to_sql(out),
                Self::JsMitata => JS_MITATA_INT.to_sql(out),
                Self::JsTinybench => JS_TINYBENCH_INT.to_sql(out),
                Self::JsReassure => JS_REASSURE_INT.to_sql(out),
                Self::Python => PYTHON_INT.to_sql(out),
                Self::PythonAsv => PYTHON_ASV_INT.to_sql(out),
                Self::PythonAsvJson => PYTHON_ASV_JSON_INT.to_sql(out),
                Self::PythonAsvText => PYTHON_ASV_TEXT_INT.to_sql(out),
                Self::PythonPytest => PYTHON_PYTEST_INT.to_sql(out),
                Self::PythonPyperf => PYTHON_PYPERF_INT.to_sql(out),
                Self::Ruby => RUBY_INT.to_sql(out),
                Self::RubyBenchmark => RUBY_BENCHMARK_INT.to_sql(out),
                Self::RubyBenchmarkIps => RUBY_BENCHMARK_IPS_INT.to_sql(out),
                Self::Shell => SHELL_INT.to_sql(out),
                Self::ShellHyperfine => SHELL_HYPERFINE_INT.to_sql(out),
                Self::ShellHyperfineV1 => SHELL_HYPERFINE_V1_INT.to_sql(out),
                Self::ShellHyperfineV2 => SHELL_HYPERFINE_V2_INT.to_sql(out),
                Self::Dart => DART_INT.to_sql(out),
                Self::DartBenchmarkHarness => DART_BENCHMARK_HARNESS_INT.to_sql(out),
                Self::HttpK6 => HTTP_K6_INT.to_sql(out),
                Self::HttpK6Json => HTTP_K6_JSON_INT.to_sql(out),
                Self::HttpK6JsonSummary => HTTP_K6_JSON_SUMMARY_INT.to_sql(out),
                Self::HttpWrk => HTTP_WRK_INT.to_sql(out),
                Self::HttpOha => HTTP_OHA_INT.to_sql(out),
                Self::HttpOhaJson => HTTP_OHA_JSON_INT.to_sql(out),
                Self::HttpOhaText => HTTP_OHA_TEXT_INT.to_sql(out),
                Self::HttpVegeta => HTTP_VEGETA_INT.to_sql(out),
                Self::HttpVegetaJson => HTTP_VEGETA_JSON_INT.to_sql(out),
                Self::HttpVegetaText => HTTP_VEGETA_TEXT_INT.to_sql(out),
                Self::HttpAutocannon => HTTP_AUTOCANNON_INT.to_sql(out),
                Self::HttpFortio => HTTP_FORTIO_INT.to_sql(out),
                Self::HttpBombardier => HTTP_BOMBARDIER_INT.to_sql(out),
                Self::HttpLocust => HTTP_LOCUST_INT.to_sql(out),
                Self::HttpLocustCsv => HTTP_LOCUST_CSV_INT.to_sql(out),
                Self::HttpLocustJson => HTTP_LOCUST_JSON_INT.to_sql(out),
                Self::HttpJmeter => HTTP_JMETER_INT.to_sql(out),
                Self::HttpArtillery => HTTP_ARTILLERY_INT.to_sql(out),
                Self::HttpGatling => HTTP_GATLING_INT.to_sql(out),
                Self::HttpHey => HTTP_HEY_INT.to_sql(out),
                Self::GrpcGhz => GRPC_GHZ_INT.to_sql(out),
                Self::GrpcGhzJson => GRPC_GHZ_JSON_INT.to_sql(out),
                Self::GrpcGhzText => GRPC_GHZ_TEXT_INT.to_sql(out),
                Self::StorageFio => STORAGE_FIO_INT.to_sql(out),
                Self::StorageFioJson => STORAGE_FIO_JSON_INT.to_sql(out),
                Self::StorageFioText => STORAGE_FIO_TEXT_INT.to_sql(out),
                Self::NetworkIperf3 => NETWORK_IPERF3_INT.to_sql(out),
                Self::SwiftBenchmark => SWIFT_BENCHMARK_INT.to_sql(out),
                Self::SwiftBenchmarkInflux => SWIFT_BENCHMARK_INFLUX_INT.to_sql(out),
                Self::SwiftBenchmarkText => SWIFT_BENCHMARK_TEXT_INT.to_sql(out),
                Self::KotlinKotlinx => KOTLIN_KOTLINX_INT.to_sql(out),
                Self::PhpPhpbench => PHP_PHPBENCH_INT.to_sql(out),
                Self::HaskellCriterion => HASKELL_CRITERION_INT.to_sql(out),
                Self::WebLighthouse => WEB_LIGHTHOUSE_INT.to_sql(out),
                Self::ShellTime => SHELL_TIME_INT.to_sql(out),
                Self::ShellTimeGnu => SHELL_TIME_GNU_INT.to_sql(out),
                Self::ShellTimePosix => SHELL_TIME_POSIX_INT.to_sql(out),
            }
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for Adapter
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            match i32::from_sql(bytes)? {
                MAGIC_INT => Ok(Self::Magic),
                JSON_INT => Ok(Self::Json),
                JSON_V0_INT => Ok(Self::JsonV0),
                JSON_V1_INT => Ok(Self::JsonV1),
                RUST_INT => Ok(Self::Rust),
                RUST_BENCH_INT => Ok(Self::RustBench),
                RUST_BENCH_JSON_INT => Ok(Self::RustBenchJson),
                RUST_BENCH_TEXT_INT => Ok(Self::RustBenchText),
                RUST_CRITERION_INT => Ok(Self::RustCriterion),
                RUST_CRITERION_JSON_INT => Ok(Self::RustCriterionJson),
                RUST_CRITERION_TEXT_INT => Ok(Self::RustCriterionText),
                RUST_IAI_INT => Ok(Self::RustIai),
                RUST_GUNGRAUN_INT => Ok(Self::RustGungraun),
                RUST_GUNGRAUN_STDOUT_INT => Ok(Self::RustGungraunStdout),
                RUST_GUNGRAUN_JSON_INT => Ok(Self::RustGungraunJson),
                RUST_DIVAN_INT => Ok(Self::RustDivan),
                CPP_INT => Ok(Self::Cpp),
                CPP_GOOGLE_INT => Ok(Self::CppGoogle),
                CPP_CATCH2_INT => Ok(Self::CppCatch2),
                CPP_CATCH2_XML_INT => Ok(Self::CppCatch2Xml),
                CPP_CATCH2_TEXT_INT => Ok(Self::CppCatch2Text),
                CPP_NANOBENCH_INT => Ok(Self::CppNanobench),
                CPP_NANOBENCH_JSON_INT => Ok(Self::CppNanobenchJson),
                CPP_NANOBENCH_TEXT_INT => Ok(Self::CppNanobenchText),
                GO_INT => Ok(Self::Go),
                GO_BENCH_INT => Ok(Self::GoBench),
                GO_BENCH_JSON_INT => Ok(Self::GoBenchJson),
                GO_BENCH_TEXT_INT => Ok(Self::GoBenchText),
                JAVA_INT => Ok(Self::Java),
                JAVA_JMH_INT => Ok(Self::JavaJmh),
                C_SHARP_INT => Ok(Self::CSharp),
                C_SHARP_DOT_NET_INT => Ok(Self::CSharpDotNet),
                JS_INT => Ok(Self::Js),
                JS_BENCHMARK_INT => Ok(Self::JsBenchmark),
                JS_TIME_INT => Ok(Self::JsTime),
                JS_VITEST_INT => Ok(Self::JsVitest),
                JS_VITEST_V1_INT => Ok(Self::JsVitestV1),
                JS_VITEST_V5_INT => Ok(Self::JsVitestV5),
                JS_DENO_INT => Ok(Self::JsDeno),
                JS_MITATA_INT => Ok(Self::JsMitata),
                JS_TINYBENCH_INT => Ok(Self::JsTinybench),
                JS_REASSURE_INT => Ok(Self::JsReassure),
                PYTHON_INT => Ok(Self::Python),
                PYTHON_ASV_INT => Ok(Self::PythonAsv),
                PYTHON_ASV_JSON_INT => Ok(Self::PythonAsvJson),
                PYTHON_ASV_TEXT_INT => Ok(Self::PythonAsvText),
                PYTHON_PYTEST_INT => Ok(Self::PythonPytest),
                PYTHON_PYPERF_INT => Ok(Self::PythonPyperf),
                RUBY_INT => Ok(Self::Ruby),
                RUBY_BENCHMARK_INT => Ok(Self::RubyBenchmark),
                RUBY_BENCHMARK_IPS_INT => Ok(Self::RubyBenchmarkIps),
                SHELL_INT => Ok(Self::Shell),
                SHELL_HYPERFINE_INT => Ok(Self::ShellHyperfine),
                SHELL_HYPERFINE_V1_INT => Ok(Self::ShellHyperfineV1),
                SHELL_HYPERFINE_V2_INT => Ok(Self::ShellHyperfineV2),
                DART_INT => Ok(Self::Dart),
                DART_BENCHMARK_HARNESS_INT => Ok(Self::DartBenchmarkHarness),
                HTTP_K6_INT => Ok(Self::HttpK6),
                HTTP_K6_JSON_INT => Ok(Self::HttpK6Json),
                HTTP_K6_JSON_SUMMARY_INT => Ok(Self::HttpK6JsonSummary),
                HTTP_WRK_INT => Ok(Self::HttpWrk),
                HTTP_OHA_INT => Ok(Self::HttpOha),
                HTTP_OHA_JSON_INT => Ok(Self::HttpOhaJson),
                HTTP_OHA_TEXT_INT => Ok(Self::HttpOhaText),
                HTTP_VEGETA_INT => Ok(Self::HttpVegeta),
                HTTP_VEGETA_JSON_INT => Ok(Self::HttpVegetaJson),
                HTTP_VEGETA_TEXT_INT => Ok(Self::HttpVegetaText),
                HTTP_AUTOCANNON_INT => Ok(Self::HttpAutocannon),
                HTTP_FORTIO_INT => Ok(Self::HttpFortio),
                HTTP_BOMBARDIER_INT => Ok(Self::HttpBombardier),
                HTTP_LOCUST_INT => Ok(Self::HttpLocust),
                HTTP_LOCUST_CSV_INT => Ok(Self::HttpLocustCsv),
                HTTP_LOCUST_JSON_INT => Ok(Self::HttpLocustJson),
                HTTP_JMETER_INT => Ok(Self::HttpJmeter),
                HTTP_ARTILLERY_INT => Ok(Self::HttpArtillery),
                HTTP_GATLING_INT => Ok(Self::HttpGatling),
                HTTP_HEY_INT => Ok(Self::HttpHey),
                GRPC_GHZ_INT => Ok(Self::GrpcGhz),
                GRPC_GHZ_JSON_INT => Ok(Self::GrpcGhzJson),
                GRPC_GHZ_TEXT_INT => Ok(Self::GrpcGhzText),
                STORAGE_FIO_INT => Ok(Self::StorageFio),
                STORAGE_FIO_JSON_INT => Ok(Self::StorageFioJson),
                STORAGE_FIO_TEXT_INT => Ok(Self::StorageFioText),
                NETWORK_IPERF3_INT => Ok(Self::NetworkIperf3),
                SWIFT_BENCHMARK_INT => Ok(Self::SwiftBenchmark),
                SWIFT_BENCHMARK_INFLUX_INT => Ok(Self::SwiftBenchmarkInflux),
                SWIFT_BENCHMARK_TEXT_INT => Ok(Self::SwiftBenchmarkText),
                KOTLIN_KOTLINX_INT => Ok(Self::KotlinKotlinx),
                PHP_PHPBENCH_INT => Ok(Self::PhpPhpbench),
                HASKELL_CRITERION_INT => Ok(Self::HaskellCriterion),
                WEB_LIGHTHOUSE_INT => Ok(Self::WebLighthouse),
                SHELL_TIME_INT => Ok(Self::ShellTime),
                SHELL_TIME_GNU_INT => Ok(Self::ShellTimeGnu),
                SHELL_TIME_POSIX_INT => Ok(Self::ShellTimePosix),
                value => Err(Box::new(AdapterError::Invalid(value))),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum JsonAverage {
    #[default]
    Mean,
    Median,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum JsonFold {
    Min,
    Max,
    Mean,
    Median,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReports(pub Vec<JsonReport>);

crate::from_vec!(JsonReports[JsonReport]);

#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReport {
    pub uuid: ReportUuid,
    pub user: Option<JsonPubUser>,
    /// The project key that created the report, if one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<JsonPubProjectKey>,
    pub project: JsonProject,
    pub branch: JsonBranch,
    pub testbed: JsonTestbed,
    pub start_time: DateTime,
    pub end_time: DateTime,
    /// The BMF version the report's results were read at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bmf_version: Option<BmfVersion>,
    pub adapter: Adapter,
    /// How the report's results parsed, once they are processed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_outcome: Option<ParseOutcome>,
    /// The report results, one list of results per iteration.
    /// Omitted by default from the reports list endpoint; use the `expand` query param to include them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results: Option<JsonReportResults>,
    /// The report alerts.
    /// Omitted by default from the reports list endpoint; use the `expand` query param to include them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alerts: Option<JsonReportAlerts>,
    /// The report counts.
    #[serde(default)]
    pub counts: JsonReportCounts,
    /// What the report skipped instead of ingesting,
    /// omitted when it skipped nothing and from the reports list endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<JsonReportWarning>>,
    #[cfg(feature = "plus")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<JobUuid>,
    /// What the organization needs to know about its Self-Hosted license,
    /// only on the response that created the report, and omitted when there is nothing to know.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<JsonReportLicense>,
    /// The output files stored with the report, omitted from the reports list endpoint.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifacts: Option<Vec<JsonArtifact>>,
    /// The profile that Bencher took of the report's job, with the one to compare it with,
    /// omitted when it took none and from the reports list endpoint.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<JsonReportProfile>,
    pub created: DateTime,
}

#[typeshare::typeshare]
pub type JsonReportResults = Vec<JsonReportIteration>;

#[typeshare::typeshare]
pub type JsonReportIteration = Vec<JsonReportResult>;

/// One variant of one benchmark, in one iteration of a report.
///
/// A benchmark reports as many results per iteration as it has variants, so
/// the variant is what tells two results of one benchmark apart.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportResult {
    pub iteration: Iteration,
    pub benchmark: JsonBenchmark,
    /// The variant this result ran with.
    pub variant: JsonReportVariant,
    pub measures: Vec<JsonReportMeasure>,
}

/// The variant a report result ran with.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportVariant {
    pub uuid: VariantUuid,
    pub parameters: ParameterSet,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportMeasure {
    pub measure: JsonMeasure,
    /// Every metric ingested for this measure, in a stable order.
    pub metrics: Vec<JsonReportMetric>,

    /// Deprecated. The metric triple, reconstructed from the `value` row and its
    /// `lower_value`/`upper_value` siblings. Retained for compatibility with older
    /// clients and removed in a future release.
    ///
    /// Absent when the measure carries no `value` name, which BMF v1 permits. Never
    /// absent for anything an older client could produce.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<JsonMetricTriple>,
    /// Deprecated. The threshold that checked the `value` row, if any.
    pub threshold: Option<JsonThresholdModel>,
    /// Deprecated. The boundary computed for the `value` row, if any.
    pub boundary: Option<JsonBoundary>,
}

/// The most thresholds that a metric lists of those whose changepoint models watch its line.
pub const MAX_CHANGEPOINT_THRESHOLDS: usize = 8;

/// Exactly one `metric` row: the metric's name and value.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportMetric {
    pub uuid: MetricUuid,
    pub name: MetricName,
    pub value: OrderedFloat<f64>,
    /// Every threshold that checked this metric, with the boundary it produced,
    /// in UUID order: creation order for a `UUIDv7` and deterministic for all.
    /// The order is not a ranking, and the first entry is not a winner.
    pub boundaries: Vec<JsonReportBoundary>,
    /// The first 8 thresholds, in UUID order, whose changepoint models watch this metric's line,
    /// omitted when none does.
    /// Unlike `boundaries`, this is the state when the report is read, not when it was created.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changepoint_thresholds: Vec<ThresholdUuid>,
}

/// A threshold and the boundary it produced, together.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportBoundary {
    pub threshold: JsonThresholdModel,
    pub boundary: JsonBoundary,
}

#[typeshare::typeshare]
pub type JsonReportAlerts = Vec<JsonAlert>;

/// Counts for a report.
#[typeshare::typeshare]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportCounts {
    /// Counts for the report results, one entry per iteration.
    pub results: Vec<JsonReportIterationCounts>,
    /// Counts for the report alerts.
    pub alerts: JsonReportAlertsCounts,
}

/// Counts for a single iteration of a report.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportIterationCounts {
    /// The number of results in this iteration: one per variant, so one per
    /// benchmark for a benchmark that reports a single variant.
    pub benchmarks: u32,
    /// The number of distinct measures in this iteration.
    pub measures: u32,
    /// The number of lines in this iteration: one per variant, measure, and metric name.
    #[serde(default)]
    pub lines: u32,
}

/// Counts for the alerts of a report.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportAlertsCounts {
    /// The total number of alerts.
    pub total: u32,
    /// The number of active alerts.
    pub active: u32,
}

/// How many of one resource a report handled with one action.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportWarning {
    pub resource: ReportWarningResource,
    pub action: ReportWarningAction,
    pub count: u32,
}

const RESOURCE_BENCHMARK_INT: i32 = 0;
const RESOURCE_VARIANT_INT: i32 = 1;
const RESOURCE_MEASURE_INT: i32 = 2;
const RESOURCE_METRIC_INT: i32 = 3;
const RESOURCE_THRESHOLD_INT: i32 = 4;
const RESOURCE_ADAPTER_INT: i32 = 5;
const RESOURCE_AVERAGE_INT: i32 = 6;
const RESOURCE_FOLD_INT: i32 = 7;
const RESOURCE_CHANGEPOINT_MODEL_INT: i32 = 8;
const RESOURCE_SIGNIFICANCE_INT: i32 = 9;
const RESOURCE_CONFIRMATIONS_INT: i32 = 10;

/// The resource a report warning counts.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum ReportWarningResource {
    Benchmark = RESOURCE_BENCHMARK_INT,
    Variant = RESOURCE_VARIANT_INT,
    Measure = RESOURCE_MEASURE_INT,
    Metric = RESOURCE_METRIC_INT,
    Threshold = RESOURCE_THRESHOLD_INT,
    Adapter = RESOURCE_ADAPTER_INT,
    Average = RESOURCE_AVERAGE_INT,
    Fold = RESOURCE_FOLD_INT,
    ChangepointModel = RESOURCE_CHANGEPOINT_MODEL_INT,
    Significance = RESOURCE_SIGNIFICANCE_INT,
    Confirmations = RESOURCE_CONFIRMATIONS_INT,
}

const ACTION_SKIP_INT: i32 = 0;
const ACTION_IGNORE_INT: i32 = 1;

/// What a report did with the resources a warning counts.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum ReportWarningAction {
    /// The report did not ingest them.
    Skip = ACTION_SKIP_INT,
    /// The report received them and set them aside.
    Ignore = ACTION_IGNORE_INT,
}

#[cfg(feature = "db")]
mod report_warning_db {
    use super::{
        ACTION_IGNORE_INT, ACTION_SKIP_INT, RESOURCE_ADAPTER_INT, RESOURCE_AVERAGE_INT,
        RESOURCE_BENCHMARK_INT, RESOURCE_CHANGEPOINT_MODEL_INT, RESOURCE_CONFIRMATIONS_INT,
        RESOURCE_FOLD_INT, RESOURCE_MEASURE_INT, RESOURCE_METRIC_INT, RESOURCE_SIGNIFICANCE_INT,
        RESOURCE_THRESHOLD_INT, RESOURCE_VARIANT_INT, ReportWarningAction, ReportWarningResource,
    };

    #[derive(Debug, thiserror::Error)]
    pub enum ReportWarningError {
        #[error("Invalid report warning resource value: {0}")]
        Resource(i32),
        #[error("Invalid report warning action value: {0}")]
        Action(i32),
    }

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for ReportWarningResource
    where
        DB: diesel::backend::Backend,
        i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            match self {
                Self::Benchmark => RESOURCE_BENCHMARK_INT.to_sql(out),
                Self::Variant => RESOURCE_VARIANT_INT.to_sql(out),
                Self::Measure => RESOURCE_MEASURE_INT.to_sql(out),
                Self::Metric => RESOURCE_METRIC_INT.to_sql(out),
                Self::Threshold => RESOURCE_THRESHOLD_INT.to_sql(out),
                Self::Adapter => RESOURCE_ADAPTER_INT.to_sql(out),
                Self::Average => RESOURCE_AVERAGE_INT.to_sql(out),
                Self::Fold => RESOURCE_FOLD_INT.to_sql(out),
                Self::ChangepointModel => RESOURCE_CHANGEPOINT_MODEL_INT.to_sql(out),
                Self::Significance => RESOURCE_SIGNIFICANCE_INT.to_sql(out),
                Self::Confirmations => RESOURCE_CONFIRMATIONS_INT.to_sql(out),
            }
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for ReportWarningResource
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            match i32::from_sql(bytes)? {
                RESOURCE_BENCHMARK_INT => Ok(Self::Benchmark),
                RESOURCE_VARIANT_INT => Ok(Self::Variant),
                RESOURCE_MEASURE_INT => Ok(Self::Measure),
                RESOURCE_METRIC_INT => Ok(Self::Metric),
                RESOURCE_THRESHOLD_INT => Ok(Self::Threshold),
                RESOURCE_ADAPTER_INT => Ok(Self::Adapter),
                RESOURCE_AVERAGE_INT => Ok(Self::Average),
                RESOURCE_FOLD_INT => Ok(Self::Fold),
                RESOURCE_CHANGEPOINT_MODEL_INT => Ok(Self::ChangepointModel),
                RESOURCE_SIGNIFICANCE_INT => Ok(Self::Significance),
                RESOURCE_CONFIRMATIONS_INT => Ok(Self::Confirmations),
                value => Err(Box::new(ReportWarningError::Resource(value))),
            }
        }
    }

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for ReportWarningAction
    where
        DB: diesel::backend::Backend,
        i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            match self {
                Self::Skip => ACTION_SKIP_INT.to_sql(out),
                Self::Ignore => ACTION_IGNORE_INT.to_sql(out),
            }
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for ReportWarningAction
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            match i32::from_sql(bytes)? {
                ACTION_SKIP_INT => Ok(Self::Skip),
                ACTION_IGNORE_INT => Ok(Self::Ignore),
                value => Err(Box::new(ReportWarningError::Action(value))),
            }
        }
    }
}

const PARSE_OUTCOME_PARSED_INT: i32 = 0;
const PARSE_OUTCOME_FAILED_INT: i32 = 1;
const PARSE_OUTCOME_EMPTY_INT: i32 = 2;

/// How a report's results parsed: for a job, the job's own results, without the counts its runner
/// read of the guest.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum ParseOutcome {
    /// Every iteration parsed, and they hold at least one metric.
    Parsed = PARSE_OUTCOME_PARSED_INT,
    /// An iteration failed to parse.
    Failed = PARSE_OUTCOME_FAILED_INT,
    /// Every iteration parsed, and they hold no metric.
    Empty = PARSE_OUTCOME_EMPTY_INT,
}

#[cfg(feature = "db")]
mod parse_outcome_db {
    use super::{
        PARSE_OUTCOME_EMPTY_INT, PARSE_OUTCOME_FAILED_INT, PARSE_OUTCOME_PARSED_INT, ParseOutcome,
    };

    #[derive(Debug, thiserror::Error)]
    pub enum ParseOutcomeError {
        #[error("Invalid parse outcome value: {0}")]
        Invalid(i32),
    }

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for ParseOutcome
    where
        DB: diesel::backend::Backend,
        i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            match self {
                Self::Parsed => PARSE_OUTCOME_PARSED_INT.to_sql(out),
                Self::Failed => PARSE_OUTCOME_FAILED_INT.to_sql(out),
                Self::Empty => PARSE_OUTCOME_EMPTY_INT.to_sql(out),
            }
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for ParseOutcome
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            match i32::from_sql(bytes)? {
                PARSE_OUTCOME_PARSED_INT => Ok(Self::Parsed),
                PARSE_OUTCOME_FAILED_INT => Ok(Self::Failed),
                PARSE_OUTCOME_EMPTY_INT => Ok(Self::Empty),
                value => Err(Box::new(ParseOutcomeError::Invalid(value))),
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportQueryParams {
    /// Filter by branch UUID, slug, or name exact match.
    pub branch: Option<String>,
    /// Filter by testbed UUID, slug, or name exact match.
    pub testbed: Option<String>,
    /// Filter by adapter, as reports list it.
    pub adapter: Option<Adapter>,
    /// Filter for reports after the given date time in milliseconds.
    pub start_time: Option<DateTimeMillis>,
    /// Filter for reports before the given date time in milliseconds.
    pub end_time: Option<DateTimeMillis>,
    /// If set to `active`, only return reports with at least one active alert.
    pub alerts: Option<ReportAlerts>,
    /// If set to `true`, only return reports with an archived branch or testbed.
    /// If not set or set to `false`, only returns reports with non-archived branches and testbeds.
    pub archived: Option<bool>,
    /// If set to `true`, include the full results and alerts for each report, until the page reaches its limit.
    /// If not set or set to `false`, the results and alerts are omitted and only the counts are included.
    pub expand: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct JsonReportQuery {
    pub branch: Option<BranchNameId>,
    pub testbed: Option<TestbedNameId>,
    pub adapter: Option<Adapter>,
    pub start_time: Option<DateTime>,
    pub end_time: Option<DateTime>,
    pub alerts: Option<ReportAlerts>,
    pub archived: Option<bool>,
    pub expand: Option<bool>,
}

impl TryFrom<JsonReportQueryParams> for JsonReportQuery {
    type Error = UrlEncodedError;

    fn try_from(query_params: JsonReportQueryParams) -> Result<Self, Self::Error> {
        let JsonReportQueryParams {
            branch,
            testbed,
            adapter,
            start_time,
            end_time,
            alerts,
            archived,
            expand,
        } = query_params;

        let branch = if let Some(branch) = branch {
            Some(from_urlencoded(&branch)?)
        } else {
            None
        };
        let testbed = if let Some(testbed) = testbed {
            Some(from_urlencoded(&testbed)?)
        } else {
            None
        };

        Ok(Self {
            branch,
            testbed,
            adapter,
            start_time: start_time.map(Into::into),
            end_time: end_time.map(Into::into),
            alerts,
            archived,
            expand,
        })
    }
}

impl JsonReportQuery {
    pub fn branch(&self) -> Option<String> {
        self.branch.as_ref().map(to_urlencoded)
    }

    pub fn testbed(&self) -> Option<String> {
        self.testbed.as_ref().map(to_urlencoded)
    }

    pub fn start_time(&self) -> Option<DateTimeMillis> {
        self.start_time.map(Into::into)
    }

    pub fn end_time(&self) -> Option<DateTimeMillis> {
        self.end_time.map(Into::into)
    }
}

/// Which reports to list by their alerts.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ReportAlerts {
    /// Reports with at least one active alert.
    Active,
}

#[typeshare::typeshare]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, derive_more::Display, Serialize, Deserialize,
)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
pub struct Iteration(pub u32);

impl Iteration {
    pub fn as_usize(self) -> usize {
        self.0 as usize
    }
}

impl From<Iteration> for u32 {
    fn from(value: Iteration) -> Self {
        value.0
    }
}

impl std::str::FromStr for Iteration {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u32>().map(Self)
    }
}

#[cfg(feature = "db")]
mod iteration {
    use super::Iteration;

    impl From<usize> for Iteration {
        fn from(value: usize) -> Self {
            Self(u32::try_from(value).unwrap_or_default())
        }
    }

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for Iteration
    where
        DB: diesel::backend::Backend,
        for<'a> i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>
            + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            out.set_value(i32::try_from(self.0)?);
            Ok(diesel::serialize::IsNull::No)
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for Iteration
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            Ok(Self(u32::try_from(i32::from_sql(bytes)?)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_PARAMETER_KEYS;

    /// Kills a report threshold that reads its filter without the input caps.
    #[test]
    fn threshold_entry_parameters_past_the_key_cap_error() {
        let entries = |count: usize| {
            let keys = (0..count)
                .map(|key| (format!("k{key}"), serde_json::Value::from(key)))
                .collect::<serde_json::Map<_, _>>();
            serde_json::json!([{
                "parameters": [keys],
                "measure": "latency",
                "metric": "value",
                "model": { "test": "t_test" },
            }])
        };
        serde_json::from_value::<JsonReportThresholdModels>(entries(MAX_PARAMETER_KEYS))
            .expect("Failed to read a threshold entry at the cap");
        serde_json::from_value::<JsonReportThresholdModels>(entries(MAX_PARAMETER_KEYS + 1))
            .unwrap_err();
    }

    #[test]
    fn from_str_valid() {
        assert_eq!("0".parse::<Iteration>().unwrap(), Iteration(0));
        assert_eq!("1".parse::<Iteration>().unwrap(), Iteration(1));
        assert_eq!("42".parse::<Iteration>().unwrap(), Iteration(42));
    }

    #[test]
    fn from_str_invalid() {
        "".parse::<Iteration>().unwrap_err();
        "abc".parse::<Iteration>().unwrap_err();
        "-1".parse::<Iteration>().unwrap_err();
    }

    #[test]
    fn as_usize() {
        assert_eq!(Iteration(42).as_usize(), 42usize);
    }

    // Kills a report from a server that predates `changepoint_thresholds` refused, and an empty list
    // written to a client.
    #[test]
    fn a_metric_without_changepoint_thresholds_round_trips() {
        let json = serde_json::json!({
            "uuid": "99999999-9999-9999-9999-999999999999",
            "name": "value",
            "value": 1.0,
            "boundaries": [],
        });
        let metric: JsonReportMetric = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(metric.changepoint_thresholds, Vec::new());
        assert_eq!(serde_json::to_value(metric).unwrap(), json);
    }

    // A refused changepoint model keeps what was written and names the field its type or its rule
    // refuses, since the server's log is the only place that says why.
    #[test]
    fn a_refused_changepoint_model_names_its_field() {
        for (field, value) in [
            ("significance", serde_json::json!(1.5)),
            ("max_sample_size", serde_json::json!(0)),
            ("upper_boundary", serde_json::json!(-1)),
            ("window", serde_json::json!(3600)),
            ("confirmations", serde_json::json!(21)),
        ] {
            let mut written = serde_json::json!({
                "test": "changepoint",
                "max_sample_size": 50,
                "upper_boundary": 0.05,
                "significance": 0.001,
            });
            written[field] = value;
            match serde_json::from_value(written.clone()).unwrap() {
                JsonReportThresholdEntryModel::Refused { model, error } => {
                    assert_eq!(model, written, "{field}");
                    assert!(error.contains(field), "{field}: {error}");
                },
                JsonReportThresholdEntryModel::Model(model) => panic!("{field}: read {model:?}"),
            }
        }
    }

    const ADAPTERS: [Adapter; 94] = [
        Adapter::Magic,
        Adapter::Json,
        Adapter::JsonV0,
        Adapter::JsonV1,
        Adapter::Rust,
        Adapter::RustBench,
        Adapter::RustBenchJson,
        Adapter::RustBenchText,
        Adapter::RustCriterion,
        Adapter::RustCriterionJson,
        Adapter::RustCriterionText,
        Adapter::RustIai,
        Adapter::RustGungraun,
        Adapter::RustGungraunStdout,
        Adapter::RustGungraunJson,
        Adapter::RustDivan,
        Adapter::Cpp,
        Adapter::CppGoogle,
        Adapter::CppCatch2,
        Adapter::CppCatch2Xml,
        Adapter::CppCatch2Text,
        Adapter::CppNanobench,
        Adapter::CppNanobenchJson,
        Adapter::CppNanobenchText,
        Adapter::Go,
        Adapter::GoBench,
        Adapter::GoBenchJson,
        Adapter::GoBenchText,
        Adapter::Java,
        Adapter::JavaJmh,
        Adapter::CSharp,
        Adapter::CSharpDotNet,
        Adapter::Js,
        Adapter::JsBenchmark,
        Adapter::JsTime,
        Adapter::JsVitest,
        Adapter::JsVitestV1,
        Adapter::JsVitestV5,
        Adapter::JsDeno,
        Adapter::JsMitata,
        Adapter::JsTinybench,
        Adapter::JsReassure,
        Adapter::Python,
        Adapter::PythonAsv,
        Adapter::PythonAsvJson,
        Adapter::PythonAsvText,
        Adapter::PythonPytest,
        Adapter::PythonPyperf,
        Adapter::Ruby,
        Adapter::RubyBenchmark,
        Adapter::RubyBenchmarkIps,
        Adapter::Shell,
        Adapter::ShellHyperfine,
        Adapter::ShellHyperfineV1,
        Adapter::ShellHyperfineV2,
        Adapter::Dart,
        Adapter::DartBenchmarkHarness,
        Adapter::HttpK6,
        Adapter::HttpK6Json,
        Adapter::HttpK6JsonSummary,
        Adapter::HttpWrk,
        Adapter::HttpOha,
        Adapter::HttpOhaJson,
        Adapter::HttpOhaText,
        Adapter::HttpVegeta,
        Adapter::HttpVegetaJson,
        Adapter::HttpVegetaText,
        Adapter::HttpAutocannon,
        Adapter::HttpFortio,
        Adapter::HttpBombardier,
        Adapter::HttpLocust,
        Adapter::HttpLocustCsv,
        Adapter::HttpLocustJson,
        Adapter::HttpJmeter,
        Adapter::HttpArtillery,
        Adapter::HttpGatling,
        Adapter::HttpHey,
        Adapter::GrpcGhz,
        Adapter::GrpcGhzJson,
        Adapter::GrpcGhzText,
        Adapter::StorageFio,
        Adapter::StorageFioJson,
        Adapter::StorageFioText,
        Adapter::NetworkIperf3,
        Adapter::SwiftBenchmark,
        Adapter::SwiftBenchmarkInflux,
        Adapter::SwiftBenchmarkText,
        Adapter::KotlinKotlinx,
        Adapter::PhpPhpbench,
        Adapter::HaskellCriterion,
        Adapter::WebLighthouse,
        Adapter::ShellTime,
        Adapter::ShellTimeGnu,
        Adapter::ShellTimePosix,
    ];

    // A new variant fails to compile here until it joins `ADAPTERS` above.
    const fn listed_in_adapters(adapter: Adapter) -> bool {
        match adapter {
            Adapter::Magic
            | Adapter::Json
            | Adapter::JsonV0
            | Adapter::JsonV1
            | Adapter::Rust
            | Adapter::RustBench
            | Adapter::RustBenchJson
            | Adapter::RustBenchText
            | Adapter::RustCriterion
            | Adapter::RustCriterionJson
            | Adapter::RustCriterionText
            | Adapter::RustIai
            | Adapter::RustGungraun
            | Adapter::RustGungraunStdout
            | Adapter::RustGungraunJson
            | Adapter::RustDivan
            | Adapter::Cpp
            | Adapter::CppGoogle
            | Adapter::CppCatch2
            | Adapter::CppCatch2Xml
            | Adapter::CppCatch2Text
            | Adapter::CppNanobench
            | Adapter::CppNanobenchJson
            | Adapter::CppNanobenchText
            | Adapter::Go
            | Adapter::GoBench
            | Adapter::GoBenchJson
            | Adapter::GoBenchText
            | Adapter::Java
            | Adapter::JavaJmh
            | Adapter::CSharp
            | Adapter::CSharpDotNet
            | Adapter::Js
            | Adapter::JsBenchmark
            | Adapter::JsTime
            | Adapter::JsVitest
            | Adapter::JsVitestV1
            | Adapter::JsVitestV5
            | Adapter::JsDeno
            | Adapter::JsMitata
            | Adapter::JsTinybench
            | Adapter::JsReassure
            | Adapter::Python
            | Adapter::PythonAsv
            | Adapter::PythonAsvJson
            | Adapter::PythonAsvText
            | Adapter::PythonPytest
            | Adapter::PythonPyperf
            | Adapter::Ruby
            | Adapter::RubyBenchmark
            | Adapter::RubyBenchmarkIps
            | Adapter::Shell
            | Adapter::ShellHyperfine
            | Adapter::ShellHyperfineV1
            | Adapter::ShellHyperfineV2
            | Adapter::Dart
            | Adapter::DartBenchmarkHarness
            | Adapter::HttpK6
            | Adapter::HttpK6Json
            | Adapter::HttpK6JsonSummary
            | Adapter::HttpWrk
            | Adapter::HttpOha
            | Adapter::HttpOhaJson
            | Adapter::HttpOhaText
            | Adapter::HttpVegeta
            | Adapter::HttpVegetaJson
            | Adapter::HttpVegetaText
            | Adapter::HttpAutocannon
            | Adapter::HttpFortio
            | Adapter::HttpBombardier
            | Adapter::HttpLocust
            | Adapter::HttpLocustCsv
            | Adapter::HttpLocustJson
            | Adapter::HttpJmeter
            | Adapter::HttpArtillery
            | Adapter::HttpGatling
            | Adapter::HttpHey
            | Adapter::GrpcGhz
            | Adapter::GrpcGhzJson
            | Adapter::GrpcGhzText
            | Adapter::StorageFio
            | Adapter::StorageFioJson
            | Adapter::StorageFioText
            | Adapter::NetworkIperf3
            | Adapter::SwiftBenchmark
            | Adapter::SwiftBenchmarkInflux
            | Adapter::SwiftBenchmarkText
            | Adapter::KotlinKotlinx
            | Adapter::PhpPhpbench
            | Adapter::HaskellCriterion
            | Adapter::WebLighthouse
            | Adapter::ShellTime
            | Adapter::ShellTimeGnu
            | Adapter::ShellTimePosix => true,
        }
    }

    #[test]
    fn listed_from_is_every_adapter_that_normalizes_alike() {
        assert!(ADAPTERS.into_iter().all(listed_in_adapters));
        for adapter in ADAPTERS {
            let mut listed: Vec<i32> = adapter
                .listed_from()
                .into_iter()
                .map(|from| from as i32)
                .collect();
            listed.sort_unstable();
            let mut alike: Vec<i32> = ADAPTERS
                .into_iter()
                .filter(|from| from.normalize() as i32 == adapter.normalize() as i32)
                .map(|from| from as i32)
                .collect();
            alike.sort_unstable();
            assert_eq!(listed, alike, "{adapter}");
        }
    }
}
