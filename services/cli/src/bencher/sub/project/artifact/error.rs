use bencher_json::{ArtifactDigest, ArtifactPath, ArtifactUuid, ReportUuid, ValidError};
use camino::Utf8PathBuf;

#[derive(thiserror::Error, Debug)]
pub enum ArtifactError {
    #[error(
        "The Bencher API server is older than artifacts. Artifacts need a server of version 0.6.21 or later."
    )]
    OldServer,
    #[error("Artifact ({artifact}) of report ({report}) was not found.")]
    NotFound {
        artifact: ArtifactUuid,
        report: ReportUuid,
    },

    #[error(
        "The artifact's path (`{0}`) does not end in a plain file name, or the name starts with a dot. Name the file to write with `--output`."
    )]
    FileName(ArtifactPath),
    #[error(
        "`{0}` already exists. Name the file to write with `--output`, which replaces an existing file."
    )]
    Exists(Utf8PathBuf),
    #[error("Failed to check for `{path}`: {err}. Name the file to write with `--output`.")]
    Check {
        path: Utf8PathBuf,
        err: std::io::Error,
    },
    #[error("`--output` must name a file, but it is `{0}`. Use `-` to write to stdout.")]
    NotFile(Utf8PathBuf),
    #[error("Failed to follow the link `{path}`: {err}")]
    Link {
        path: Utf8PathBuf,
        err: std::io::Error,
    },

    #[error("Failed to create a temporary file in `{dir}`: {err}")]
    Create {
        dir: Utf8PathBuf,
        err: std::io::Error,
    },
    #[error("The download stopped before the end of the artifact: {0}")]
    Cut(reqwest::Error),
    #[error("Failed to write the artifact: {0}")]
    Write(std::io::Error),
    #[error("Failed to move the downloaded artifact to `{path}`: {err}")]
    Rename {
        path: Utf8PathBuf,
        err: std::io::Error,
    },

    #[error("The download is more than the {0} bytes that the report states.")]
    Longer(u64),
    #[error("The download is {received} bytes, but the report states {stated} bytes.")]
    Shorter { stated: u64, received: u64 },
    #[error("Failed to parse the digest of the download: {0}")]
    ParseDigest(ValidError),
    #[error("The digest of the download is {received}, but the report states {stated}.")]
    Digest {
        stated: ArtifactDigest,
        received: ArtifactDigest,
    },
}

impl ArtifactError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::{BencherResource, CliErrorCode, ErrorCode};

        use crate::code::CliCode;
        match self {
            Self::OldServer => CliCode::Cli(CliErrorCode::ArtifactsNeedNewerServer),
            Self::NotFound { .. } => CliCode::Cli(CliErrorCode::Api(ErrorCode::NotFound(
                BencherResource::Artifact,
            ))),
            Self::FileName(..) | Self::Exists(..) | Self::Check { .. } => {
                CliCode::Cli(CliErrorCode::ArtifactOutputNeeded)
            },
            Self::NotFile(..)
            | Self::Link { .. }
            | Self::Create { .. }
            | Self::Write(..)
            | Self::Rename { .. } => CliCode::Cli(CliErrorCode::ArtifactNotWritten),
            Self::Cut(..) => CliCode::Cli(CliErrorCode::ArtifactDownloadCut),
            Self::Longer(..) | Self::Shorter { .. } | Self::Digest { .. } => {
                CliCode::Cli(CliErrorCode::ArtifactMismatch)
            },
            Self::ParseDigest(..) => CliCode::Cli(CliErrorCode::CliInternalError),
        }
    }
}
