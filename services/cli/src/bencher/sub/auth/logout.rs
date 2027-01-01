use std::{
    io::{self, IsTerminal as _},
    time::Duration,
};

use crate::{
    CliError,
    auth::{
        AuthError, KEYCHAIN_WAIT, OAuth, Store,
        session::{UNLOCK_WAIT, end_each, tokens_of},
        store::Found,
    },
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
        let store = Store::new(keychain_wait(io::stdout().is_terminal()));
        self.logout(store).await.map_err(Into::into)
    }
}

impl Logout {
    /// Revoke the grant at the server and forget the sign-in, which is forgotten even when the
    /// server cannot be reached.
    async fn logout(&self, mut store: Store) -> Result<(), AuthError> {
        let oauth = OAuth::new(&self.client)?;
        let host = oauth.host_key();
        let (found, deleted) = {
            let _lock = store.lock().await?;
            let found = store.get_to_replace(host)?;
            (found, store.delete(host))
        };
        let Found {
            sign_ins,
            broken,
            unanswered,
        } = found;
        for err in broken {
            cli_eprintln!("Warning: {err}. The CLI replaced it.");
        }
        if sign_ins.is_empty() {
            // The keychain can have one, which nobody knows of
            if let Some(err) = unanswered {
                return Err(err.into());
            }
            deleted?;
            cli_println!("Not signed in to {host}.");
            return Ok(());
        }
        let revoked = end_each(&oauth, tokens_of(&sign_ins), None).await;
        if let Some(err) = unanswered {
            cli_eprintln!("Warning: {err}. It can still have an older sign-in.");
        }
        match revoked {
            Ok(()) => cli_println!("Signed out of {host}."),
            Err(err) => {
                cli_println!("Signed out of {host} on this device.");
                cli_eprintln!(
                    "Warning: The CLI could not revoke the sign-in at the server: {err}\nRevoke it under Connected Apps in the Bencher Console."
                );
            },
        }
        deleted.map_err(Into::into)
    }
}

/// How long the OS keychain gets: in a terminal, a person can have to unlock it.
fn keychain_wait(is_terminal: bool) -> Duration {
    if is_terminal {
        UNLOCK_WAIT
    } else {
        KEYCHAIN_WAIT
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Logout, keychain_wait};
    use crate::auth::{
        oauth::host_key,
        testing::{Machine, Server},
    };

    // The keychain has one old sign-in and the file another. Kills a logout that leaves one of them live
    // at the server, and one that does not say that the keychain keeps its own.
    #[tokio::test]
    async fn a_logout_ends_each_sign_in() {
        for refuses in [false, true] {
            let server = Server::start(0).await;
            let host = host_key(&server.client().host);
            let machine = Machine::with_two_sign_ins(&server, &host);
            machine.refuse(refuses);
            let logout = Logout {
                client: server.client().clone(),
            };
            let forgotten = logout.logout(machine.store()).await;
            assert_eq!(server.live(), [0; 0]);
            let refusal = "Failed to remove the old sign-in from the keychain: Couldn't access platform storage: refused";
            assert_eq!(
                forgotten.map_err(|err| err.to_string()),
                if refuses {
                    Err(refusal.to_owned())
                } else {
                    Ok(())
                }
            );
        }
    }

    // Kills a logout that ends while the person types the password of the keychain, and one in a
    // script that waits for a person.
    #[test]
    fn a_person_has_the_time_to_unlock_the_keychain() {
        assert_eq!(keychain_wait(true), Duration::from_mins(1));
        assert_eq!(keychain_wait(false), Duration::from_secs(5));
    }
}
