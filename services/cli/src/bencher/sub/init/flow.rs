//! The way from a request to its approval, and from the approval to the setup of one checkout at one
//! server.

use bencher_json::{
    DateTime, JsonOAuthListener, JsonOAuthSetup, JsonSetupProposal, OAuthAuthorizationUuid,
    OAuthCode, OAuthListenSeconds, OAuthSetupState, PROD_BENCHER_API_URL, ProjectResourceId,
    ProjectUuid,
};
use futures_concurrency::future::Join as _;
use tokio::time::{Duration, Instant, sleep};
use url::Url;

use super::{
    Checkout,
    command::{COMMAND, Init},
    error::{InitError, Others},
    output::{self, Access, Commands, Said, Waits, WorkflowProject, approve, waiting},
    pending::{PendingRequest, PendingRequests},
    signed_in::SignedIn,
    waiting::Waiting,
};
use crate::{
    auth::{
        AuthError, HostSignIn, Kept, OAuth, OAuthError, Pkce, SignIn, browser,
        loopback::Loopback,
        now,
        oauth::{AuthorizeRequest, device, random_secret},
        session::{before, code_page, console, server_version},
    },
    bencher::{
        BackendError,
        sub::{CI_ACCESS_VERSION, is_at_least},
    },
    cli_eprintln,
};

/// How often a run that waits looks for what another run on this machine has done.
pub const LOOK: Duration = Duration::from_secs(1);
/// How many looks another run has to store the sign-in of a code that the server has taken.
const LOOKS_FOR_SIGN_IN: u32 = 5;
/// How many looks another run has to say that it listens.
const LOOKS_FOR_LISTENER: u32 = 3;

/// The setup of one checkout at one server.
pub struct Flow<'i> {
    pub init: &'i Init,
    pub oauth: OAuth,
    pub pending: PendingRequests,
    pub checkout: Checkout,
    pub commands: Commands,
}

/// A request as the server has it.
pub enum Standing {
    Open(View),
    Closed(Closed),
}

#[derive(Clone, Copy)]
pub struct View {
    pub state: OAuthSetupState,
    pub end: DateTime,
    pub listener: Option<JsonOAuthListener>,
}

#[derive(Clone, Copy)]
pub enum Closed {
    Denied,
    /// It ended, or the server does not have it any more.
    Ended,
    Redeemed(Redemption),
}

/// How a setup was finished whose sign-in this run does not have.
#[derive(Clone, Copy)]
pub struct Redemption {
    pub project: Option<ProjectUuid>,
    pub end: DateTime,
}

/// A request whose answer is lost. The next request names the project that it made.
pub struct Lost {
    request: PendingRequest,
    redemption: Redemption,
}

/// A request in the file, and how it stands at the server. What the server does not say counts as
/// open.
pub struct Asked {
    pub request: PendingRequest,
    pub state: Option<OAuthSetupState>,
    /// The end of the code of its newest approval, in seconds since the Unix epoch.
    pub code: Option<i64>,
}

/// What a run goes on with.
enum Next {
    /// The request of this checkout, which is open.
    Open(Box<(PendingRequest, View, Option<Loopback>)>),
    Said(Box<Said>),
    Lost(Box<Lost>),
}

/// How the wait for an approval went on.
pub enum Outcome {
    Said(Box<Said>),
    /// The code was taken, and its answer is lost.
    Lost(Redemption),
    /// No browser started.
    NoBrowser,
}

/// What became of a code.
pub enum Exchanged {
    Said(Box<Said>),
    /// This run did not send it, since another one has.
    SentBefore,
    /// The server may have taken it all the same.
    Failed(OAuthError),
}

impl<'i> Flow<'i> {
    pub fn new(init: &'i Init, oauth: OAuth, checkout: Checkout) -> Self {
        Self {
            init,
            commands: Commands::new(&init.client.host, oauth.host_key()),
            oauth,
            pending: PendingRequests::new(),
            checkout,
        }
    }

    /// The project that the command names.
    fn project(&self) -> Option<&ProjectResourceId> {
        self.checkout.proposal.project.as_ref()
    }

    /// The command of this run.
    pub fn again(&self) -> String {
        let project = self.project().map(ToString::to_string);
        self.commands.init(project.as_deref())
    }

