#![cfg(feature = "plus")]

use bencher_json::{ArtifactUuid, ProjectResourceId, ReportUuid};
use camino::Utf8PathBuf;
use clap::{Parser, Subcommand};

use crate::parser::CliBackend;

#[derive(Subcommand, Debug)]
pub enum CliArtifact {
    /// Download an artifact
    Download(CliArtifactDownload),
}

#[derive(Parser, Debug)]
pub struct CliArtifactDownload {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Report UUID
    pub report: ReportUuid,

    /// Artifact UUID
    pub artifact: ArtifactUuid,

    /// File to write, which replaces an existing file, or `-` for stdout (default: a new file in the current directory with the artifact's file name, unless it starts with a dot)
    #[clap(long, value_name = "PATH")]
    pub output: Option<Utf8PathBuf>,

    #[clap(flatten)]
    pub backend: CliBackend,
}
