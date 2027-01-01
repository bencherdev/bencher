//! A run that waits for the approval of its request.

use std::future::pending;

use bencher_json::{DateTime, OAuthCode, OAuthSetupState};
use futures_concurrency::future::Race as _;
use tokio::{
    process::Child,
    time::{Instant, sleep, sleep_until},
};

use super::{
    command::COMMAND,
    error::InitError,
    flow::{Closed, Exchanged, Flow, LOOK, Outcome, Standing, View},
    pending::PendingRequest,
};
use crate::{
    auth::{
        browser,
        loopback::{Loopback, LoopbackError},
        oauth::Metadata,
        session::before,
    },
    cli_eprintln,
};

/// The longest that the CLI can say that it listens, in seconds.
const MAX_LISTEN: u16 = 5400;
/// How many looks at the file there are for each question to the server.
const LOOKS_PER_QUESTION: u32 = 5;

/// A run that waits for the approval of its request.
pub struct Waiting<'f> {
    pub flow: &'f Flow<'f>,
    pub request: PendingRequest,
    pub view: View,
    /// Absent while [`Self::next`] listens on it, and while another run on this machine has the port.
    pub loopback: Option<Loopback>,
    /// Whether this run has the port.
    pub listens: bool,
    /// Whether the server has to hear once more that this run listens.
    pub owes: bool,
    /// The end of this run's newest promise to listen, if that ends with the request. A press can
    /// move the end of the request, and the promise is then too short.
    pub cut: Option<DateTime>,
    pub opener: Option<Child>,
    /// The end of the last calls, once this run waits no longer.
    pub last_words: Option<Instant>,
}

impl<'f> Waiting<'f> {
    pub fn new(
        flow: &'f Flow<'f>,
        request: PendingRequest,
        view: View,
        loopback: Option<Loopback>,
    ) -> Self {
        Self {
            flow,
            request,
            view,
            listens: loopback.is_some(),
            loopback,
            owes: false,
            cut: None,
            opener: None,
            last_words: None,
        }
    }

    /// Open the page, once for all runs. False if there is no browser to open it.
    pub async fn open(&mut self) -> Result<bool, InitError> {
        let approve_url = &self.request.approve_url;
        self.opener = browser::spawn(approve_url.as_str());
        if self.opener.is_none() {
            return Ok(false);
        }
        self.flow.pending.set_opened(self.request.request).await?;
        self.request.opened = true;
        let command = self.flow.again();
        cli_eprintln!(
            "Opening the page that approves the setup in your browser:\n\n    {}\n\nIf it does not open, run `{command} --no-browser`.",
            self.request.approve_url
        );
        Ok(true)
    }

    pub async fn until_closed(&mut self) -> Result<Outcome, InitError> {
        loop {
            match self.next().await {
                Event::Answer(Ok(code)) => {
                    self.view.state = OAuthSetupState::Approved;
                    match self.flow.exchange(&self.request, &code).await? {
                        Exchanged::Said(said) => return Ok(Outcome::Said(said)),
                        Exchanged::SentBefore => {},
                        Exchanged::Failed(err) => cli_eprintln!(
                            "Warning: {err}. The approval stands, and the page sends another code."
                        ),
                    }
                    let limits = &self.flow.init.limits;
                    let end = limits.wait().map(|wait| wait.max(limits.call()));
                    if let Some(closed) = before(end, self.look()).await.flatten() {
                        return self.close(closed).await;
                    }
                    // The page sends a new code for a new promise alone
                    self.promise().await;
                },
                Event::Answer(Err(LoopbackError::Timeout { .. })) => {
                    let end = self.last_words();
                    return if let Some(closed) = before(Some(end), self.look()).await.flatten() {
                        self.close(closed).await
                    } else {
                        let said = self.flow.stop(&self.request, self.view, end).await;
                        Ok(said.into())
                    };
                },
                Event::Answer(Err(LoopbackError::Denied)) => {
                    return self.close(Closed::Denied).await;
                },
                Event::Answer(Err(err)) => return Err(err.into()),
                Event::Closed(closed) => return self.close(closed).await,
                Event::Port(loopback) => {
                    self.loopback = Some(loopback);
                    self.listens = true;
                    self.promise().await;
                },
                Event::NoBrowser => {
                    cli_eprintln!("The browser did not open.");
                    let end = self.last_words();
                    let said = self.flow.approve(&self.request, self.view, end).await;
                    return Ok(said.into());
                },
            }
        }
    }

