use bencher_client::types::JsonUpdateUser;
use bencher_json::{
    AlertDigest, Email, Hour, JsonUser, TimeZone, UsageAlert, UserName, UserResourceId, UserSlug,
};

use crate::{
    CliError,
    bencher::{backend::AuthBackend, sub::SubCmd},
    cli_eprintln,
    parser::user::{CliAlertDigest, CliUsageAlert, CliUserUpdate},
};

#[derive(Debug, Clone)]
pub struct Update {
    pub user: UserResourceId,
    pub name: Option<UserName>,
    pub slug: Option<UserSlug>,
    pub email: Option<Email>,
    pub time_zone: Option<TimeZone>,
    pub digest: Option<AlertDigest>,
    pub digest_hour: Option<Hour>,
    pub usage_alert: Option<UsageAlert>,
    pub admin: Option<bool>,
    pub locked: Option<bool>,
    pub backend: AuthBackend,
}

impl TryFrom<CliUserUpdate> for Update {
    type Error = CliError;

    fn try_from(create: CliUserUpdate) -> Result<Self, Self::Error> {
        let CliUserUpdate {
            user,
            name,
            slug,
            email,
            time_zone,
            digest,
            digest_hour,
            usage_alert,
            admin,
            locked,
            backend,
        } = create;
        Ok(Self {
            user,
            name,
            slug,
            email,
            time_zone,
            digest: digest.map(Into::into),
            digest_hour,
            usage_alert: usage_alert.map(Into::into),
            admin,
            locked,
            backend: backend.try_into()?,
        })
    }
}

impl From<Update> for JsonUpdateUser {
    fn from(update: Update) -> Self {
        let Update {
            name,
            slug,
            email,
            time_zone,
            digest,
            digest_hour,
            usage_alert,
            admin,
            locked,
            ..
        } = update;
        Self {
            name: name.map(Into::into),
            slug: slug.map(Into::into),
            email: email.map(Into::into),
            time_zone: time_zone.map(Into::into),
            digest: digest.map(Into::into),
            digest_hour: digest_hour.map(Into::into),
            usage_alert: usage_alert.map(Into::into),
            admin,
            locked,
        }
    }
}

impl SubCmd for Update {
    async fn exec(&self) -> Result<(), CliError> {
        let json: JsonUser = self
            .backend
            .send_with(|client| async move {
                client
                    .user_patch()
                    .user(self.user.clone())
                    .body(self.clone())
                    .send()
                    .await
            })
            .await?;
        if let Some(email) = &self.email
            && *email != json.email
        {
            cli_eprintln!("A confirm link was sent to {email}.");
        }
        Ok(())
    }
}

impl From<CliAlertDigest> for AlertDigest {
    fn from(digest: CliAlertDigest) -> Self {
        match digest {
            CliAlertDigest::Daily => Self::Daily,
            CliAlertDigest::Never => Self::Never,
        }
    }
}

impl From<CliUsageAlert> for UsageAlert {
    fn from(usage_alert: CliUsageAlert) -> Self {
        match usage_alert {
            CliUsageAlert::Immediate => Self::Immediate,
            CliUsageAlert::Never => Self::Never,
        }
    }
}

#[cfg(test)]
mod tests {
    use bencher_client::types::JsonUpdateUser;
    use clap::Parser as _;

    use super::Update;
    use crate::parser::user::CliUserUpdate;

    /// Kills: a `--usage-alert` the update drops, swaps, or sends as another field, and one sent
    /// when it is not given.
    #[test]
    fn user_update_sends_usage_alert_only_when_given() {
        assert_eq!(update(&[]), serde_json::json!({}));
        for usage_alert in ["never", "immediate"] {
            assert_eq!(
                update(&["--usage-alert", usage_alert]),
                serde_json::json!({ "usage_alert": usage_alert })
            );
        }
    }

    fn update(flags: &[&str]) -> serde_json::Value {
        let cli = CliUserUpdate::try_parse_from(
            [
                "update",
                "ada",
                "--key=bencher_user_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh",
            ]
            .iter()
            .chain(flags),
        )
        .unwrap();
        serde_json::to_value(JsonUpdateUser::from(Update::try_from(cli).unwrap())).unwrap()
    }
}
