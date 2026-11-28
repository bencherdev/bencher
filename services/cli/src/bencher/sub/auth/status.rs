use bencher_json::{JsonUser, UserResourceId};

use crate::{
    CliError,
    auth::{AuthError, HostSignIn, OAuth},
    bencher::{
        backend::{Backend, client_builder},
        sub::SubCmd,
    },
    cli_println,
    parser::auth::CliAuthStatus,
};

#[derive(Debug)]
pub struct Status {
    client: bencher_client::BencherClient,
}

impl TryFrom<CliAuthStatus> for Status {
    type Error = CliError;

    fn try_from(status: CliAuthStatus) -> Result<Self, Self::Error> {
        Ok(Self {
            client: client_builder(status.host)?.log(false).build(),
        })
    }
}

impl SubCmd for Status {
    /// Name the user and server of the host's sign-in, as the server sees them now.
    async fn exec(&self) -> Result<(), CliError> {
        let oauth = OAuth::new(&self.client).map_err(AuthError::from)?;
        let host = oauth.host_key().to_owned();
        let Some(sign_in) = HostSignIn::load(oauth)? else {
            cli_println!("Not signed in to {host}. Run `bencher auth login` to sign in.");
            return Ok(());
        };
        let stored = sign_in.current().await;
        let user = UserResourceId::Uuid(stored.user);
        let json_user: JsonUser = Backend::with_sign_in(self.client.clone(), sign_in)
            .send_with(|client| {
                let user = user.clone();
                async move { client.user_get().user(user).send().await }
            })
            .await?;
        cli_println!("Signed in to {host} as {}", super::who(&json_user, &stored));
        Ok(())
    }
}
