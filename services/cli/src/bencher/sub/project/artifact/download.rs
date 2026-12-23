use bencher_json::{ArtifactUuid, JsonArtifact, JsonReport, ProjectResourceId, ReportUuid};
use camino::Utf8PathBuf;

use super::{ArtifactError, target::Target};
use crate::{
    CliError,
    bencher::{backend::PubBackend, sub::SubCmd},
    parser::project::artifact::CliArtifactDownload,
};

#[derive(Debug)]
pub struct Download {
    pub project: ProjectResourceId,
    pub report: ReportUuid,
    pub artifact: ArtifactUuid,
    pub output: Option<Utf8PathBuf>,
    pub backend: PubBackend,
}

impl TryFrom<CliArtifactDownload> for Download {
    type Error = CliError;

    fn try_from(download: CliArtifactDownload) -> Result<Self, Self::Error> {
        let CliArtifactDownload {
            project,
            report,
            artifact,
            output,
            backend,
        } = download;
        Ok(Self {
            project,
            report,
            artifact,
            output,
            backend: backend.try_into()?,
        })
    }
}

impl SubCmd for Download {
    async fn exec(&self) -> Result<(), CliError> {
        let artifact = self.stated().await?;
        let target = Target::new(self.output.as_deref(), &artifact.path)?;
        let stream = self
            .backend
            .send_stream(|client| async move {
                client
                    .proj_artifact_get()
                    .project(self.project.clone())
                    .report(self.report)
                    .artifact(self.artifact)
                    .send()
                    .await
            })
            .await?;
        target.write(stream, &artifact).await?;
        Ok(())
    }
}

impl Download {
    /// The artifact as its report states it.
    async fn stated(&self) -> Result<JsonArtifact, CliError> {
        let report: JsonReport = self
            .backend
            .clone()
            .log(false)
            .log_attempts(true)
            .send_with(|client| async move {
                client
                    .proj_report_get()
                    .project(self.project.clone())
                    .report(self.report)
                    .send()
                    .await
            })
            .await?;
        let artifact = report
            .artifacts
            .ok_or(ArtifactError::OldServer)?
            .into_iter()
            .find(|artifact| artifact.uuid == self.artifact)
            .ok_or(ArtifactError::NotFound {
                artifact: self.artifact,
                report: self.report,
            })?;
        Ok(artifact)
    }
}
