use bencher_json::BmfVersion;
use clap::{Parser, ValueEnum};

#[derive(Parser, Debug)]
pub struct CliNoise {
    /// Total measurement duration in seconds
    #[clap(long, default_value_t = 30)]
    pub duration: u64,

    /// Output format
    #[clap(long, default_value = "human")]
    pub format: CliNoiseFormat,

    /// BMF version of the `json` output format
    ///
    /// A project at BMF version 0 needs `--bmf-version 0`.
    ///
    /// At BMF version 1, `bencher::noise::compute_jitter`, `bencher::noise::cache_jitter`, and `bencher::noise::io_jitter` each have 2 measures.
    /// Their own measure, `compute-jitter`, `cache-jitter`, or `io-jitter`, has the metric `cov`, the coefficient of variation as a percentage.
    ///
    /// The measure `latency` has the metrics `mean`, `std_dev`, and `p99`, in nanoseconds.
    ///
    /// `bencher::noise::cpu_steal`, if the platform reports it, has the measure `cpu-steal`, and `bencher::noise::composite` has the measure `noise-score`, each with the metric `value`.
    ///
    /// At BMF version 0, each measure has only a `value`, which is the coefficient of variation for a jitter measure, and there is no `latency`.
    /// So a project that moves to BMF version 1 starts a new history for each jitter measure.
    #[clap(long, default_value_t = BmfVersion::V1)]
    pub bmf_version: BmfVersion,

    /// Suppress progress output, only print final result
    #[clap(long)]
    pub quiet: bool,
}

/// Output format for the noise report
#[derive(ValueEnum, Debug, Clone, Copy)]
#[clap(rename_all = "snake_case")]
pub enum CliNoiseFormat {
    /// Human-readable terminal output, with a bar for each measurement and advice
    Human,
    /// Bencher Metric Format (BMF) JSON output, to pipe to `bencher run`
    Json,
}
