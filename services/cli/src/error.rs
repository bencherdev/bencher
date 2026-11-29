#![expect(clippy::absolute_paths, reason = "error variants wrap external types")]

#[derive(thiserror::Error, Debug)]
pub enum CliError {
    #[error("{0}")]
    Backend(#[from] crate::bencher::BackendError),
    #[error("{0}")]
    Run(#[from] crate::bencher::sub::RunError),
    #[error("{0}")]
    Archive(#[from] crate::bencher::sub::ArchiveError),
    #[error("{0}")]
    Plot(#[from] crate::bencher::sub::PlotError),
    #[error("{0}")]
    Threshold(#[from] crate::bencher::sub::ThresholdError),
    #[error("{0}")]
    Thresholds(#[from] crate::bencher::sub::ThresholdsError),
    #[error("{0}")]
    BmfVersion(#[from] crate::bencher::sub::BmfVersionError),
    #[error("{0}")]
    Mock(#[from] crate::bencher::sub::MockError),
    #[error("{0}")]
    Noise(#[from] crate::bencher::sub::NoiseError),
    #[error("{0}")]
    Docker(#[from] crate::bencher::sub::DockerError),
    #[cfg(feature = "plus")]
    #[error("{0}")]
    Auth(#[from] crate::auth::AuthError),
}
