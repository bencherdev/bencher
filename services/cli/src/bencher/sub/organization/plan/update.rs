use bencher_client::types::JsonUpdatePlan;
use bencher_json::{JsonBareMetalAlert, OrganizationResourceId};

use crate::{
    CliError,
    bencher::{backend::AuthBackend, sub::SubCmd},
    parser::organization::plan::CliPlanUpdate,
};

#[derive(Debug, Clone)]
pub struct Update {
    pub organization: OrganizationResourceId,
    pub cancel_at_period_end: Option<bool>,
    pub bare_metal_alert: Option<JsonBareMetalAlert>,
    pub backend: AuthBackend,
}

impl TryFrom<CliPlanUpdate> for Update {
    type Error = CliError;

    fn try_from(update: CliPlanUpdate) -> Result<Self, Self::Error> {
        let CliPlanUpdate {
            organization,
            cancel,
            resume,
            bare_metal_alert,
            backend,
        } = update;
        Ok(Self {
            organization,
            // clap refuses `--cancel` beside `--resume`.
            cancel_at_period_end: (cancel || resume).then_some(cancel),
            bare_metal_alert,
            backend: backend.try_into()?,
        })
    }
}

impl From<Update> for JsonUpdatePlan {
    fn from(update: Update) -> Self {
        let Update {
            cancel_at_period_end,
            bare_metal_alert,
            ..
        } = update;
        Self {
            cancel_at_period_end,
            bare_metal_alert: bare_metal_alert.map(Into::into),
        }
    }
}

impl SubCmd for Update {
    async fn exec(&self) -> Result<(), CliError> {
        let _json = self
            .backend
            .send(|client| async move {
                client
                    .org_plan_patch()
                    .organization(self.organization.clone())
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
    use bencher_client::types::JsonUpdatePlan;
    use clap::Parser as _;
    use serde_json::json;

    use super::Update;
    use crate::parser::organization::plan::CliPlanUpdate;

    // Fails if an update sends a field that it was not given, a cancel or a resume the wrong way
    // round, or an alert other than the one given, to the cent.
    #[test]
    fn plan_update_sends_only_what_it_is_given() {
        let amount = |cents: u32| json!({ "kind": "amount", "amount": cents });
        for (args, body) in [
            (
                ["--cancel"].as_slice(),
                json!({ "cancel_at_period_end": true }),
            ),
            (&["--resume"], json!({ "cancel_at_period_end": false })),
            (
                &["--cancel", "--bare-metal-alert", "never"],
                json!({ "cancel_at_period_end": true, "bare_metal_alert": { "kind": "never" } }),
            ),
            (
                &["--resume", "--bare-metal-alert", "300"],
                json!({ "cancel_at_period_end": false, "bare_metal_alert": amount(30_000) }),
            ),
            (
                &["--bare-metal-alert", "tier"],
                json!({ "bare_metal_alert": { "kind": "tier" } }),
            ),
        ] {
            assert_eq!(update(args), body, "{args:?}");
        }
        for (dollars, cents) in [
            ("300", 30_000),
            ("300.50", 30_050),
            ("300.5", 30_050),
            ("300.05", 30_005),
            ("0.01", 1),
            // A cent that a float loses.
            ("1.15", 115),
            ("42949672.95", u32::MAX),
        ] {
            assert_eq!(
                update(&["--bare-metal-alert", dollars]),
                json!({ "bare_metal_alert": amount(cents) }),
                "{dollars}"
            );
        }
    }

    fn update(args: &[&str]) -> serde_json::Value {
        let cli = CliPlanUpdate::try_parse_from(
            [
                "update",
                "my-org",
                "--key=bencher_user_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh",
            ]
            .iter()
            .chain(args),
        )
        .unwrap();
        serde_json::to_value(JsonUpdatePlan::from(Update::try_from(cli).unwrap())).unwrap()
    }
}
