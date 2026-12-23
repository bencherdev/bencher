use bencher_client::types::{JsonNewThreshold, ParameterFilterInput};
use bencher_json::{BranchNameId, MeasureNameId, MetricName, ProjectResourceId, TestbedNameId};

use super::{
    ThresholdError,
    model::{self, Model, changepoint_model},
};
use crate::{
    CliError,
    bencher::{
        backend::AuthBackend,
        sub::{SubCmd, project::parameter_filter},
    },
    parser::project::threshold::CliThresholdCreate,
};

#[derive(Debug, Clone)]
pub struct Create {
    pub project: ProjectResourceId,
    pub branch: BranchNameId,
    pub testbed: TestbedNameId,
    pub measure: MeasureNameId,
    pub metric: Option<MetricName>,
    pub parameters: Option<ParameterFilterInput>,
    pub model: Option<Model>,
    pub changepoint_model: Option<Model>,
    pub backend: AuthBackend,
}

impl TryFrom<CliThresholdCreate> for Create {
    type Error = CliError;

    fn try_from(create: CliThresholdCreate) -> Result<Self, Self::Error> {
        let CliThresholdCreate {
            project,
            branch,
            testbed,
            measure,
            metric,
            parameters,
            model: cli_model,
            changepoint_model: cli_changepoint_model,
            backend,
        } = create;
        let parameters = parameters
            .map(|set| parameter_filter(vec![set]))
            .transpose()
            .map_err(ThresholdError::BadParameters)?;
        let model = model::model(&cli_model)?;
        let changepoint_model = changepoint_model(&cli_changepoint_model)?;
        if model.is_none() && changepoint_model.is_none() {
            return Err(ThresholdError::NoModel.into());
        }
        Ok(Self {
            project,
            branch,
            testbed,
            measure,
            metric,
            parameters,
            model,
            changepoint_model,
            backend: backend.try_into()?,
        })
    }
}

impl From<Create> for JsonNewThreshold {
    fn from(create: Create) -> Self {
        let Create {
            branch,
            testbed,
            changepoint_model,
            measure,
            metric,
            parameters,
            model,
            ..
        } = create;
        let threshold = Self {
            branch: branch.into(),
            testbed: testbed.into(),
            parameters,
            measure: measure.into(),
            metric: metric.map(Into::into),
            test: None,
            min_sample_size: None,
            max_sample_size: None,
            window: None,
            lower_boundary: None,
            upper_boundary: None,
            significance: None,
            confirmations: None,
            changepoint_model: changepoint_model.map(Into::into),
        };
        let Some(Model {
            test,
            min_sample_size,
            max_sample_size,
            window,
            lower_boundary,
            upper_boundary,
            significance,
            confirmations,
        }) = model
        else {
            return threshold;
        };
        Self {
            test: Some(test),
            min_sample_size,
            max_sample_size,
            window,
            lower_boundary,
            upper_boundary,
            significance,
            confirmations,
            ..threshold
        }
    }
}

