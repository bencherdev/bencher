//! `bencher init`: propose a setup of the checkout's repository, wait until a person approves it in
//! the browser, and print how the setup goes on.

use std::{
    env,
    io::{self, IsTerminal as _, Write as _},
    process::ExitCode,
};

use bencher_client::BencherClient;
use bencher_json::ProjectResourceId;
use tokio::time::{Duration, Instant};

use super::{
    Checkout, CheckoutError,
    agent::agent,
    error::InitError,
    flow::{Asked, Flow},
    limits::Limits,
    output::Said,
    pending::PendingRequests,
    programs::Programs,
};
use crate::{
    CliError, auth::OAuth, bencher::backend::client_builder, cli_eprintln, parser::init::CliInit,
};

pub const COMMAND: &str = "bencher init";
/// The exit code when somebody has to act before the setup can go on. It is no failure, and no
/// success that a shell goes on after.
const WAITS: u8 = 3;

#[derive(Debug)]
pub struct Init {
    pub client: BencherClient,
    pub project: Option<ProjectResourceId>,
    pub no_browser: bool,
    pub code: Option<String>,
    pub limits: Limits,
}

impl TryFrom<CliInit> for Init {
    type Error = CliError;

    fn try_from(init: CliInit) -> Result<Self, Self::Error> {
        let CliInit {
            project,
            no_browser,
            code,
            wait,
            host,
        } = init;
        Ok(Self {
            // Standard output has the setup alone
            client: client_builder(host)?.log(false).log_attempts(true).build(),
            project,
            no_browser,
            code,
            limits: Limits::new(
                Instant::now(),
                wait.map(|wait| Duration::from_secs(wait.into())),
                io::stdout().is_terminal(),
            ),
        })
    }
}

impl Init {
    pub async fn exec(&self) -> Result<ExitCode, CliError> {
        let said = self.run().await?;
        let json = serde_json::to_string_pretty(&said).map_err(InitError::Serialize)?;
        print(&json).map_err(InitError::Print)?;
        // Until the setup is printed, nothing else can name the project of a checkout with no remote
        if let Some(request) = said.finished()
            && let Err(err) = PendingRequests::new().remove(request).await
        {
            cli_eprintln!("Warning: {err}");
        }
        Ok(if said.is_ready() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(WAITS)
        })
    }

    async fn run(&self) -> Result<Said, InitError> {
        let oauth = OAuth::new(&self.client)?;
        let directory = env::current_dir().map_err(InitError::CurrentDir)?;
        let agent = agent(|variable| env::var(variable).ok());
        let project = self.project.clone();
        let checkout = Checkout::read(&Programs::default(), &directory, project, agent).await;
        if let Some(code) = &self.code {
            return Box::pin(self.redeem(oauth, checkout, code)).await;
        }
        let flow = Flow::new(self, oauth, checkout?);
        if let Some(said) = flow.set_up_already().await? {
            return Ok(said);
        }
        flow.approval(None).await
    }

    /// Finish the setup whose page showed this code: the one of this directory, or else the only one
    /// that waits, since the person can run the command of the page anywhere.
    async fn redeem(
        &self,
        oauth: OAuth,
        checkout: Result<Checkout, CheckoutError>,
        code: &str,
    ) -> Result<Said, InitError> {
        let pending = PendingRequests::new();
        let mut requests = pending.all().await?;
        requests.retain(|request| request.host == oauth.host_key());
        let flow = checkout.map(|checkout| Flow::new(self, oauth.clone(), checkout));
        let requests = Asked::each(&oauth, requests, self.limits.call()).await;
        // The same command again is for none of those that wait
        let is_spent = pending.is_spent(code).await?;
        if let Ok(flow) = &flow {
            if (is_spent || requests.is_empty())
                && let Some(said) = flow.set_up_already().await?
            {
                return Ok(said);
            }
            if let Some(request) = flow.approved(&requests, code) {
                return flow.redeem(request, code).await;
            }
        }
        let mut open = requests.iter().filter(|asked| asked.is_open());
        if !is_spent && let (Some(Asked { request, .. }), None) = (open.next(), open.next()) {
            let project = request.project.clone();
            let root = request.root.as_ref();
            let checkout = Checkout::read(&Programs::default(), root, project, None).await?;
            return Flow::new(self, oauth, checkout).redeem(request, code).await;
        }
        flow?;
        Err(InitError::NoRequest)
    }
}

/// Print the setup. Unlike everything else that the CLI prints, somebody has to get it.
fn print(json: &str) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{json}")?;
    stdout.flush()
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use tokio::time::{Duration, Instant};

    use super::Init;
    use crate::parser::{CliBencher, CliSub};

    #[test]
    fn a_run_waits_as_long_as_it_is_told() {
        let args = ["bencher", "init", "--wait", "5400"];
        let CliSub::Init(init) = CliBencher::try_parse_from(args).unwrap().sub else {
            panic!("another command");
        };
        let before = Instant::now();
        let init: Init = (*init).try_into().unwrap();
        let wait = init.limits.wait().unwrap();
        let hour_and_a_half = Duration::from_mins(90);
        assert!((before + hour_and_a_half..=Instant::now() + hour_and_a_half).contains(&wait));
    }

    #[test]
    fn a_code_comes_with_no_wait() {
        for args in [
            &["--wait", "5401"][..],
            &["--code", "code", "--wait", "1"],
            &["--code", "code", "--no-browser"],
            &["--key", "key"],
        ] {
            let args = ["bencher", "init"].iter().chain(args);
            CliBencher::try_parse_from(args).unwrap_err();
        }
    }
}
