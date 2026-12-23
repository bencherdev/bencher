use crate::{CliError, bencher::sub::SubCmd, parser::project::threshold::CliThreshold};

mod create;
mod delete;
mod list;
pub mod model;
mod update;
mod view;

#[derive(Debug)]
pub enum Threshold {
    List(list::List),
    Create(create::Create),
    View(view::View),
    Update(update::Update),
    Delete(delete::Delete),
}

#[derive(Debug, thiserror::Error)]
pub enum ThresholdError {
    #[error("Invalid threshold model: {0}")]
    BadModel(bencher_json::ValidError),
    #[error("Failed to send the threshold parameters: {0}")]
    BadParameters(serde_json::Error),
    #[error(
        "Invalid threshold model: the {0} test checks a line, so set it with `--changepoint-test`, not `--test`"
    )]
    LineTest(bencher_json::ModelTest),
    #[error(
        "A threshold needs a model, a changepoint model, or both: set `--test`, `--changepoint-test`, or both."
    )]
    NoModel,
}

impl ThresholdError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::{CliErrorCode, ErrorCode};

        use crate::code::CliCode;
        match self {
            Self::BadModel(..) | Self::LineTest(..) | Self::NoModel => {
                CliCode::Cli(CliErrorCode::Api(ErrorCode::ThresholdModelInvalid))
            },
            Self::BadParameters(..) => CliCode::Cli(CliErrorCode::ParametersInvalid),
        }
    }
}

impl TryFrom<CliThreshold> for Threshold {
    type Error = CliError;

    fn try_from(threshold: CliThreshold) -> Result<Self, Self::Error> {
        Ok(match threshold {
            CliThreshold::List(list) => Self::List(list.try_into()?),
            CliThreshold::Create(create) => Self::Create(create.try_into()?),
            CliThreshold::View(view) => Self::View(view.try_into()?),
            CliThreshold::Update(update) => Self::Update(update.try_into()?),
            CliThreshold::Delete(delete) => Self::Delete(delete.try_into()?),
        })
    }
}

impl SubCmd for Threshold {
    async fn exec(&self) -> Result<(), CliError> {
        match self {
            Self::List(list) => list.exec().await,
            Self::Create(create) => create.exec().await,
            Self::View(view) => view.exec().await,
            Self::Update(update) => update.exec().await,
            Self::Delete(delete) => delete.exec().await,
        }
    }
}