    /// The setup of this checkout, if the stored sign-in finds one that no approval would change.
    pub async fn set_up_already(&self) -> Result<Option<Said>, InitError> {
        let signed_in = match self.signed_in().await {
            Ok(Some(signed_in)) => signed_in,
            Ok(None) => return Ok(None),
            Err(err) => {
                cli_eprintln!("Warning: {err}. Going on without the stored sign-in.");
                return Ok(None);
            },
        };
        let said = match self.in_time(Box::pin(signed_in.set_up_already())).await? {
            // One that has ended counts as none
            Err(InitError::Backend(BackendError::Auth(AuthError::Ended { .. }))) => {
                return Ok(None);
            },
            said => said?,
        };
        Ok(match said {
            Some(said) if said.is_ready() => Some(match self.closed_request().await {
                Some(request) => said.of_request(request),
                None => said,
            }),
            said => said,
        })
    }

    /// The request of a setup that is there, which a run has left that was stopped before it could
    /// say so. One that is open stays.
    async fn closed_request(&self) -> Option<OAuthAuthorizationUuid> {
        let request = self.own_request(&[]).await.ok()??;
        let standing = before(Some(self.init.limits.call()), self.standing(&request)).await?;
        matches!(standing, Ok(Standing::Closed(_))).then_some(request.request)
    }

    /// What `future` gives, if it comes while the run still has time to start a request.
    async fn in_time<F>(&self, future: F) -> Result<F::Output, OAuthError>
    where
        F: Future,
    {
        before(self.init.limits.start(), future)
            .await
            .ok_or_else(|| self.oauth.no_answer())
    }

