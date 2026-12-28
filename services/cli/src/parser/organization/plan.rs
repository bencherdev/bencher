#![cfg(feature = "plus")]

use std::num::{NonZeroU32, ParseIntError};

use bencher_json::{JsonBareMetalAlert, NonEmpty, OrganizationResourceId, OrganizationUuid};
use clap::{ArgGroup, Parser, Subcommand};

use crate::parser::CliBackend;

#[derive(Subcommand, Debug)]
pub enum CliOrganizationPlan {
    /// Create a subscription plan
    ///
    /// The API takes `--checkout` only from a browser session and refuses an API key: check out in the Bencher Console.
    #[clap(alias = "add")]
    Create(CliPlanCreate),
    /// View a subscription plan
    #[clap(alias = "get")]
    View(CliPlanView),
    /// Update a subscription plan
    ///
    /// The API takes `--cancel` and `--resume` only from a browser session and refuses an API key: cancel or resume in the Bencher Console.
    #[clap(alias = "edit")]
    Update(CliPlanUpdate),
    /// Delete a subscription plan
    #[clap(alias = "rm")]
    Delete(CliPlanDelete),
}

#[derive(Parser, Debug)]
#[clap(group(
    ArgGroup::new("plan")
        .multiple(false)
        .required(true)
        .args(&["checkout", "subscription"]),
))]
pub struct CliPlanCreate {
    /// Organization slug or UUID
    pub organization: OrganizationResourceId,

    /// Checkout session ID of a completed self-serve checkout
    #[clap(long)]
    pub checkout: Option<NonEmpty>,

    /// Subscription ID to attach (server admin only)
    #[clap(long)]
    pub subscription: Option<NonEmpty>,

    /// Self-Hosted organization UUID that the subscription buys a license for, signed by Bencher Cloud; the subscription must bill yearly (server admin only)
    #[clap(long, requires = "subscription", conflicts_with = "checkout")]
    pub self_hosted: Option<OrganizationUuid>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliPlanView {
    /// Organization slug or UUID
    pub organization: OrganizationResourceId,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
#[clap(group(
    ArgGroup::new("update")
        .multiple(true)
        .required(true)
        .args(&["cancel", "resume", "bare_metal_alert"]),
))]
pub struct CliPlanUpdate {
    /// Organization slug or UUID
    pub organization: OrganizationResourceId,

    /// Schedule the metered subscription to cancel at the end of the current billing period
    #[clap(long, conflicts_with = "resume")]
    pub cancel: bool,

    /// Resume a metered subscription scheduled to cancel at the end of the current billing period
    #[clap(long)]
    pub resume: bool,

    /// Bare metal usage alert: `tier` for the price of the current tier of Benchmark Series, `never`, or an amount in dollars, such as `300` or `300.50`
    #[clap(long, value_parser = parse_bare_metal_alert)]
    pub bare_metal_alert: Option<JsonBareMetalAlert>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Debug, thiserror::Error)]
enum BareMetalAlertError {
    #[error("expected `tier`, `never`, or an amount in dollars, such as `300` or `300.50`")]
    Form,
    #[error("the amount is too large: {0}")]
    TooLarge(ParseIntError),
    #[error("the amount must be above zero")]
    Zero,
}

fn parse_bare_metal_alert(alert: &str) -> Result<JsonBareMetalAlert, BareMetalAlertError> {
    match alert {
        "tier" => Ok(JsonBareMetalAlert::Tier),
        "never" => Ok(JsonBareMetalAlert::Never),
        dollars => parse_cents(dollars).map(|cents| JsonBareMetalAlert::Amount(cents.into())),
    }
}

/// Dollars with at most 2 decimals, read as digits so that no cent is lost to a float.
fn parse_cents(dollars: &str) -> Result<NonZeroU32, BareMetalAlertError> {
    let is_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let (whole, cents) = match dollars.split_once('.') {
        Some((whole, cents)) if is_digits(cents) && cents.len() <= 2 => (whole, cents),
        Some(_) => return Err(BareMetalAlertError::Form),
        None => (dollars, ""),
    };
    if !is_digits(whole) {
        return Err(BareMetalAlertError::Form);
    }
    let cents: u32 = format!("{whole}{cents:0<2}")
        .parse()
        .map_err(BareMetalAlertError::TooLarge)?;
    NonZeroU32::new(cents).ok_or(BareMetalAlertError::Zero)
}

#[derive(Parser, Debug)]
pub struct CliPlanDelete {
    /// Organization slug or UUID
    pub organization: OrganizationResourceId,

    /// Skip sending to remote provider
    #[clap(long)]
    pub skip_remote: bool,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[cfg(test)]
mod tests {
    use clap::{Parser as _, error::ErrorKind};