    /// The request is closed. When the run has to end before it knows how the setup goes on, the
    /// next one finds that out.
    async fn close(&mut self, closed: Closed) -> Result<Outcome, InitError> {
        let end = self.flow.init.limits.finish();
        if let Some(ended) = before(end, self.flow.end(&self.request, closed)).await {
            return ended;
        }
        if let Closed::Redeemed(redemption) = closed {
            self.view = redemption.view();
        }
        let end = self.last_words();
        Ok(self.flow.stop(&self.request, self.view, end).await.into())
    }

    async fn next(&mut self) -> Event {
        let deadline = self.flow.init.limits.wait();
        let PendingRequest {
            state,
            iss_supported,
            ..
        } = self.request.clone();
        let metadata = Metadata {
            host: self.flow.init.client.host.clone(),
            iss_supported,
            // It took this one
            setup_supported: true,
        };
        let loopback = self.loopback.take();
        let mut opener = self.opener.take();
        let event = {
            let answer = async {
                Event::Answer(if let Some(loopback) = &loopback {
                    loopback.code_until(&state, &metadata, deadline).await
                } else {
                    until(deadline).await;
                    Err(LoopbackError::Timeout { command: COMMAND })
                })
            };
            let change = self.until_change();
            let no_browser = async {
                until_failed(opener.as_mut()).await;
                Event::NoBrowser
            };
            (answer, change, no_browser).race().await
        };
        self.loopback = loopback;
        self.opener = opener;
        event
    }

    /// Ask the server again and again until the request is closed, and at once when it is gone from
    /// the file: another run has finished it, or the file has to have it again. A run that has no
    /// port tries to get it, since the one that had it can be gone.
    async fn until_change(&mut self) -> Event {
        loop {
            for _ in 0..LOOKS_PER_QUESTION {
                sleep(LOOK).await;
                if !self.listens
                    && let Some(loopback) = self.flow.listen_again(&self.request, false).await
                {
                    return Event::Port(loopback);
                }
                let is_there = self.flow.pending.all().await.map_or(true, |requests| {
                    requests
                        .iter()
                        .any(|request| request.request == self.request.request)
                });
                if !is_there {
                    break;
                }
            }
            if let Some(closed) = self.look().await {
                return Event::Closed(closed);
            }
            let is_short = self
                .cut
                .is_some_and(|cut| cut.timestamp() < self.view.end.timestamp());
            if self.owes || is_short || self.view.listener.is_none() {
                self.promise().await;
            }
        }
    }

    /// The request as the server has it now, if that says that it is closed. A server that does not
    /// answer changes nothing.
    async fn look(&mut self) -> Option<Closed> {
        match self.flow.standing(&self.request).await {
            Ok(Standing::Open(view)) => {
                self.view = view;
                None
            },
            Ok(Standing::Closed(closed)) => Some(closed),
            Err(_) => None,
        }
    }

    /// Say that this run listens, for as long as it waits. Each promise sends the browser once, and
    /// without one the page shows a code to copy, so one that fails is made again after the next look.
    pub async fn promise(&mut self) {
        if !self.listens {
            return;
        }
        let limits = &self.flow.init.limits;
        let seconds = limits.wait().map_or(MAX_LISTEN, |deadline| {
            let left = deadline.saturating_duration_since(Instant::now());
            u16::try_from(left.as_secs()).map_or(MAX_LISTEN, |left| left.min(MAX_LISTEN))
        });
        let promise = self.flow.listen(&self.request, seconds);
        let promise = before(Some(limits.call()), promise).await;
        self.owes = !matches!(promise, Some(Ok(_)));
        if let Some(Ok(Some(promise))) = promise {
            let is_cut = promise.until.timestamp() >= self.view.end.timestamp();
            self.cut = is_cut.then_some(promise.until);
        }
    }

    /// Say that this run listens no longer.
    pub async fn unlisten(&mut self) {
        if self.listens {
            let end = self.last_words();
            let _ignored = before(Some(end), self.flow.listen(&self.request, 0)).await;
        }
    }

    /// When the calls end that a run makes once it waits no longer.
    fn last_words(&mut self) -> Instant {
        let limits = &self.flow.init.limits;
        *self.last_words.get_or_insert_with(|| limits.call())
    }
}

/// What a run that waits hears of first.
enum Event {
    Answer(Result<OAuthCode, LoopbackError>),
    Closed(Closed),
    /// The port of the request is free, and now this run's.
    Port(Loopback),
    NoBrowser,
}

async fn until(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        sleep_until(deadline).await;
    } else {
        pending::<()>().await;
    }
}

/// Wait until the opener ends with a failure. One that opened the page says nothing more.
async fn until_failed(opener: Option<&mut Child>) {
    if let Some(opener) = opener
        && !opener.wait().await.is_ok_and(|status| status.success())
    {
        return;
    }
    pending::<()>().await;
}