    async fn signed_in(&self) -> Result<Option<SignedIn<'_>>, AuthError> {
        SignedIn::load(
            &self.init.client,
            &self.oauth,
            &self.checkout,
            &self.commands,
            self.init.limits,
        )
        .await
    }

    /// The setup of the project that an approval has made, as the stored sign-in reads it.
    async fn set_up_now(&self, project: ProjectUuid) -> Result<Option<Said>, InitError> {
        match self.signed_in().await? {
            Some(signed_in) => signed_in.set_up_now(project).await,
            None => Ok(None),
        }
    }

    /// Get an approval, from the request that waits for this checkout or from a new one. `lost` is the
    /// request that a new one takes the place of. A run starts 1 such at most, and none when its wait
    /// is over, so a server that is wrong opens no page after another.
    pub async fn approval(&self, mut lost: Option<Lost>) -> Result<Said, InitError> {
        let mut no_browser = self.init.no_browser;
        let mut closed = lost
            .iter()
            .map(|lost| lost.request.request)
            .collect::<Vec<_>>();
        loop {
            let made = lost.as_ref().and_then(|lost| lost.redemption.project);
            let next = Box::pin(self.next(made, no_browser, &mut closed));
            let next = match (self.in_time(next).await, &lost) {
                (Ok(next), _) => next?,
                (Err(_), Some(lost)) => return Ok(self.stop_after(lost).await),
                (Err(err), None) => return Err(err.into()),
            };
            let now_lost = match next {
                Next::Said(said) => return Ok(*said),
                Next::Lost(lost) => *lost,
                Next::Open(open) => {
                    let (request, view, loopback) = *open;
                    let waited = self
                        .wait(request.clone(), view, loopback, no_browser)
                        .await?;
                    match waited {
                        Outcome::Said(said) => return Ok(*said),
                        Outcome::NoBrowser => {
                            closed.push(request.request);
                            no_browser = true;
                            continue;
                        },
                        Outcome::Lost(redemption) => {
                            let lost = Lost {
                                request,
                                redemption,
                            };
                            if self.init.limits.is_over() {
                                return Ok(self.stop_after(&lost).await);
                            }
                            lost
                        },
                    }
                },
            };
            closed.push(now_lost.request.request);
            if lost.replace(now_lost).is_some() {
                return Err(InitError::LostAgain {
                    host: self.oauth.host_key().to_owned(),
                });
            }
        }
    }

    /// The request that waits for this checkout, or a new one. One that is closed is added to
    /// `closed`. Another run, or the person, can close a new one before this run looks at it.
    async fn next(
        &self,
        made: Option<ProjectUuid>,
        no_browser: bool,
        closed: &mut Vec<OAuthAuthorizationUuid>,
    ) -> Result<Next, InitError> {
        let mut started = 0;
        loop {
            let (request, loopback) = if let Some(request) = self.own_request(closed).await? {
                (request, None)
            } else if let Some((request, loopback)) = self.start(made, no_browser, closed).await? {
                started += 1;
                (request, Some(loopback))
            } else {
                // Another run has started one meanwhile
                continue;
            };
            let is_new = loopback.is_some();
            match self.look(&request, is_new).await? {
                Standing::Open(view) => {
                    let loopback = match loopback {
                        Some(loopback) => loopback,
                        None => self.listen_again(&request, no_browser).await,
                    };
                    return Ok(Next::Open(Box::new((request, view, loopback))));
                },
                Standing::Closed(Closed::Denied) => return Err(self.denied(&request).await?),
                Standing::Closed(Closed::Ended) => {
                    // Nobody ends 2 in a row, so the server does not keep them
                    if is_new && started > 1 {
                        self.pending.remove(request.request).await?;
                        return Err(InitError::NotOpen {
                            host: self.oauth.host_key().to_owned(),
                        });
                    }
                    closed.push(request.request);
                },
                Standing::Closed(Closed::Redeemed(redemption)) => {
                    let said = self.redeemed(&request, redemption.project).await?;
                    return Ok(if let Some(said) = said {
                        Next::Said(Box::new(said))
                    } else {
                        Next::Lost(Box::new(Lost {
                            request,
                            redemption,
                        }))
                    });
                },
            }
        }
    }

    /// The request that waits for this checkout and its project, unless it is one of `closed`.
    async fn own_request(
        &self,
        closed: &[OAuthAuthorizationUuid],
    ) -> Result<Option<PendingRequest>, InitError> {
        let requests = self.pending.all().await?;
        Ok(requests.into_iter().rfind(|request| {
            request.is_of(self.oauth.host_key(), &self.checkout)
                && request.project.as_ref() == self.project()
                && !closed.contains(&request.request)
        }))
    }

    /// The request of this checkout that a code can be for. The page does not name the project of a
    /// request, so with several, it is the one that was approved last.
    pub fn approved<'a>(&self, requests: &'a [Asked], code: &str) -> Option<&'a PendingRequest> {
        let is_any_open = requests.iter().any(Asked::is_open);
        let own = requests.iter().filter(|asked| {
            asked.can_take(code, is_any_open)
                && asked.request.is_of(self.oauth.host_key(), &self.checkout)
                && self
                    .project()
                    .is_none_or(|project| asked.request.project.as_ref() == Some(project))
        });
        // The last one of those that are equal
        own.max_by_key(|asked| asked.code)
            .map(|asked| &asked.request)
    }

    /// The end of the request and its setup, or none if the server does not have it any more.
    async fn setup_of(
        &self,
        request: &PendingRequest,
    ) -> Result<Option<(DateTime, JsonOAuthSetup)>, OAuthError> {
        let authorization = self.oauth.authorization(request.request).await?;
        Ok(authorization
            .and_then(|authorization| Some((authorization.expiration, authorization.setup?))))
    }

    /// The request as the server has it now. The file then has one that is open, with its end.
    pub async fn standing(&self, request: &PendingRequest) -> Result<Standing, InitError> {
        let setup = self.setup_of(request).await?;
        self.stands(request, setup).await
    }

    /// How the request stands by what the server has of it: the request's end and its setup.
    async fn stands(
        &self,
        request: &PendingRequest,
        setup: Option<(DateTime, JsonOAuthSetup)>,
    ) -> Result<Standing, InitError> {
        let Some((end, setup)) = setup else {
            return Ok(Standing::Closed(Closed::Ended));
        };
        let JsonOAuthSetup {
            state,
            listener,
            project,
            ..
        } = setup;
        Ok(Standing::Closed(match state {
            OAuthSetupState::Denied => Closed::Denied,
            OAuthSetupState::Ended => Closed::Ended,
            OAuthSetupState::Redeemed => Closed::Redeemed(Redemption { project, end }),
            OAuthSetupState::Pending | OAuthSetupState::Checkout | OAuthSetupState::Approved => {
                self.pending.keep_open(request, end).await?;
                return Ok(Standing::Open(View {
                    state,
                    end,
                    listener,
                }));
            },
        }))
    }

    /// The request as the server has it, which is asked again while it is away. A new one goes from the
    /// file if nobody can read what the server says of it, and it stays there for the next run while the
    /// server cannot be reached.
    async fn look(&self, request: &PendingRequest, is_new: bool) -> Result<Standing, InitError> {
        match self.oauth.patiently(|| self.setup_of(request)).await {
            Ok(setup) => self.stands(request, setup).await,
            Err(err) => {
                if is_new && !err.is_unreachable() {
                    self.pending.remove(request.request).await?;
                }
                Err(err.into())
            },
        }
    }

    /// Ask for a new request, and keep it before anybody can open its page. None if another run on
    /// this machine has started one for the same checkout.
    async fn start(
        &self,
        made: Option<ProjectUuid>,
        no_browser: bool,
        closed: &[OAuthAuthorizationUuid],
    ) -> Result<Option<(PendingRequest, Option<Loopback>)>, InitError> {
        let metadata = self.oauth.metadata().await?;
        let host = self.oauth.host_key().to_owned();
        // A server can take a setup before its Console has the page that approves one
        if !(metadata.setup_supported
            && is_at_least(
                &server_version(&self.init.client).await?,
                &CI_ACCESS_VERSION,
            ))
        {
            return Err(older_server(&self.init.client.host, host));
        }
        let console = console(&self.init.client).await?;
        // Another run waits for this lock, so only calls that nothing repeats come while it is held
        let _lock = self
            .pending
            .lock_start(&host, &self.checkout, self.project())
            .await?;
        if self.own_request(closed).await?.is_some() {
            return Ok(None);
        }
        let pkce = Pkce::new()?;
        let state = random_secret()?;
        let loopback = if !no_browser && browser::is_there() {
            Loopback::bind_to_keep(COMMAND).await.ok()
        } else {
            None
        };
        let redirect_uri = loopback.as_ref().map_or_else(
            || code_page(&console),
            |loopback| loopback.redirect_uri().to_owned(),
        );
        let proposal = self.proposal(made);
        let setup = serde_json::to_string(&proposal).map_err(InitError::Serialize)?;
        let device = device(&gethostname::gethostname().to_string_lossy())?;
        let authorize = AuthorizeRequest {
            redirect_uri: &redirect_uri,
            pkce: &pkce,
            state: &state,
            device: &device,
            admin: false,
            setup: Some(&setup),
        };
        let approve_url = self.oauth.authorize(&authorize, &console).await?;
        let request = PendingRequest {
            repository: self.checkout.repository().cloned(),
            root: self.checkout.root_name(),
            project: self.project().cloned(),
            request: self.oauth.request(&approve_url)?,
            approve_url,
            redirect_uri,
            state,
            verifier: pkce.verifier,
            iss_supported: metadata.iss_supported,
            expires_at: now(),
            opened: false,
            sent: Vec::new(),
            host,
        };
        self.pending.insert(request.clone()).await?;
        let loopback = loopback.map(|loopback| loopback.landing(landing(&request)));
        Ok(Some((request, loopback)))
    }

    /// The proposal, which names the project that a lost answer was for in place of the one that the
    /// command names.
    fn proposal(&self, made: Option<ProjectUuid>) -> JsonSetupProposal {
        let mut proposal = self.checkout.proposal.clone();
        if let Some(made) = made {
            proposal.project = Some(ProjectResourceId::Uuid(made));
            super::fit(&mut proposal);
        }
        proposal
    }

    /// Listen on the port of a request that is open. None if the port is taken, if the request goes
    /// to the page that shows a code, if the person asks for that, or if this run has no use for it.
    pub async fn listen_again(
        &self,
        request: &PendingRequest,
        no_browser: bool,
    ) -> Option<Loopback> {
        if no_browser || (self.init.limits.is_brief() && request.opened) {
            return None;
        }
        let loopback = Loopback::bind_again(COMMAND, &request.redirect_uri).await?;
        Some(loopback.landing(landing(request)))
    }

    /// Wait for the approval of the request until it is closed or until this run has waited enough,
    /// and say that this run listens for as long as it does.
    async fn wait(
        &self,
        request: PendingRequest,
        view: View,
        loopback: Option<Loopback>,
        no_browser: bool,
    ) -> Result<Outcome, InitError> {
        let limits = &self.init.limits;
        if no_browser || !Loopback::is_for(&request.redirect_uri) {
            return Ok(self.approve(&request, view, limits.call()).await.into());
        }
        let is_brief = limits.is_brief();
        // The port is taken: by another run of this command, or else by any other program
        if loopback.is_none()
            && !is_brief
            && before(limits.wait(), self.is_heard(&request)).await == Some(false)
        {
            return Ok(self.approve(&request, view, limits.call()).await.into());
        }
        // Another run that has the port opens the page itself
        let opens = loopback.is_some() && !request.opened;
        let mut waiting = Waiting::new(self, request, view, loopback.filter(|_| !is_brief));
        waiting.promise().await;
        if opens {
            if !waiting.open().await? {
                return Ok(Outcome::NoBrowser);
            }
        } else {
            let approve_url = &waiting.request.approve_url;
            cli_eprintln!("The setup waits for an approval on this page:\n\n    {approve_url}\n");
        }
        if is_brief {
            return Ok(self
                .stop(&waiting.request, waiting.view, limits.call())
                .await
                .into());
        }
        let waited = waiting.until_closed().await;
        let is_ready = matches!(&waited, Ok(Outcome::Said(said)) if said.is_ready());
        if !is_ready {
            waiting.unlisten().await;
        }
        waited
    }

    /// Whether another run listens for the answer to the request. One that has just begun gets the
    /// time to say so.
    async fn is_heard(&self, request: &PendingRequest) -> bool {
        for look in 0..LOOKS_FOR_LISTENER {
            if look > 0 {
                sleep(LOOK).await;
            }
            match self.standing(request).await {
                Ok(Standing::Open(View { listener: None, .. })) | Err(_) => {},
                Ok(Standing::Open(_) | Standing::Closed(_)) => return true,
            }
        }
        false
    }

    /// Say for how long this run listens.
    pub async fn listen(
        &self,
        request: &PendingRequest,
        seconds: u16,
    ) -> Result<Option<JsonOAuthListener>, OAuthError> {
        let Ok(seconds) = OAuthListenSeconds::try_from(seconds) else {
            return Ok(None);
        };
        self.oauth.listen(request.request, seconds).await
    }

    /// This run waits no longer. It asks until `end` for what it says.
    pub async fn stop(&self, request: &PendingRequest, view: View, end: Instant) -> Said {
        let workflow_projects = self.workflow_projects(end).await;
        let project = self.project().map(ToString::to_string);
        let next = waiting(&self.commands, project.as_deref(), &workflow_projects);
        let waits = self.waits(request, view, workflow_projects, next);
        Said::Waiting(waits)
    }

    /// This run has no time for another request, so the next one starts it.
    async fn stop_after(&self, lost: &Lost) -> Said {
        let Lost {
            request,
            redemption,
        } = lost;
        self.stop(request, redemption.view(), self.init.limits.call())
            .await
    }

    /// Somebody has to open the page, and to give its code to the next run.
    pub async fn approve(&self, request: &PendingRequest, view: View, end: Instant) -> Said {
        let approve_url = &request.approve_url;
        cli_eprintln!("Open this page in a browser to approve the setup:\n\n    {approve_url}\n");
        let workflow_projects = self.workflow_projects(end).await;
        let project = self.project().map(ToString::to_string);
        let next = approve(&self.commands, project.as_deref(), &workflow_projects);
        let waits = self.waits(request, view, workflow_projects, next);
        Said::Approve(waits)
    }

    fn waits(
        &self,
        request: &PendingRequest,
        view: View,
        workflow_projects: Vec<WorkflowProject>,
        next: output::Next,
    ) -> Waits {
        Waits {
            host: self.commands.host().to_owned(),
            repository: self.checkout.repository().cloned(),
            request: view.state,
            approve_url: request.approve_url.clone(),
            expires_at: view.end,
            workflow_projects,
            next,
        }
    }

    /// Whether the person can manage each project that the workflows name. The answer is the same
    /// for a project that is not theirs and for one that does not exist, and nobody knows it when the
    /// server has not said it by `end`.
    async fn workflow_projects(&self, end: Instant) -> Vec<WorkflowProject> {
        let projects = &self.checkout.proposal.workflow_projects;
        if projects.is_empty() {
            return Vec::new();
        }
        let client = self.init.client.clone().into_builder().attempts(1).build();
        let signed_in = SignedIn::load(
            &client,
            &self.oauth,
            &self.checkout,
            &self.commands,
            self.init.limits,
        )
        .await
        .ok()
        .flatten();
        projects
            .iter()
            .map(async |project| WorkflowProject {
                project: project.clone(),
                access: match &signed_in {
                    Some(signed_in) => before(Some(end), signed_in.access(project))
                        .await
                        .unwrap_or(Access::Unknown),
                    None => Access::Unknown,
                },
            })
            .collect::<Vec<_>>()
            .join()
            .await
    }

    /// Exchange the code, once and for all, and store the sign-in that it gives. The request stays in
    /// the file until its setup is printed: a run that is stopped before that leaves nothing else
    /// that names the project of a checkout with no remote.
    pub async fn exchange(
        &self,
        request: &PendingRequest,
        code: &OAuthCode,
    ) -> Result<Exchanged, InitError> {
        if !self.pending.claim_code(request.request, code).await? {
            return Ok(Exchanged::SentBefore);
        }
        let end = self.init.limits.finish();
        let pkce = Pkce::from_verifier(request.verifier.clone());
        let tokens = self.oauth.exchange(code, &request.redirect_uri, &pkce);
        let tokens = before(end, tokens)
            .await
            .unwrap_or_else(|| Err(self.oauth.no_answer()));
        let tokens = match tokens {
            Ok(tokens) => tokens,
            Err(err @ OAuthError::SetupRefused { .. }) => {
                return Err(InitError::Refused {
                    err,
                    approve_url: Box::new(request.approve_url.clone()),
                });
            },
            Err(err) => return Ok(Exchanged::Failed(err)),
        };
        let project = tokens.project();
        let Kept {
            user,
            sign_in,
            previous,
        } = Kept::keep(&self.init.client, &self.oauth, tokens, end).await?;
        let host = self.oauth.host_key();
        cli_eprintln!("Signed in to {host} as {} ({})", user.name, user.slug);
        if previous.iter().any(SignIn::is_admin) {
            cli_eprintln!(
                "Warning: this sign-in takes the place of one with server admin. Run `bencher auth login --admin` to get that back."
            );
        }
        let project = project.ok_or_else(|| InitError::NoProject {
            host: host.to_owned(),
        })?;
        // By now the stored sign-in can be another person's
        let signed_in = SignedIn::new(
            &self.init.client,
            HostSignIn::new(self.oauth.clone(), sign_in),
            &self.checkout,
            &self.commands,
            self.init.limits,
        )
        .await;
        let said = before(end, signed_in.set_up_now(project))
            .await
            .unwrap_or_else(|| Err(self.oauth.no_answer().into()))
            .map_err(|err| {
                // The setup was read, and the error says itself what to do
                if matches!(err, InitError::CannotRun { .. }) {
                    return err;
                }
                InitError::Unread {
                    err: Box::new(err),
                    command: self.commands.init(Some(&project.to_string())),
                }
            })?
            .ok_or_else(|| InitError::NoProject {
                host: host.to_owned(),
            })?;
        Ok(Exchanged::Said(Box::new(said.of_request(request.request))))
    }

    /// Finish the setup of the request with the code that its page showed.
    pub async fn redeem(&self, request: &PendingRequest, code: &str) -> Result<Said, InitError> {
        let refused = async || InitError::Code {
            approve_url: Box::new(request.approve_url.clone()),
            others: self.others(request).await,
        };
        // No text that is not a code goes to the server
        let why = if let Ok(code) = code.trim().parse() {
            match self.exchange(request, &code).await? {
                Exchanged::Said(said) => return Ok(*said),
                Exchanged::SentBefore => {
                    self.until_answered(request).await;
                    refused().await
                },
                Exchanged::Failed(OAuthError::Refused { .. }) => refused().await,
                Exchanged::Failed(err) => err.into(),
            }
        } else {
            refused().await
        };
        match self.standing(request).await {
            Ok(Standing::Open(_)) | Err(_) => Err(why),
            Ok(Standing::Closed(closed)) => {
                let ended = before(self.init.limits.finish(), self.end(request, closed)).await;
                match ended.transpose()? {
                    Some(Outcome::Said(said)) => Ok(*said),
                    Some(Outcome::Lost(redemption)) => {
                        let lost = Lost {
                            request: request.clone(),
                            redemption,
                        };
                        self.approval(Some(lost)).await
                    },
                    Some(Outcome::NoBrowser) | None => Err(why),
                }
            },
        }
    }

    /// The other setups of the repository that wait, when the command does not say which one its code
    /// is for.
    async fn others(&self, request: &PendingRequest) -> Others {
        if self.init.project.is_some() {
            return Others::default();
        }
        let requests = self.pending.all().await.unwrap_or_default();
        let others = requests.into_iter().filter(|other| {
            other.request != request.request && other.is_of(self.oauth.host_key(), &self.checkout)
        });
        Others(others.map(|other| other.project).collect())
    }

    /// Give the run that has sent the code the time to get its answer.
    async fn until_answered(&self, request: &PendingRequest) {
        let until = Instant::now() + self.init.client.timeout;
        while Instant::now() < until {
            if !matches!(self.standing(request).await, Ok(Standing::Open(_))) {
                return;
            }
            sleep(LOOK).await;
        }
    }

    /// The request that this run waited for is closed.
    pub async fn end(
        &self,
        request: &PendingRequest,
        closed: Closed,
    ) -> Result<Outcome, InitError> {
        match closed {
            Closed::Denied => Err(self.denied(request).await?),
            Closed::Ended => {
                self.pending.remove(request.request).await?;
                Err(InitError::Ended)
            },
            Closed::Redeemed(redemption) => Ok(self
                .redeemed(request, redemption.project)
                .await?
                .map_or(Outcome::Lost(redemption), Into::into)),
        }
    }

    async fn denied(&self, request: &PendingRequest) -> Result<InitError, InitError> {
        self.pending.remove(request.request).await?;
        Ok(InitError::Denied)
    }

    /// The server has taken a code. The run that sent it may still store the sign-in: it gets a
    /// few seconds, and then its answer counts as lost.
    async fn redeemed(
        &self,
        request: &PendingRequest,
        project: Option<ProjectUuid>,
    ) -> Result<Option<Said>, InitError> {
        let Some(project) = project else {
            return Ok(None);
        };
        for look in 0..=LOOKS_FOR_SIGN_IN {
            if look > 0 {
                sleep(LOOK).await;
            }
            match self.set_up_now(project).await {
                Ok(Some(said)) => return Ok(Some(said.of_request(request.request))),
                // The sign-in from before, which another one takes the place of
                Ok(None)
                | Err(
                    InitError::Auth(_)
                    | InitError::Backend(BackendError::Auth(
                        AuthError::Ended { .. } | AuthError::OtherUser { .. },
                    )),
                ) => {},
                Err(err) => return Err(err),
            }
        }
        Ok(None)
    }
}

