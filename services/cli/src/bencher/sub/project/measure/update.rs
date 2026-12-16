use bencher_client::types::{JsonMeasurePatch, JsonMeasurePatchNull, JsonUpdateMeasure};
use bencher_json::{
    MeasureBetter, MeasureResourceId, MeasureSlug, ProjectResourceId, ResourceName,
};

use crate::{
    CliError,
    bencher::{backend::AuthBackend, sub::SubCmd},
    parser::project::measure::CliMeasureUpdate,
};

#[derive(Debug, Clone)]
#[expect(
    clippy::option_option,
    reason = "None = not specified, Some(None) = explicitly unset"
)]
pub struct Update {
    pub project: ProjectResourceId,
    pub measure: MeasureResourceId,
    pub name: Option<ResourceName>,
    pub slug: Option<MeasureSlug>,
    pub units: Option<ResourceName>,
    pub better: Option<Option<MeasureBetter>>,
    pub archived: Option<bool>,
    pub backend: AuthBackend,
}

impl TryFrom<CliMeasureUpdate> for Update {
    type Error = CliError;

    fn try_from(create: CliMeasureUpdate) -> Result<Self, Self::Error> {
        let CliMeasureUpdate {
            project,
            measure,
            name,
            slug,
            units,
            better,
            archived,
            backend,
        } = create;
        Ok(Self {
            project,
            measure,
            name,
            slug,
            units,
            better: better.map(Into::into),
            archived: archived.into(),
            backend: backend.try_into()?,
        })
    }
}

impl From<Update> for JsonUpdateMeasure {
    fn from(update: Update) -> Self {
        let Update {
            name,
            slug,
            units,
            better,
            archived,
            ..
        } = update;
        let name = name.map(Into::into);
        let slug = slug.map(Into::into);
        let units = units.map(Into::into);
        if let Some(None) = better {
            Self {
                subtype_0: None,
                subtype_1: Some(JsonMeasurePatchNull {
                    name,
                    slug,
                    units,
                    better: (),
                    archived,
                }),
            }
        } else {
            Self {
                subtype_0: Some(JsonMeasurePatch {
                    name,
                    slug,
                    units,
                    better: better.flatten().map(Into::into),
                    archived,
                }),
                subtype_1: None,
            }
        }
    }
}

impl SubCmd for Update {
    async fn exec(&self) -> Result<(), CliError> {
        let _json = self
            .backend
            .send(|client| async move {
                client
                    .proj_measure_patch()
                    .project(self.project.clone())
                    .measure(self.measure.clone())
                    .body(self.clone())
                    .send()
                    .await
            })
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bencher_client::types::{JsonNewMeasure, JsonUpdateMeasure};
    use clap::Parser as _;

    use super::Update;
    use crate::{
        bencher::sub::project::measure::create::Create,
        parser::project::measure::{CliMeasureCreate, CliMeasureUpdate},
    };

    const KEY: &str = "--key=bencher_run_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";

    /// Kills: a `--better` the update drops, an underscore sent as no change rather than as a
    /// clear, and an update without the flag that clears the direction.
    #[test]
    fn measure_update_sets_clears_or_keeps_the_direction() {
        assert_eq!(update(&[]).get("better"), None);
        assert_eq!(update(&["--better", "lower"])["better"], "lower");
        assert_eq!(update(&["--better", "higher"])["better"], "higher");
        let cleared = update(&["--name", "Speed", "--better", "_"]);
        assert_eq!(cleared["name"], "Speed");
        assert_eq!(cleared.get("better"), Some(&serde_json::Value::Null));
        CliMeasureUpdate::try_parse_from(["update", "p", "m", KEY, "--better", "up"]).unwrap_err();
    }

    /// Kills: a `--better` the create drops, a create without it that sends a direction, and an
    /// underscore that a create, with nothing to clear, takes.
    #[test]
    fn measure_create_sends_the_direction_only_when_given() {
        assert_eq!(create(&[]).get("better"), None);
        assert_eq!(create(&["--better", "higher"])["better"], "higher");
        CliMeasureCreate::try_parse_from([
            "create", "p", "--name", "n", "--units", "u", KEY, "--better", "_",
        ])
        .unwrap_err();
    }

    fn update(flags: &[&str]) -> serde_json::Value {
        let cli = CliMeasureUpdate::try_parse_from(
            ["update", "my-project", "latency", KEY].iter().chain(flags),
        )
        .unwrap();
        serde_json::to_value(JsonUpdateMeasure::from(Update::try_from(cli).unwrap())).unwrap()
    }

    fn create(flags: &[&str]) -> serde_json::Value {
        let cli = CliMeasureCreate::try_parse_from(
            [
                "create",
                "my-project",
                "--name",
                "Speed",
                "--units",
                "ops/s",
                KEY,
            ]
            .iter()
            .chain(flags),
        )
        .unwrap();
        serde_json::to_value(JsonNewMeasure::from(Create::try_from(cli).unwrap())).unwrap()
    }
}
