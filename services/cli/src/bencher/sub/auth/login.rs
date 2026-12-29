use std::{io, pin::pin, process::ExitStatus, time::Duration};

use bencher_json::OAuthCode;
use futures_concurrency::future::Race as _;
use tokio::{
    io::{AsyncBufReadExt as _, BufReader},
    time::Instant,
};
use url::Url;

use crate::{
    CliError,
    auth::{
        AuthError, Kept, OAuth, Pkce, browser,
        loopback::{Loopback, LoopbackError},
        oauth::{AuthorizeRequest, Metadata, device, random_secret},
        session::{code_page, console},
    },
    bencher::{backend::client_builder, sub::SubCmd},
    cli_eprintln, cli_println,
    parser::auth::CliAuthLogin,
};

const COMMAND: &str = "bencher auth login";
/// How long the CLI waits for the browser, longer than a request to connect stays open.
const WAIT: Duration = Duration::from_mins(15);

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
        let console = console(&self.client).await?;
        let pkce = Pkce::new()?;
        let state = random_secret()?;
        let device = device(&gethostname::gethostname().to_string_lossy())?;

        let (code, redirect_uri) = 'answer: {
            if !self.no_browser
                && let Ok(loopback) = Loopback::bind(COMMAND).await
            {
                let request = AuthorizeRequest {
                    redirect_uri: loopback.redirect_uri(),
                    pkce: &pkce,
                    state: &state,
                    device: &device,
                    admin: self.admin,
                    setup: None,
                };
                let consent = oauth.authorize(&request, &console).await?;
                if let Some(code) = through_browser(&loopback, &consent, &state, &metadata).await? {
                    break 'answer (code, loopback.redirect_uri().to_owned());
                }
            }
            // No browser here: the Console's code page shows a code to paste.
            let redirect_uri = code_page(&console);
            let request = AuthorizeRequest {
                redirect_uri: &redirect_uri,
                pkce: &pkce,
                state: &state,
                device: &device,
                admin: self.admin,
                setup: None,
            };
            let consent = oauth.authorize(&request, &console).await?;
            cli_eprintln!("Open this page in a browser to sign in:\n\n    {consent}\n");
            cli_eprintln!("Then paste the code it shows here to sign in to {host}:");
            (paste().await?, redirect_uri)
        };

        let tokens = oauth.exchange(&code, &redirect_uri, &pkce).await?;
        let Kept { user, sign_in, .. } = Kept::keep(&self.client, &oauth, tokens, None).await?;
        cli_println!("Signed in to {host} as {}", super::who(&user, &sign_in));
        Ok(())
    }
}

/// The code from the loopback once the browser returns, or none if no browser opened. The opener
/// may keep running as the browser, so the CLI prints the page at once, then waits for the code and
/// for the opener together; it never stops the opener.
async fn through_browser(
    loopback: &Loopback,
    consent: &Url,
    state: &str,
    metadata: &Metadata,
) -> Result<Option<OAuthCode>, AuthError> {
    let Some(mut opener) = browser::spawn(consent.as_str()) else {
        return Ok(None);
    };
    cli_eprintln!(
        "Opening the sign-in page in your browser:\n\n    {consent}\n\nIf it does not open, run `bencher auth login --no-browser`."
    );
    let deadline = Instant::now() + WAIT;
    let mut code = pin!(loopback.code_until(state, metadata, Some(deadline)));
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