impl Asked {
    /// Ask the server about each request when there are several, until `end`. One alone is the one.
    pub async fn each(oauth: &OAuth, requests: Vec<PendingRequest>, end: Instant) -> Vec<Self> {
        let is_one = requests.len() == 1;
        requests
            .into_iter()
            .map(async |request| {
                let (mut state, mut code) = (None, None);
                if !is_one
                    && let Some(Ok(authorization)) =
                        before(Some(end), oauth.authorization(request.request)).await
                {
                    let setup = authorization.and_then(|authorization| authorization.setup);
                    state = Some(
                        setup
                            .as_ref()
                            .map_or(OAuthSetupState::Ended, |setup| setup.state),
                    );
                    code = setup
                        .and_then(|setup| setup.code_expiration)
                        .map(|code| code.timestamp());
                }
                Self {
                    request,
                    state,
                    code,
                }
            })
            .collect::<Vec<_>>()
            .join()
            .await
    }

    pub fn is_open(&self) -> bool {
        self.state.is_none_or(is_open)
    }

    /// Whether the code can be for the request. One that is redeemed takes no other code than its
    /// own, and neither does one that was denied or that ended while another request of the server
    /// waits. With none that waits, it takes the code, so that the person hears how it ended.
    fn can_take(&self, code: &str, is_any_open: bool) -> bool {
        self.is_open()
            || self.request.has_sent(code)
            || (!is_any_open && self.state != Some(OAuthSetupState::Redeemed))
    }
}

