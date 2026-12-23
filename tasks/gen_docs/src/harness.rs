//! The benchmark harnesses as JSON, for their reference docs.

use bencher_adapter::harness::{HARNESSES, Harness, MeasuresFrom, TOOL_OUTPUT};
use bencher_json::{
    BmfVersion,
    project::measure::{MeasureBetter, built_in},
};
use serde::Serialize;

/// Where the harnesses are checked in, from the workspace root.
pub const HARNESSES_JSON_PATH: &str = "lib/bencher_adapter/harnesses.json";

#[derive(Debug, Serialize)]
pub struct JsonHarness {
    pub name: &'static str,
    pub adapter: String,
    pub formats: Vec<String>,
    /// The adapter prefix of the harness's family.
    pub family: &'static str,
    pub family_name: &'static str,
    pub language: Option<&'static str>,
    pub flag: Option<&'static str>,
    /// The BMF versions the adapter reads results at.
    pub bmf_versions: &'static [BmfVersion],
    /// The sample output, from the workspace root.
    pub sample: String,
    /// Whether the results name their own measures, so the harness has no measures of its own.
    pub user_defined_measures: bool,
    /// Each built-in measure the adapter reads from any of the harness's outputs.
    pub measures: Vec<JsonHarnessMeasure>,
    pub threshold: JsonHarnessThreshold,
}

