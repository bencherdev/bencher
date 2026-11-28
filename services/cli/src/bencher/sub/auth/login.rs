use std::{io, pin::pin, process::ExitStatus};

use bencher_json::{
    BENCHER_API_URL, BENCHER_URL, JsonConsole, JsonUser, OAuthCode, UserResourceId,
};
use futures_concurrency::future::Race as _;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use url::Url;

use crate::{
    CliError,
    auth::{
        AuthError, OAuth, Pkce, SignIn, Store, browser,
        loopback::{Loopback, LoopbackError},
        now,
        oauth::{AuthorizeRequest, Tokens, device, random_secret},
    },
    bencher::{backend::client_builder, sub::SubCmd},
    cli_eprintln, cli_println,
    parser::auth::CliAuthLogin,
};

/// The Console page that shows the code to paste.
const CODE_PAGE: &str = "/auth/cli";

#[derive(Debug)]
pub struct Login {
    client: bencher_client::BencherClient,
    no_browser: bool,
    admin: bool,
}

impl TryFrom<CliAuthLogin> for Login {
    type Error = CliError;

    fn try_from(login: CliAuthLogin) -> Result<Self, Self::Error> {
        let CliAuthLogin {
            no_browser,
            admin,
            host,
        } = login;
        Ok(Self {
            client: client_builder(host)?.build(),
            no_browser,
            admin,
        })
    }
}

impl SubCmd for Login {
    async fn exec(&self) -> Result<(), CliError> {
        self.login().await.map_err(Into::into)
    }
}

impl Login {
    async fn login(&self) -> Result<(), AuthError> {
        let oauth = OAuth::new(&self.client)?;
        let host = oauth.host_key();
        let metadata = oauth.metadata().await?;
        let issuer = metadata.iss_supported.then_some(metadata.issuer.as_str());
        let console = self.console(host).await?;
        let pkce = Pkce::new()?;
        let state = random_secret()?;
        let device = device(&gethostname::gethostname().to_string_lossy())?;

        let (code, redirect_uri) = 'answer: {
            if !self.no_browser
                && let Ok(loopback) = Loopback::bind().await
            {
                let request = AuthorizeRequest {
                    redirect_uri: loopback.redirect_uri(),
                    pkce: &pkce,
                    state: &state,
                    device: &device,
                    admin: self.admin,
                };
                let consent = oauth.authorize(&request, &console).await?;
                if let Some(code) = through_browser(&loopback, &consent, &state, issuer).await? {
                    break 'answer (code, loopback.redirect_uri().to_owned());
                }
            }
            // No browser here: the Console's code page shows a code to paste.
            let redirect_uri = format!("{}{CODE_PAGE}", console.as_str().trim_end_matches('/'));
            let request = AuthorizeRequest {
                redirect_uri: &redirect_uri,
                pkce: &pkce,
                state: &state,
                device: &device,
                admin: self.admin,
            };
            let consent = oauth.authorize(&request, &console).await?;
            cli_eprintln!("Open this page in a browser to sign in:\n\n    {consent}\n");
            cli_eprintln!("Then paste the code it shows here:");
            (paste().await?, redirect_uri)
        };

        let tokens = oauth.exchange(&code, &redirect_uri, &pkce).await?;
        // A sign-in that fails from here would leave its grant live under Connected Apps.
        let refresh_token = tokens.refresh_token().cloned();
        let kept = self.keep(host, tokens).await;
        if kept.is_err()
            && let Some(refresh_token) = refresh_token
        {
            let _ignored = oauth.revoke(&refresh_token).await;
        }
        let (user, sign_in, previous) = kept?;
        // The sign-in this one replaces would otherwise stay live under Connected Apps.
        if let Some(previous) = previous {
            let _ignored = oauth.revoke(&previous.refresh_token).await;
        }
        cli_println!("Signed in to {host} as {}", super::who(&user, &sign_in));
        Ok(())
    }

    /// Find who the new tokens sign in as, and store them in place of the host's sign-in, which is
    /// returned.
    async fn keep(
        &self,
        host: &str,
        tokens: Tokens,
    ) -> Result<(JsonUser, SignIn, Option<SignIn>), AuthError> {
        let user = tokens.user()?;
        let sign_in = tokens.into_sign_in(user, now())?;
        let user = self.user(host, &sign_in).await?;
        let store = Store::new();
        let _lock = store.lock().await?;
        let (previous, replaced) = store.get_to_replace(host)?;
        for err in replaced {
            cli_eprintln!("Warning: {err}. The CLI replaced it.");
        }
        store.set(host, &sign_in)?;
        Ok((user, sign_in, previous))
    }

    /// The user a new sign-in acts as, read with its access token.
    async fn user(&self, host: &str, sign_in: &SignIn) -> Result<JsonUser, AuthError> {
        let client = self
            .client
            .clone()
            .into_builder()
            .access_token(sign_in.access_token.clone())
            .log(false)
            .build();
        let user = UserResourceId::Uuid(sign_in.user);
        client
            .send_with(|client| {
                let user = user.clone();
                async move { client.user_get().user(user).send().await }
            })
            .await
            .map_err(|err| AuthError::User {
                host: host.to_owned(),
                err,
            })
    }

    /// The host's Bencher Console, whose origin every consent page is on.
    async fn console(&self, host: &str) -> Result<Url, AuthError> {
        if self.client.host == *BENCHER_API_URL {
            return Ok(BENCHER_URL.clone());
        }
        let mut client = self.client.clone();
        client.log = false;
        let json_console: JsonConsole = client
            .send_with(|client| async move { client.server_config_console_get().send().await })
            .await
            .map_err(|err| AuthError::Console {
                host: host.to_owned(),
                err,
            })?;
        json_console
            .url
            .try_into()
            .map_err(|err| AuthError::ConsoleUrl {
                host: host.to_owned(),
                err,
            })
    }
}

/// The code from the loopback once the browser returns, or none if no browser opened. The opener
/// may keep running as the browser, so the CLI prints the page at once, then waits for the code and
/// for the opener together; it never stops the opener.
async fn through_browser(
    loopback: &Loopback,
    consent: &Url,
    state: &str,
    issuer: Option<&str>,
) -> Result<Option<OAuthCode>, AuthError> {
    let Some(mut opener) = browser::spawn(consent.as_str()) else {
        return Ok(None);
    };
    cli_eprintln!(
        "Opening the sign-in page in your browser:\n\n    {consent}\n\nIf it does not open, run `bencher auth login --no-browser`."
    );
    let mut code = pin!(loopback.code(state, issuer));
    let first = (async { First::Code(code.as_mut().await) }, async {
        First::Opener(opener.wait().await)
    })
        .race()
        .await;
    match first {
        First::Code(code) => return Ok(Some(code?)),
        First::Opener(status) => {
            if !status.is_ok_and(|status| status.success()) {
                cli_eprintln!("The browser did not open.");
                return Ok(None);
            }
        },
    }
    Ok(Some(code.await?))
}

/// What the browser's sign-in hears of first.
enum First {
    Code(Result<OAuthCode, LoopbackError>),
    Opener(io::Result<ExitStatus>),
}

/// The code the reader pastes from the code page.
async fn paste() -> Result<OAuthCode, AuthError> {
    let mut line = String::new();
    BufReader::new(tokio::io::stdin())
        .read_line(&mut line)
        .await
        .map_err(AuthError::Stdin)?;
    line.trim().parse().map_err(|_err| AuthError::BadCode)
}