impl Redemption {
    pub fn view(&self) -> View {
        View {
            state: OAuthSetupState::Redeemed,
            end: self.end,
            listener: None,
        }
    }
}

impl From<Said> for Outcome {
    fn from(said: Said) -> Self {
        Self::Said(Box::new(said))
    }
}

/// The refusal to start a setup at a server that cannot finish one.
fn older_server(host: &Url, host_key: String) -> InitError {
    if *host == *PROD_BENCHER_API_URL {
        InitError::OlderCloud
    } else {
        InitError::OlderServer { host: host_key }
    }
}

fn is_open(state: OAuthSetupState) -> bool {
    match state {
        OAuthSetupState::Pending | OAuthSetupState::Checkout | OAuthSetupState::Approved => true,
        OAuthSetupState::Redeemed | OAuthSetupState::Denied | OAuthSetupState::Ended => false,
    }
}

/// The setup page of the console that has the approval page, which is where the browser goes from
/// here. Its address holds no code.
fn landing(request: &PendingRequest) -> Url {
    const APPROVAL: &str = "/auth/authorize";
    const SETUP: &str = "/console/setup";
    let mut url = request.approve_url.clone();
    let base = url.path().strip_suffix(APPROVAL).unwrap_or_default();
    let path = format!("{base}{SETUP}");
    url.set_path(&path);
    url.set_query(Some(&format!("request={}", request.request)));
    url
}