#[derive(Debug, Serialize)]
pub struct JsonHarnessMeasure {
    pub slug: String,
    pub name: Option<String>,
    pub units: Option<String>,
    pub better: Option<MeasureBetter>,
    pub metrics: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct JsonHarnessThreshold {
    pub measure: &'static str,
    pub metric: &'static str,
}

/// Every harness, with each measure and metric its sample output writes at BMF version 1.
/// `root` is the workspace root.
pub fn harnesses_reference(root: &str) -> anyhow::Result<Vec<JsonHarness>> {
    HARNESSES
        .iter()
        .map(|harness| json_harness(root, harness))
        .collect()
}

/// The checked-in form of [`harnesses_reference`].
pub fn harnesses_json(root: &str) -> anyhow::Result<String> {
    Ok(crate::pretty(&harnesses_reference(root)?)?)
}

fn json_harness(root: &str, harness: &Harness) -> anyhow::Result<JsonHarness> {
    let sample = format!("{TOOL_OUTPUT}/{}", harness.sample);
    let outputs = match harness.measures {
        MeasuresFrom::Outputs => outputs(&format!("{root}/{sample}"))?,
        MeasuresFrom::Sample => vec![std::fs::read_to_string(format!("{root}/{sample}"))?],
        MeasuresFrom::UserDefined => Vec::new(),
    };
    let measures = harness
        .built_in_measures(outputs.iter().map(String::as_str))
        .into_iter()
        .map(|(slug, metrics)| {
            let built_in = built_in::from_measure(&slug);
            JsonHarnessMeasure {
                name: built_in.as_ref().map(|measure| measure.name.to_string()),
                units: built_in.as_ref().map(|measure| measure.units.to_string()),
                better: built_in.and_then(|measure| measure.better),
                metrics: metrics.into_iter().collect(),
                slug,
            }
        })
        .collect();
    Ok(JsonHarness {
        name: harness.name,
        adapter: harness.adapter.to_string(),
        formats: harness.formats.iter().map(ToString::to_string).collect(),
        family: harness.family.slug(),
        family_name: harness.family.name(),
        language: harness.family.language(),
        flag: harness.flag,
        bmf_versions: harness.bmf_versions(),
        sample,
        user_defined_measures: harness.measures == MeasuresFrom::UserDefined,
        measures,
        threshold: JsonHarnessThreshold {
            measure: harness.threshold.measure,
            metric: harness.threshold.metric,
        },
    })
}

/// Every output in the directory of the sample at `sample`, in name order.
fn outputs(sample: &str) -> anyhow::Result<Vec<String>> {
    let dir = std::path::Path::new(sample)
        .parent()
        .ok_or_else(|| anyhow::anyhow!("{sample} has no directory"))?;
    let mut paths = std::fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    paths
        .iter()
        .filter(|path| path.is_file())
        // A fixture of output that is not UTF-8 reads as the CLI reads it, lossily.
        .map(|path| Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use bencher_json::{BmfVersion, project::measure::MeasureBetter};

    use super::{HARNESSES_JSON_PATH, harnesses_json, harnesses_reference};

    const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

    // Kills a stale checked-in file: a new harness, sample, or first threshold lands with its JSON.
    #[test]
    fn harnesses_json_is_current() {
        let checked_in =
            std::fs::read_to_string(format!("{ROOT}/{HARNESSES_JSON_PATH}")).unwrap_or_default();
        assert!(
            checked_in == harnesses_json(ROOT).unwrap(),
            "{HARNESSES_JSON_PATH} is stale: run `cargo gen-docs harnesses`"
        );
    }

    // Kills a harness that loses its formats, its family, its flag, its sample, or the better
    // direction, units, and metrics of a measure.
    #[test]
    fn harnesses_reference_carries_each_harness() {
        let harnesses = harnesses_reference(ROOT).unwrap();
        let criterion = harnesses
            .iter()
            .find(|harness| harness.adapter == "rust_criterion")
            .unwrap();
        assert_eq!(criterion.name, "Criterion");
        assert_eq!(
            criterion.formats,
            ["rust_criterion_json", "rust_criterion_text"]
        );
        assert_eq!((criterion.family, criterion.family_name), ("rust", "Rust"));
        assert_eq!(criterion.language, Some("Rust"));
        assert_eq!(criterion.bmf_versions, [BmfVersion::V0, BmfVersion::V1]);
        assert!(
            criterion
                .sample
                .starts_with("lib/bencher_adapter/tool_output/rust/criterion/")
        );
        let latency = criterion
            .measures
            .iter()
            .find(|measure| measure.slug == "latency")
            .unwrap();
        assert_eq!(latency.better, Some(MeasureBetter::Lower));
        assert_eq!(latency.units.as_deref(), Some("nanoseconds (ns)"));
        assert!(
            latency
                .metrics
                .contains(&criterion.threshold.metric.to_owned())
        );

        let k6 = harnesses
            .iter()
            .find(|harness| harness.adapter == "http_k6")
            .unwrap();
        assert_eq!(
            (k6.family, k6.family_name, k6.language),
            ("http", "HTTP", None)
        );
        assert_eq!(k6.bmf_versions, [BmfVersion::V1]);
        let throughput = k6
            .measures
            .iter()
            .find(|measure| measure.slug == "throughput")
            .unwrap();
        assert_eq!(throughput.better, Some(MeasureBetter::Higher));

        // The measures come from every output of a harness, not its sample alone.
        for (adapter, measure) in [
            ("java_jmh", "latency"),
            ("c_sharp_dot_net", "allocated"),
            ("rust_criterion", "throughput"),
            ("shell_time", "peak-memory"),
            ("network_iperf3", "packet-loss"),
            ("storage_fio", "submission-latency"),
        ] {
            let harness = harnesses
                .iter()
                .find(|harness| harness.adapter == adapter)
                .unwrap();
            assert!(
                harness.measures.iter().any(|m| m.slug == measure),
                "{adapter} has no {measure}"
            );
        }
        assert_eq!(k6.language, None);
        let json = harnesses
            .iter()
            .find(|harness| harness.adapter == "json" && harness.flag.is_none())
            .unwrap();
        assert!(json.user_defined_measures && json.measures.is_empty());
        let hyperfine = harnesses
            .iter()
            .find(|harness| harness.adapter == "shell_hyperfine")
            .unwrap();
        assert_eq!(hyperfine.language, None);

        let build_time = harnesses
            .iter()
            .find(|harness| harness.flag == Some("--build-time"))
            .unwrap();
        assert_eq!(
            (build_time.adapter.as_str(), build_time.family),
            ("json", "custom")
        );
        assert_eq!(build_time.threshold.measure, "build-time");
    }
}