    use crate::parser::CliBencher;

    fn plan_create(args: &[&str]) -> Result<CliBencher, clap::Error> {
        CliBencher::try_parse_from(
            ["bencher", "plan", "create", "my-org"]
                .iter()
                .chain(args)
                .copied(),
        )
    }

    fn plan_update(args: &[&str]) -> Result<CliBencher, clap::Error> {
        CliBencher::try_parse_from(
            ["bencher", "plan", "update", "my-org"]
                .iter()
                .chain(args)
                .copied(),
        )
    }

    // Fails if an update that gives nothing to change, or both an end and a resume, parses, or if
    // the alert does not parse alone or beside either.
    #[test]
    fn plan_update_takes_the_alert_beside_cancel_or_resume() {
        for args in [
            ["--cancel"].as_slice(),
            &["--resume"],
            &["--bare-metal-alert", "never"],
            &["--cancel", "--bare-metal-alert", "never"],
            &["--resume", "--bare-metal-alert", "never"],
        ] {
            plan_update(args).unwrap();
        }
        assert_eq!(
            plan_update(&[]).unwrap_err().kind(),
            ErrorKind::MissingRequiredArgument
        );
        for args in [
            ["--cancel", "--resume"].as_slice(),
            &["--cancel", "--resume", "--bare-metal-alert", "never"],
        ] {
            assert_eq!(
                plan_update(args).unwrap_err().kind(),
                ErrorKind::ArgumentConflict,
                "{args:?}"
            );
        }
    }

    // Fails if an amount of zero or less, one with a part of a cent, one past the largest amount,
    // or a word that is not a choice parses.
    #[test]
    fn plan_update_refuses_an_alert_that_is_not_one() {
        for alert in [
            "0",
            "$0",
            "0.00",
            "-300",
            "300.505",
            "300.500",
            "300.",
            ".50",
            "3e2",
            "+300",
            "1,000",
            "300.-1",
            "300.+1",
            "42949672.96",
            "99999999999999999999",
            "",
            "Tier",
            "immediate",
        ] {
            assert_eq!(
                plan_update(&[&format!("--bare-metal-alert={alert}")])
                    .unwrap_err()
                    .kind(),
                ErrorKind::ValueValidation,
                "{alert}"
            );
        }
    }

    const SELF_HOSTED: &str = "00000000-0000-4000-8000-000000000001";

    // Fails if a checkout return or a subscription attach does not parse on its own, or an
    // attach for a Self-Hosted organization does not parse.
    #[test]
    fn plan_create_takes_checkout_or_subscription() {
        plan_create(&["--checkout", "cs_test"]).unwrap();
        plan_create(&["--subscription", "sub_test"]).unwrap();
        plan_create(&["--subscription", "sub_test", "--self-hosted", SELF_HOSTED]).unwrap();
    }

    // Fails if a Self-Hosted organization is taken with a checkout return or without a
    // subscription, or one that is not a UUID is taken.
    #[test]
    fn plan_create_takes_self_hosted_with_a_subscription_only() {
        assert_eq!(
            plan_create(&["--checkout", "cs_test", "--self-hosted", SELF_HOSTED])
                .unwrap_err()
                .kind(),
            ErrorKind::ArgumentConflict
        );
        assert_eq!(
            plan_create(&["--self-hosted", SELF_HOSTED])
                .unwrap_err()
                .kind(),
            ErrorKind::MissingRequiredArgument
        );
        assert_eq!(
            plan_create(&["--subscription", "sub_test", "--self-hosted", "acme"])
                .unwrap_err()
                .kind(),
            ErrorKind::ValueValidation
        );
    }

    // Fails if a create that gives both a checkout and a subscription, or neither, parses.
    #[test]
    fn plan_create_takes_exactly_one() {
        assert_eq!(
            plan_create(&["--checkout", "cs_test", "--subscription", "sub_test"])
                .unwrap_err()
                .kind(),
            ErrorKind::ArgumentConflict
        );
        assert_eq!(
            plan_create(&[]).unwrap_err().kind(),
            ErrorKind::MissingRequiredArgument
        );
    }

    // Fails if a retired create option still parses.
    #[test]
    fn plan_create_retired_options() {
        for retired in [
            ["--level", "pro"].as_slice(),
            &["--entitlements", "1000"],
            &["--skip-remote"],
        ] {
            let args: Vec<&str> = ["--checkout", "cs_test"]
                .iter()
                .chain(retired)
                .copied()
                .collect();
            assert_eq!(
                plan_create(&args).unwrap_err().kind(),
                ErrorKind::UnknownArgument,
                "{retired:?}"
            );
        }
    }
}
