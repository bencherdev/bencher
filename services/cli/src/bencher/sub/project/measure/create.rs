use bencher_client::types::JsonNewMeasure;
use bencher_json::{MeasureBetter, MeasureSlug, ProjectResourceId, ResourceName, Scale};

use crate::{
    CliError,
    bencher::{backend::AuthBackend, sub::SubCmd},
    parser::project::measure::CliMeasureCreate,
};

#[derive(Debug, Clone)]
pub struct Create {
    pub project: ProjectResourceId,
    pub name: ResourceName,
    pub slug: Option<MeasureSlug>,
    pub units: ResourceName,
    pub better: Option<MeasureBetter>,
    pub scale: Option<Scale>,
    pub backend: AuthBackend,
}

impl TryFrom<CliMeasureCreate> for Create {
    type Error = CliError;

    fn try_from(create: CliMeasureCreate) -> Result<Self, Self::Error> {
        let CliMeasureCreate {
            project,
            name,
            slug,
            units,
            better,
            scale,
            backend,
        } = create;
        Ok(Self {
            project,
            name,
            slug,
            units,
            better,
            scale,
            backend: backend.try_into()?,
        })
    }
}

impl From<Create> for JsonNewMeasure {
    fn from(create: Create) -> Self {
        let Create {
            name,
            slug,
            units,
            better,
            scale,
            ..
        } = create;
        Self {
            name: name.into(),
            slug: slug.map(Into::into),
            units: units.into(),
            better: better.map(Into::into),
            scale: scale.map(Into::into),
        }
    }
}

impl SubCmd for Create {
    async fn exec(&self) -> Result<(), CliError> {
        let _json = self
            .backend
            .send(|client| async move {
                client
                    .proj_measure_post()
                    .project(self.project.clone())
                    .body(self.clone())
                    .send()
                    .await
            })
            .await?;
        Ok(())
    }
}