#[cfg(test)]
mod tests {
    use bencher_json::{JsonSetupProposal, ProjectResourceId, ProjectUuid};
    use clap::Parser as _;
    use serde_json::json;

    use super::{Checkout, Flow, Init, older_server};
    use crate::{
        auth::OAuth,
        parser::{CliBencher, CliSub},
    };

    /// A proposal of 8 repositories, the last one with a name of this length.
    fn proposal(length: usize) -> JsonSetupProposal {
        let repositories = (0..8)
            .map(|at| {
                let name = "w".repeat(if at == 7 { length } else { 450 });
                json!({
                    "repository": format!("https://git.example.com/{at}/{name}"),
                    "remotes": [format!("r{at}")],
                })
            })
            .collect::<Vec<_>>();
        let proposal = json!({
            "repositories": repositories,
            "name": "widgets",
            "workflow_projects": [],
        });
        serde_json::from_value(proposal).unwrap()
    }

    fn length(proposal: &JsonSetupProposal) -> usize {
        serde_json::to_string(proposal).unwrap().len()
    }

    // Kills a person who is told to upgrade Bencher Cloud, and one who waits for a server of their own.
    #[test]
    fn an_older_server_says_who_can_change_it() {
        for (host, words) in [
            ("https://api.bencher.dev", "Bencher Cloud is about to get"),
            (
                "https://api.acme.dev",
                "The server at https://api.acme.dev cannot",
            ),
        ] {
            let err = older_server(&host.parse().unwrap(), host.to_owned()).to_string();
            assert!(err.starts_with(words), "{err}");
        }
    }

    // Kills a request after a lost answer that the server refuses, since the project that it names
    // makes it too long.
    #[test]
    fn a_proposal_has_room_for_the_project_that_was_made() {
        let CliSub::Init(init) = CliBencher::try_parse_from(["bencher", "init"]).unwrap().sub
        else {
            panic!("another command");
        };
        let init: Init = (*init).try_into().unwrap();
        let oauth = OAuth::new(&init.client).unwrap();
        let full = proposal(1 + JsonSetupProposal::MAX_LEN - length(&proposal(1)));
        assert_eq!(length(&full), JsonSetupProposal::MAX_LEN);
        let checkout = Checkout {
            root: "/home/ada/widgets".into(),
            proposal: full.clone(),
            default_branches: vec![None; 8],
        };
        let flow = Flow::new(&init, oauth, checkout);
        assert_eq!(flow.proposal(None), full);
        let made = ProjectUuid::new();
        let again = flow.proposal(Some(made));
        assert_eq!(again.project, Some(ProjectResourceId::Uuid(made)));
        assert!(length(&again) <= JsonSetupProposal::MAX_LEN);
        assert_eq!(again.repositories, full.repositories[..7]);
    }
}
