#![expect(clippy::absolute_paths, reason = "error variants wrap external types")]

#[derive(thiserror::Error, Debug)]
pub enum CliError {
    #[error("{0}")]
    Backend(#[from] crate::bencher::BackendError),
    #[error("{0}")]
    Run(#[from] crate::bencher::sub::RunError),
    #[error("{0}")]
    Archive(#[from] crate::bencher::sub::ArchiveError),
    #[cfg(feature = "plus")]
    #[error("{0}")]
    Artifact(#[from] crate::bencher::sub::ArtifactError),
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
    #[cfg(feature = "plus")]
    #[error("{0}")]
    Init(#[from] crate::bencher::sub::InitError),
    #[error("{0}")]
    Arguments(#[from] clap::Error),
}

impl CliError {
    /// The error as the CLI prints it. It can quote a server, whose text has nothing in it that a
    /// terminal acts on. The output of the user's own benchmark stays as it is, with its colors.
    pub fn message(&self) -> String {
        let message = self.to_string();
        if let Self::Run(err) = self
            && err.has_benchmark_output()
        {
            message
        } else {
            bencher_client::printable(&message)
        }
    }

    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::Backend(err) => err.code(),
            Self::Run(err) => err.code(),
            Self::Archive(err) => err.code(),
            #[cfg(feature = "plus")]
            Self::Artifact(err) => err.code(),
            Self::Plot(err) => err.code(),
            Self::Threshold(err) => err.code(),
            Self::Thresholds(err) => err.code(),
            Self::BmfVersion(err) => err.code(),
            Self::Mock(err) => err.code(),
            Self::Noise(err) => crate::code::noise_code(err),
            Self::Docker(err) => err.code(),
            #[cfg(feature = "plus")]
            Self::Auth(err) => err.code(),
            #[cfg(feature = "plus")]
            Self::Init(err) => err.code(),
            Self::Arguments(..) => CliCode::Cli(CliErrorCode::ArgumentsInvalid),
        }
    }
}
