use crate::{
    CliError,
    auth::{AuthError, OAuth, Store},
    bencher::{backend::client_builder, sub::SubCmd},
    cli_eprintln, cli_println,
    parser::auth::CliAuthLogout,
};

#[derive(Debug)]
pub struct Logout {
    client: bencher_client::BencherClient,
}

impl TryFrom<CliAuthLogout> for Logout {
    type Error = CliError;

    fn try_from(logout: CliAuthLogout) -> Result<Self, Self::Error> {
        Ok(Self {
            client: client_builder(logout.host)?.build(),
        })
    }
}

impl SubCmd for Logout {
    async fn exec(&self) -> Result<(), CliError> {
        self.logout().await.map_err(Into::into)
    }
}

impl Logout {
    /// Revoke the grant at the server and forget the sign-in, which is forgotten even when the
    /// server cannot be reached.
    async fn logout(&self) -> Result<(), AuthError> {
        let oauth = OAuth::new(&self.client)?;
        let host = oauth.host_key();
        let store = Store::new();
        let sign_in = {
            let _lock = store.lock().await?;
            let (sign_in, replaced) = store.get_to_replace(host)?;
            for err in replaced {
                cli_eprintln!("Warning: {err}. The CLI replaced it.");
            }
            store.delete(host)?;
            sign_in
        };
        let Some(sign_in) = sign_in else {
            cli_println!("Not signed in to {host}.");
            return Ok(());
        };
        match oauth.revoke(&sign_in.refresh_token).await {
            Ok(()) => cli_println!("Signed out of {host}."),
            Err(err) => {
                cli_println!("Signed out of {host} on this device.");
                cli_eprintln!(
                    "Warning: The CLI could not revoke the sign-in at the server: {err}\nRevoke it under Connected Apps in the Bencher Console."
                );
            },
        }
        Ok(())
    }
}
