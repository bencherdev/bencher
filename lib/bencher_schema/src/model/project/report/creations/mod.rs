#[cfg(feature = "plus")]
use dropshot::HttpError;

use crate::model::project::ProjectId;
#[cfg(feature = "plus")]
use crate::{
    context::ApiContext,
    model::project::{benchmark::InsertBenchmark, measure::InsertMeasure, variant::InsertVariant},
};

#[cfg(feature = "plus")]
mod limits;

#[cfg(feature = "plus")]
use limits::Creations;

/// What one report creates in its project for its thresholds and its results: benchmarks, variants,
/// and measures, each held to the project's daily limit.
///
/// The project's are counted when the report creates its first, and not for each one: a count
/// reads all that the project created in the rate limit window.
pub struct ReportCreations {
    project_id: ProjectId,
    #[cfg(feature = "plus")]
    benchmarks: Creations,
    #[cfg(feature = "plus")]
    variants: Creations,
    #[cfg(feature = "plus")]
    measures: Creations,
}

impl ReportCreations {
    pub fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            #[cfg(feature = "plus")]
            benchmarks: Creations::default(),
            #[cfg(feature = "plus")]
            variants: Creations::default(),
            #[cfg(feature = "plus")]
            measures: Creations::default(),
        }
    }

    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }

    /// Take one benchmark, with the empty variant it is born with, or refuse it at the limit.
    #[cfg(feature = "plus")]
    pub async fn benchmark(&mut self, context: &ApiContext) -> Result<(), HttpError> {
        let project_id = self.project_id;
        self.benchmarks
            .create(&context.rate_limiting, async || {
                InsertBenchmark::creation_usage(context, project_id).await
            })
            .await?;
        self.variants.add();
        Ok(())
    }

    /// Take one variant, or refuse it at the limit.
    #[cfg(feature = "plus")]
    pub async fn variant(&mut self, context: &ApiContext) -> Result<(), HttpError> {
        let project_id = self.project_id;
        self.variants
            .create(&context.rate_limiting, async || {
                InsertVariant::creation_usage(context, project_id).await
            })
            .await
    }

    /// Take one measure, or refuse it at the limit.
    #[cfg(feature = "plus")]
    pub async fn measure(&mut self, context: &ApiContext) -> Result<(), HttpError> {
        let project_id = self.project_id;
        self.measures
            .create(&context.rate_limiting, async || {
                InsertMeasure::creation_usage(context, project_id).await
            })
            .await
    }
}