impl SubCmd for Create {
    async fn exec(&self) -> Result<(), CliError> {
        let _json = self
            .backend
            .send(|client| async move {
                client
                    .proj_threshold_post()
                    .project(self.project.clone())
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
    use bencher_client::types::JsonNewThreshold;
    use clap::Parser as _;
    use serde_json::json;

    use super::Create;
    use crate::{CliError, parser::project::threshold::CliThresholdCreate};

    const JWT: &str = "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJhdWQiOiJhdXRoIiwiZXhwIjoxNjY5Mjk5NjExLCJpYXQiOjE2NjkyOTc4MTEsImlzcyI6ImJlbmNoZXIuZGV2Iiwic3ViIjoiYUBhLmNvIiwib3JnIjpudWxsfQ.jJmb_nCVJYLD5InaIxsQfS7x87fUsnCYpQK9SrWrKTc";
    const THRESHOLD: [&str; 7] = [
        "project",
        "--branch",
        "main",
        "--testbed",
        "localhost",
        "--measure",
        "latency",
    ];
    const CHANGEPOINT: [&str; 8] = [
        "--changepoint-test",
        "changepoint",
        "--changepoint-max-sample-size",
        "50",
        "--changepoint-upper-boundary",
        "0.05",
        "--changepoint-significance",
        "0.001",
    ];

    /// Kills: a `--metric` or `--parameters` the conversion drops, which sends the bare `value`
    /// threshold of every variant, and parameters sent as a bare set instead of a filter of one.
    #[test]
    fn threshold_create_sends_its_metric_and_parameters() {
        let body = body(&[
            "--test",
            "t_test",
            "--upper-boundary",
            "0.99",
            "--metric",
            "p99",
            "--parameters",
            r#"{"size": 64, "mode": "fast"}"#,
        ])
        .unwrap();
        assert_eq!(body["metric"], json!("p99"));
        assert_eq!(
            body["parameters"],
            json!([{ "mode": "fast", "size": 64.0 }])
        );
    }

    // The changepoint flags fill the nested changepoint model beside the flat model.
    #[test]
    fn the_changepoint_flags_fill_the_changepoint_model() {
        let sent = body(
            &[
                &["--test", "t_test", "--upper-boundary", "0.99"],
                CHANGEPOINT.as_slice(),
            ]
            .concat(),
        )
        .unwrap();
        assert_eq!(
            sent,
            json!({
                "branch": "main",
                "testbed": "localhost",
                "measure": "latency",
                "test": "t_test",
                "upper_boundary": 0.99,
                "changepoint_model": {
                    "test": "changepoint",
                    "max_sample_size": 50,
                    "upper_boundary": 0.05,
                    "significance": 0.001,
                },
            })
        );
        let sent = body(&["--test", "t_test", "--upper-boundary", "0.99"]).unwrap();
        assert_eq!(sent.get("changepoint_model"), None);
    }

    // `--changepoint-confirmations` sets the count of confirming scans, and one out of its range is
    // refused as the flag is read.
    #[test]
    fn the_changepoint_confirmations_flag_sets_the_count() {
        let flags = |confirmations: &'static str| {
            [
                &["--test", "t_test", "--upper-boundary", "0.99"],
                CHANGEPOINT.as_slice(),
                &["--changepoint-confirmations", confirmations],
            ]
            .concat()
        };
        let sent = body(&flags("3")).unwrap();
        assert_eq!(sent["changepoint_model"]["confirmations"], 3, "{sent}");
        for out_of_range in ["0", "21"] {
            let err = body(&flags(out_of_range)).unwrap_err();
            assert!(err.contains("`confirmations`"), "{out_of_range}: {err}");
        }
    }

    // A changepoint flag needs the changepoint test, and the changepoint model is validated before
    // it is sent.
    #[test]
    fn the_changepoint_model_needs_its_test_and_its_fields() {
        body(&[
            "--test",
            "t_test",
            "--upper-boundary",
            "0.99",
            "--changepoint-significance",
            "0.001",
        ])
        .unwrap_err();
        let without_window = [&CHANGEPOINT[..2], &CHANGEPOINT[4..]].concat();
        let err = body(
            &[
                &["--test", "t_test", "--upper-boundary", "0.99"],
                without_window.as_slice(),
            ]
            .concat(),
        )
        .unwrap_err();
        assert!(err.contains("`max_sample_size`"), "{err}");
    }

    // The flat model refuses a test that checks a line, naming the flag that sets one.
    #[test]
    fn the_model_refuses_a_line_test() {
        let err = body(&[
            "--test",
            "changepoint",
            "--max-sample-size",
            "50",
            "--upper-boundary",
            "0.05",
        ])
        .unwrap_err();
        assert!(
            err.contains("set it with `--changepoint-test`, not `--test`"),
            "{err}"
        );
    }

    // Only the changepoint flags send no model, not even a null option of one.
    #[test]
    fn a_threshold_can_have_only_a_changepoint_model() {
        assert_eq!(
            body(&CHANGEPOINT).unwrap(),
            json!({
                "branch": "main",
                "testbed": "localhost",
                "measure": "latency",
                "changepoint_model": {
                    "test": "changepoint",
                    "max_sample_size": 50,
                    "upper_boundary": 0.05,
                    "significance": 0.001,
                },
            })
        );
    }

    // Neither test is refused with both flags named, under the API's code for it.
    #[test]
    fn a_threshold_needs_a_model_in_either_slot() {
        let err = create(&[]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "A threshold needs a model, a changepoint model, or both: set `--test`, `--changepoint-test`, or both."
        );
        assert_eq!(err.code().to_string(), "threshold_model_invalid");
    }

    // An option of the model needs `--test`, with a changepoint model beside it or without one.
    #[test]
    fn the_model_options_need_their_test() {
        for option in [
            ["--min-sample-size", "2"],
            ["--max-sample-size", "64"],
            ["--window", "3600"],
            ["--lower-boundary", "0.2"],
            ["--upper-boundary", "0.2"],
        ] {
            for flags in [option.to_vec(), [CHANGEPOINT.as_slice(), &option].concat()] {
                let err = body(&flags).unwrap_err();
                assert!(err.contains("--test <TEST>"), "{flags:?}: {err}");
            }
        }
    }

    /// The request body the flags send.
    fn body(flags: &[&str]) -> Result<serde_json::Value, String> {
        let create = create(flags).map_err(|err| err.to_string())?;
        serde_json::to_value(JsonNewThreshold::from(create)).map_err(|err| err.to_string())
    }

    fn create(flags: &[&str]) -> Result<Create, CliError> {
        let args = std::iter::once("bencher")
            .chain(THRESHOLD)
            .chain(flags.iter().copied())
            .chain(["--token", JWT]);
        CliThresholdCreate::try_parse_from(args)?.try_into()
    }
}
