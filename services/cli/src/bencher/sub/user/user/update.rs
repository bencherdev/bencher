use bencher_client::types::JsonUpdateUser;
use bencher_json::{
    AlertDigest, Email, Hour, JsonUser, TimeZone, UserName, UserResourceId, UserSlug,
};

use crate::{
    CliError,
    bencher::{backend::AuthBackend, sub::SubCmd},
    cli_eprintln,
    parser::user::{CliAlertDigest, CliUserUpdate},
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
