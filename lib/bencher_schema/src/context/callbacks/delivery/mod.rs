use std::{sync::Arc, time::Duration};

#[cfg(feature = "sentry")]
use bencher_callback::CallbackHost;
use bencher_callback::{
    CallbackAttempt, CallbackBlock, CallbackCredential, CallbackFailure, CallbackFinish,
    CallbackKey, CallbackRequest, CallbackSender, RateLimit, SealedRequest, error_chain,
};
use bencher_github_client::{GitHubApiError, GitHubApp, GitHubAppError, GitHubInstallationToken};
use bencher_json::{
    BENCHER_API_VERSION, BENCHER_URL, CallbackContext, Clock, DateTime, GitHubInstallationId,
    GitHubIssueNumber, GitHubRepositoryId, JobStatus, JobUuid, JsonNewCallback, JsonReport,
    OrganizationUuid, ProjectSlug, ProjectUuid, ResourceName,
    project::github::LinkedRepositoryReason,
    runner::{CALLBACK_JOB_STATUSES, JobCallbackState},
};
use bencher_license::Licensor;
use dashmap::DashMap;
#[cfg(feature = "sentry")]
use dashmap::Entry;
use diesel::{
    ExpressionMethods as _, NullableExpressionMethods as _, OptionalExtension as _, QueryDsl as _,
    RunQueryDsl as _, SelectableHelper as _,
    r2d2::{ConnectionManager, Pool, PooledConnection},
    result::QueryResult,
};
use http::{HeaderMap, StatusCode};
use slog::Logger;
use tokio::{
    sync::{Mutex, OwnedMutexGuard, Semaphore},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use url::Url;

#[cfg(feature = "sentry")]
use super::governor::Signal;
use super::{
    CallbackSchedule, CallbackSettings, GitHubPosts,
    governor::{Governor, Slot, rate_limit},
};
use crate::{
    context::{DbConnection, immediate_transaction},
    model::{
        project::{
            ProjectId,
            github_link::GitHubLinking,
            linked_repository::QueryLinkedRepository,
            report::{QueryReport, ReportMode},
        },
        runner::{CallbackOutcome, JobId, QueryJobCallback},
    },
    schema,
};

mod post;

pub(super) use post::advance;

const MAX_ATTEMPTS: i32 = 3;
/// How long after the end of its job a callback may still be sent.
const CALLBACK_LIFETIME: Duration = Duration::from_hours(24);
/// A report builds synchronously on a worker thread, so a burst of builds could take every worker.
const REPORT_BUILDS: usize = 2;
#[cfg(feature = "sentry")]
const ALARM_INTERVAL: Duration = Duration::from_hours(1);

/// What every delivery task shares.
pub(super) struct Delivery {
    connection: Arc<Mutex<DbConnection>>,
    /// Builds reports, so a report of any size never holds the writer.
    reader: Pool<ConnectionManager<DbConnection>>,
    key: CallbackKey,
    sender: Arc<dyn CallbackSender>,
    shutdown: CancellationToken,
    clock: Clock,
    /// Mints the token of every post.
    github: Option<PostApp>,
    /// Where a post's comment links to.
    console_url: Url,
    report_builds: Semaphore,
    schedule: CallbackSchedule,
    governor: Governor,
    /// A job's start and its post, one at a time.
    jobs: Locks<JobId>,
    /// The comment writes for a pull request, one at a time.
    pull_requests: Locks<(GitHubRepositoryId, GitHubIssueNumber)>,
    #[cfg(feature = "sentry")]
    alarms: Alarms<CallbackHost>,
    #[cfg(feature = "sentry")]
    post_alarms: Alarms<OrganizationUuid>,
}

/// A pending callback and the values its log lines name.
struct Claim {
    job_id: JobId,
    job_uuid: JobUuid,
    organization: OrganizationUuid,
    project_id: ProjectId,
    project: ProjectUuid,
    attempts: i32,
    claimed: Instant,
}

/// A claimed callback, with the credential that paces it and the end of its job.
struct Due {
    claim: Claim,
    credential: CallbackCredential,
    ended: DateTime,
}

/// A pending callback, with all that its request is made of.
struct Pending {
    claim: Claim,
    /// When the job ended.
    ended: DateTime,
    sealed: SealedRequest,
    context: CallbackContext,
    report: QueryReport,
}

/// Where preparing a request failed. Never the error itself: parsing an opened request can quote it.
#[derive(Debug, Clone, Copy, derive_more::Display)]
enum Unprepared {
    #[display("open")]
    Open,
    #[display("parse")]
    Parse,
    /// The report could not be read from the database.
    #[display("report")]
    Report,
    #[display("render")]
    Render,
    /// Shutdown cut the wait for a report build short, so the callback waits for the next start.
    #[display("shutdown")]
    Shutdown,
}

/// What one attempt means for the delivery.
enum Verdict {
    Delivered,
    Retry,
    Final(CallbackFailure),
}

impl Due {
    /// How much of its lifetime the callback has left at `now`, if any. A job that ended after `now`,
    /// as it seems to when the clock was set back, gives its callback one lifetime from its claim.
    fn left(&self, now: DateTime) -> Option<Duration> {
        let since_end = now.timestamp_millis() - self.ended.timestamp_millis();
        let age = Duration::from_millis(u64::try_from(since_end).unwrap_or_default())
            .max(self.claim.claimed.elapsed());
        CALLBACK_LIFETIME
            .checked_sub(age)
            .filter(|left| !left.is_zero())
    }
}

impl From<CallbackFinish> for CallbackOutcome {
    fn from(finish: CallbackFinish) -> Self {
        match finish {
            CallbackFinish::Delivered => Self::Delivered,
            CallbackFinish::Failed(_) => Self::Failed,
        }
    }
}

impl Unprepared {
    /// The failure that ends the callback, or none when a later start can still send it.
    fn failure(self) -> Option<CallbackFailure> {
        match self {
            Self::Open => Some(CallbackFailure::Open),
            Self::Parse | Self::Report | Self::Render => Some(CallbackFailure::Render),
            Self::Shutdown => None,
        }
    }
}

impl Delivery {
    pub(super) fn new(
        connection: Arc<Mutex<DbConnection>>,
        reader: Pool<ConnectionManager<DbConnection>>,
        key: CallbackKey,
        sender: Arc<dyn CallbackSender>,
        shutdown: CancellationToken,
        clock: Clock,
        CallbackSettings { github, schedule }: CallbackSettings,
    ) -> Self {
        let (github, console_url) = github.map_or_else(
            || (None, BENCHER_URL.clone()),
            |GitHubPosts {
                 app,
                 console_url,
                 licensor,
             }| (Some(PostApp { app, licensor }), console_url),
        );
        Self {
            connection,
            reader,
            key,
            sender,
            shutdown,
            clock,
            github,
            console_url,
            report_builds: Semaphore::new(REPORT_BUILDS),
            schedule,
            governor: Governor::new(schedule.spacing),
            jobs: Locks::default(),
            pull_requests: Locks::default(),
            #[cfg(feature = "sentry")]
            alarms: Alarms::default(),
            #[cfg(feature = "sentry")]
            post_alarms: Alarms::default(),
        }
    }

    pub(super) fn connection(&self) -> &Mutex<DbConnection> {
        &self.connection
    }

    /// Deliver a pending callback of a terminal job, then settle it. Each attempt reads the
    /// callback again, so a delivery that waits holds neither its request nor its report. Shutdown
    /// cuts a delivery short, and a callback within its lifetime stays pending for the next start.
    pub(super) async fn deliver(&self, log: &Logger, job_id: JobId) {
        let Some(mut due) = self.claim(log, job_id).await else {
            return;
        };
        while self.attempt(log, &mut due).await {}
    }

    /// The job's pending callback, if it has one that opens, and the credential that paces it.
    async fn claim(&self, log: &Logger, job_id: JobId) -> Option<Due> {
        let Pending {
            claim,
            ended,
            sealed,
            context: _,
            report: _,
        } = self.load(log, job_id, Instant::now()).await?;
        match self.open(&claim, &sealed) {
            Ok((callback, headers)) => {
                let credential =
                    CallbackCredential::of(claim.organization, callback.url(), &headers);
                Some(Due {
                    claim,
                    credential,
                    ended,
                })
            },
            Err(unprepared) => {
                self.unsent(log, &claim, unprepared).await;
                None
            },
        }
    }

    /// Settle a callback that no attempt sent, unless a later start can still send it.
    async fn unsent(&self, log: &Logger, claim: &Claim, unprepared: Unprepared) {
        if let Some(failure) = unprepared.failure() {
            slog::warn!(log, "Callback request not sent"; "job" => %claim.job_uuid, "stage" => %unprepared);
            self.finish(log, claim, CallbackFinish::Failed(failure))
                .await;
        }
    }

    /// The job's pending callback, if it has one and the job is terminal.
    async fn load(&self, log: &Logger, job_id: JobId, claimed: Instant) -> Option<Pending> {
        let row = schema::job_callback::table
            .inner_join(
                schema::job::table
                    .inner_join(schema::report::table.inner_join(
                        schema::project::table.inner_join(schema::organization::table),
                    )),
            )
            .filter(schema::job_callback::job_id.eq(job_id))
            .filter(schema::job_callback::state.eq(JobCallbackState::Pending))
            .filter(schema::job::status.eq_any(CALLBACK_JOB_STATUSES))
            .select((
                // A pending callback always holds its sealed request.
                schema::job_callback::request.assume_not_null(),
                schema::job_callback::attempts,
                schema::job::uuid,
                schema::job::status,
                schema::job::completed,
                schema::job::modified,
                QueryReport::as_select(),
                schema::project::id,
                schema::project::uuid,
                schema::project::name,
                schema::project::slug,
                schema::organization::uuid,
            ))
            .first::<(
                SealedRequest,
                i32,
                JobUuid,
                JobStatus,
                Option<DateTime>,
                DateTime,
                QueryReport,
                ProjectId,
                ProjectUuid,
                ResourceName,
                ProjectSlug,
                OrganizationUuid,
            )>(&mut *self.connection.lock().await)
            .optional();
        let (
            sealed,
            attempts,
            job_uuid,
            job_status,
            completed,
            modified,
            report,
            project_id,
            project_uuid,
            project_name,
            project_slug,
            organization,
        ) = match row {
            Ok(Some(row)) => row,
            Ok(None) => return None,
            Err(e) => {
                slog::error!(log, "Failed to load a job callback"; "job_id" => ?job_id, "error" => %e);
                return None;
            },
        };
        let claim = Claim {
            job_id,
            job_uuid,
            organization,
            project_id,
            project: project_uuid,
            attempts,
            claimed,
        };
        let context = CallbackContext {
            project_uuid,
            project_name,
            project_slug,
            report_uuid: report.uuid,
            job_uuid,
            job_status,
        };
        Some(Pending {
            claim,
            // Its last change is no earlier than its end.
            ended: completed.unwrap_or(modified),
            sealed,
            context,
            report,
        })
    }

    /// Open a stored callback, with the headers that it is sent with.
    fn open(
        &self,
        claim: &Claim,
        sealed: &SealedRequest,
    ) -> Result<(JsonNewCallback, HeaderMap), Unprepared> {
        let Ok(opened) = self.key.open(claim.job_uuid, sealed) else {
            return Err(Unprepared::Open);
        };
        // Deserializing validates the request again, so one stored before a stricter release fails here.
        let Ok(callback) = serde_json::from_slice::<JsonNewCallback>(&opened) else {
            return Err(Unprepared::Parse);
        };
        let Ok(headers) = callback.delivery_headers(BENCHER_API_VERSION) else {
            return Err(Unprepared::Parse);
        };
        Ok((callback, headers))
    }

    async fn prepare(&self, log: &Logger, pending: Pending) -> Result<CallbackRequest, Unprepared> {
        let Pending {
            claim,
            ended: _,
            sealed,
            context,
            report,
        } = pending;
        let (callback, headers) = self.open(&claim, &sealed)?;
        let report = if callback.sends_report() {
            Some(self.report(log, claim.job_uuid, report).await?)
        } else {
            None
        };
        // Of everything in the body, only the report can fail to serialize.
        let Ok(body) = callback.render(&context, report.as_ref()) else {
            return Err(Unprepared::Render);
        };
        Ok(CallbackRequest {
            url: callback.url().clone(),
            headers,
            body,
        })
    }

    /// The job's report, exactly as the report endpoint returns it, built on a read connection.
    async fn report(
        &self,
        log: &Logger,
        job_uuid: JobUuid,
        report: QueryReport,
    ) -> Result<JsonReport, Unprepared> {
        // Held until the build ends; shutdown stops the wait for it or for a connection.
        let Some(Ok(_build)) = self
            .shutdown
            .run_until_cancelled(self.report_builds.acquire())
            .await
        else {
            return Err(Unprepared::Shutdown);
        };
        let Some(mut conn) = self
            .shutdown
            .run_until_cancelled(self.read_connection(log, job_uuid))
            .await
        else {
            return Err(Unprepared::Shutdown);
        };
        let github = self
            .github
            .as_ref()
            .map_or(Ok(GitHubLinking::Unavailable), |github| {
                GitHubLinking::get(
                    &mut conn,
                    Some(&github.app),
                    &github.licensor,
                    self.clock.now(),
                )
            })
            .map_err(|e| {
                slog::error!(log, "Failed to read a job's report"; "job" => %job_uuid, "error" => %e);
                Unprepared::Report
            })?;
        report
            .into_json(log, &mut conn, ReportMode::Full, github)
            .map_err(|e| {
                slog::error!(log, "Failed to read a job's report"; "job" => %job_uuid, "error" => %e);
                Unprepared::Report
            })
    }

    /// The app that mints the token of every post.
    fn github_app(&self) -> Option<&Arc<GitHubApp>> {
        self.github.as_ref().map(|github| &github.app)
    }

    /// A read connection, however long the pool stays busy: giving up would leave the callback
    /// waiting for the next start, and a thread blocked on the pool would hold up shutdown.
    async fn read_connection(
        &self,
        log: &Logger,
        job_uuid: JobUuid,
    ) -> PooledConnection<ConnectionManager<DbConnection>> {
        let mut failed = false;
        loop {
            if let Some(conn) = self.reader.try_get() {
                if failed {
                    slog::info!(log, "Got a read connection for a job callback"; "job" => %job_uuid);
                }
                return conn;
            }
            if !failed {
                slog::warn!(log, "No read connection for a job callback, retrying"; "job" => %job_uuid);
                failed = true;
            }
            tokio::time::sleep(self.reader.connection_timeout()).await;
        }
    }

    /// Make the callback's next attempt, in its credential's turn, and return whether it needs
    /// another. An attempt that is not sent within the callback's lifetime ends it.
    async fn attempt(&self, log: &Logger, due: &mut Due) -> bool {
        let number = due.claim.attempts + 1;
        // A count at the limit, as a restart can find, never sends again.
        if number > MAX_ATTEMPTS {
            self.finish(
                log,
                &due.claim,
                CallbackFinish::Failed(CallbackFailure::Exhausted),
            )
            .await;
            return false;
        }
        let ready = match due.left(self.clock.now()) {
            Some(left) => tokio::time::timeout(left, self.ready(log, due, number))
                .await
                .ok(),
            None => None,
        };
        // A report can take the rest of the lifetime to build, which no timeout cuts short.
        let Some(ready) = ready.filter(|_ready| due.left(self.clock.now()).is_some()) else {
            self.finish(
                log,
                &due.claim,
                CallbackFinish::Failed(CallbackFailure::Expired),
            )
            .await;
            return false;
        };
        let Some((request, slot)) = ready else {
            return false;
        };
        let claim = &mut due.claim;
        let started = Instant::now();
        let Some(attempt) = self
            .shutdown
            .run_until_cancelled(self.sender.send(&request))
            .await
        else {
            return false;
        };
        let pause = slot.settle(&attempt, self.clock.timestamp());
        let host = request.url.host_str().unwrap_or_default().to_owned();
        drop(request);
        log_attempt(
            log,
            claim,
            Reached {
                host: &host,
                stage: Stage::Send,
            },
            number,
            &attempt,
            started.elapsed(),
            pause,
        );
        #[cfg(feature = "sentry")]
        self.alarm(claim, &due.credential, &attempt);
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CallbackAttempt(
            attempt.class(),
        ));
        claim.attempts = number;
        let finish = match verdict(&attempt) {
            Verdict::Delivered => Some(CallbackFinish::Delivered),
            Verdict::Retry if number < MAX_ATTEMPTS => None,
            Verdict::Retry => Some(CallbackFinish::Failed(CallbackFailure::Exhausted)),
            Verdict::Final(failure) => Some(CallbackFinish::Failed(failure)),
        };
        let recorded = QueryJobCallback::record_attempt(
            &mut *self.connection.lock().await,
            claim.job_id,
            response_status(&attempt),
            finish.map(Into::into),
            self.clock.now(),
        );
        settled(log, claim, recorded, finish)
    }

    /// Wait for the attempt's time and its credential's turn, then make its request, and take a slot
    /// of its host last. `None` when shutdown cuts a wait short, or nothing is left to send.
    async fn ready(
        &self,
        log: &Logger,
        Due {
            claim, credential, ..
        }: &Due,
        number: i32,
    ) -> Option<(CallbackRequest, Slot)> {
        if let Some(wait) = self.schedule.wait_before(number) {
            self.shutdown
                .run_until_cancelled(tokio::time::sleep(wait))
                .await?;
        }
        let turn = self
            .shutdown
            .run_until_cancelled(self.governor.turn(credential))
            .await?;
        let pending = self.load(log, claim.job_id, claim.claimed).await?;
        let request = match self.prepare(log, pending).await {
            Ok(request) => request,
            Err(unprepared) => {
                self.unsent(log, claim, unprepared).await;
                return None;
            },
        };
        let slot = self.shutdown.run_until_cancelled(turn.slot()).await??;
        Some((request, slot))
    }

    /// The project's connected link as it stands now.
    async fn connected_link(
        &self,
        log: &Logger,
        claim: &Claim,
    ) -> QueryResult<Option<QueryLinkedRepository>> {
        let link = QueryLinkedRepository::get_connected(
            &mut *self.connection.lock().await,
            claim.project_id,
        );
        link.inspect_err(|e| {
            slog::error!(log, "Failed to read a linked repository"; "job" => %claim.job_uuid, "error" => %e);
        })
    }

    /// Mint a token for the link. A refusal that says the repository left the installation looks
    /// up the installation that holds it now: the link moves there and mints once more, or with
    /// none, disconnects. A lookup that fails leaves the link as it is.
    async fn mint(
        &self,
        log: &Logger,
        claim: &Claim,
        app: &GitHubApp,
        link: QueryLinkedRepository,
    ) -> Result<(QueryLinkedRepository, GitHubInstallationToken), NoToken> {
        let now = self.clock.now();
        let refusal = match app
            .mint_post(now, link.installation_id, link.repository_id)
            .await
        {
            Ok(token) => return Ok((link, token)),
            Err(refusal) => refusal,
        };
        let Some(reason) = gone(&refusal) else {
            return Err(NoToken::refused(refusal, link.installation_id));
        };
        let installation = match app.repository_installation(now, &link.full_name).await {
            Ok(Some(installation)) => installation,
            Ok(None) => {
                self.disconnect(log, claim, &link, reason).await;
                return Err(NoToken::disconnected(refusal));
            },
            Err(lookup) => return Err(NoToken::new(refused(lookup), Stage::Lookup)),
        };
        let moved = link.move_to(&mut *self.connection.lock().await, installation);
        let link = match moved {
            Ok(Some(moved)) => {
                slog::info!(log, "Linked repository moved"; "job" => %claim.job_uuid, "project" => %claim.project, "installation" => %installation);
                moved
            },
            // Replaced since, so it is no longer this link to mint for.
            Ok(None) => return Err(NoToken::new(refused(refusal), Stage::Mint)),
            Err(e) => {
                slog::error!(log, "Failed to move a linked repository"; "job" => %claim.job_uuid, "error" => %e);
                return Err(NoToken::new(refused(refusal), Stage::Mint));
            },
        };
        match app
            .mint_post(now, link.installation_id, link.repository_id)
            .await
        {
            Ok(token) => Ok((link, token)),
            Err(refusal) => {
                if let Some(reason) = gone(&refusal) {
                    self.disconnect(log, claim, &link, reason).await;
                    return Err(NoToken::disconnected(refusal));
                }
                Err(NoToken::refused(refusal, link.installation_id))
            },
        }
    }

    async fn disconnect(
        &self,
        log: &Logger,
        claim: &Claim,
        link: &QueryLinkedRepository,
        reason: LinkedRepositoryReason,
    ) {
        let now = self.clock.now();
        let disconnected = immediate_transaction(&mut *self.connection.lock().await, |conn| {
            link.disconnect(conn, reason, now)
        });
        match disconnected {
            Ok(true) => {
                slog::warn!(log, "Linked repository disconnected"; "job" => %claim.job_uuid, "project" => %claim.project, "reason" => ?reason);
            },
            Ok(false) => {},
            Err(e) => {
                slog::error!(log, "Failed to disconnect a linked repository"; "job" => %claim.job_uuid, "error" => %e);
            },
        }
    }

    /// Settle the callback without an attempt.
    async fn finish(&self, log: &Logger, claim: &Claim, finish: CallbackFinish) {
        let finished = QueryJobCallback::finish(
            &mut *self.connection.lock().await,
            claim.job_id,
            finish.into(),
            self.clock.now(),
        );
        settled(log, claim, finished, Some(finish));
    }

    /// Tell Sentry of a rate limit, once an hour per host at most.
    #[cfg(feature = "sentry")]
    fn alarm(&self, claim: &Claim, credential: &CallbackCredential, attempt: &CallbackAttempt) {
        if let Some((_, signal)) = rate_limit(attempt)
            && let Some(status) = response_status(attempt)
            && self.alarms.due(credential.host())
        {
            sentry::capture_error(&RateLimited {
                host: credential.host().clone(),
                status,
                signal,
                job: claim.job_uuid,
                organization: claim.organization,
                project: claim.project,
            });
        }
    }
}

/// The GitHub App that mints the token of every post, and the licensor that reads whether the
/// server may post to a GitHub Enterprise Server.
struct PostApp {
    app: Arc<GitHubApp>,
    licensor: Licensor,
}

/// Where an attempt went, and how far it got.
struct Reached<'a> {
    host: &'a str,
    stage: Stage,
}

/// What an attempt reached: the receiver, or the mint or the lookup before it.
#[derive(Debug, Clone, Copy, derive_more::Display)]
enum Stage {
    #[display("send")]
    Send,
    #[display("mint")]
    Mint,
    #[display("lookup")]
    Lookup,
    #[display("check")]
    Check,
    #[display("head")]
    Head,
    #[display("comments")]
    Comments,
    #[display("comment")]
    Comment,
}

/// A mint that gave no token: the attempt it counts as, and where it ended.
struct NoToken {
    attempt: CallbackAttempt,
    stage: Stage,
    cause: NoTokenCause,
}

/// What a mint that gave no token says of the post.
#[derive(Debug, Clone, Copy)]
enum NoTokenCause {
    /// The installation has not approved the permissions the mint asked for.
    Approval(GitHubInstallationId),
    /// The link was disconnected, since no installation holds its repository.
    Disconnected,
    Other,
}

impl NoToken {
    fn new(attempt: CallbackAttempt, stage: Stage) -> Self {
        Self {
            attempt,
            stage,
            cause: NoTokenCause::Other,
        }
    }

    fn refused(refusal: GitHubAppError, installation: GitHubInstallationId) -> Self {
        let cause = if let GitHubAppError::Mint(GitHubApiError::PermissionsNotGranted) = refusal {
            NoTokenCause::Approval(installation)
        } else {
            NoTokenCause::Other
        };
        Self {
            attempt: refused(refusal),
            stage: Stage::Mint,
            cause,
        }
    }

    fn disconnected(refusal: GitHubAppError) -> Self {
        Self {
            attempt: refused(refusal),
            stage: Stage::Mint,
            cause: NoTokenCause::Disconnected,
        }
    }
}

/// Why a refused mint says the repository left the installation, if it says so.
fn gone(refusal: &GitHubAppError) -> Option<LinkedRepositoryReason> {
    if let GitHubAppError::Mint(GitHubApiError::NotFound) = refusal {
        Some(LinkedRepositoryReason::Uninstalled)
    } else if let GitHubAppError::Mint(GitHubApiError::RepositoryInaccessible) = refusal {
        Some(LinkedRepositoryReason::Removed)
    } else {
        None
    }
}

/// A failed mint or lookup as an attempt: GitHub's answer, as a refused send's would be, with its
/// rate limit. No refusal holds the token, and a request error goes on without its URL.
fn refused(failure: GitHubAppError) -> CallbackAttempt {
    let (GitHubAppError::Mint(failure)
    | GitHubAppError::Installation(failure)
    | GitHubAppError::InstallationPage(failure)) = failure
    else {
        return CallbackAttempt::Unminted;
    };
    answered(failure)
}

/// A refused GitHub request as an attempt, with its rate limit. A request error goes on without
/// its URL.
fn answered(failure: GitHubApiError) -> CallbackAttempt {
    match failure {
        GitHubApiError::NotFound => {
            CallbackAttempt::Refused(StatusCode::NOT_FOUND, RateLimit::default())
        },
        GitHubApiError::RepositoryInaccessible | GitHubApiError::PermissionsNotGranted => {
            CallbackAttempt::Refused(StatusCode::UNPROCESSABLE_ENTITY, RateLimit::default())
        },
        GitHubApiError::Status(status, headers) => {
            CallbackAttempt::Refused(status, RateLimit::read(status, &headers))
        },
        GitHubApiError::SecondaryRateLimit(headers) => CallbackAttempt::Refused(
            StatusCode::FORBIDDEN,
            RateLimit::read(StatusCode::FORBIDDEN, &headers),
        ),
        GitHubApiError::Request(error) => {
            if error.is_timeout() {
                CallbackAttempt::TimedOut
            } else {
                CallbackAttempt::Connection(Arc::new(error.without_url()))
            }
        },
        GitHubApiError::Json(_) | GitHubApiError::RepositoryName(_) => CallbackAttempt::Unminted,
    }
}

/// A receiver's rate limit, named by its host and never by its URL path, a header, or a body.
#[cfg(feature = "sentry")]
#[derive(Debug, thiserror::Error)]
#[error(
    "Callback rate limited by {host}: {status} ({signal}) for job {job}, organization {organization}, project {project}"
)]
struct RateLimited {
    host: CallbackHost,
    status: StatusCode,
    signal: Signal,
    job: JobUuid,
    organization: OrganizationUuid,
    project: ProjectUuid,
}

/// When Sentry last heard of each key, within the hour.
#[cfg(feature = "sentry")]
struct Alarms<K>(DashMap<K, Instant>);

#[cfg(feature = "sentry")]
impl<K> Default for Alarms<K>
where
    K: Eq + std::hash::Hash,
{
    fn default() -> Self {
        Self(DashMap::new())
    }
}

#[cfg(feature = "sentry")]
impl<K> Alarms<K>
where
    K: Eq + std::hash::Hash + Clone,
{
    /// Whether Sentry has not heard of the key within the hour, marking it heard if so.
    fn due(&self, key: &K) -> bool {
        self.0.retain(|_, at| at.elapsed() < ALARM_INTERVAL);
        match self.0.entry(key.clone()) {
            Entry::Occupied(_) => false,
            Entry::Vacant(entry) => {
                entry.insert(Instant::now());
                true
            },
        }
    }
}

/// One lock for each key, kept only while something holds it or waits for it.
struct Locks<K>(DashMap<K, Arc<Mutex<()>>>);

impl<K> Default for Locks<K>
where
    K: Eq + std::hash::Hash,
{
    fn default() -> Self {
        Self(DashMap::new())
    }
}

impl<K> Locks<K>
where
    K: Eq + std::hash::Hash + Clone,
{
    async fn lock(&self, key: K) -> OwnedMutexGuard<()> {
        // `retain` and `entry` both hold the shard's lock, so an entry goes only while the map holds
        // its sole `Arc`.
        self.0.retain(|_, lock| Arc::strong_count(lock) > 1);
        let lock = Arc::clone(self.0.entry(key).or_default().value());
        lock.lock_owned().await
    }
}

/// Log a write to a pending callback, and whether it settled it; true when an attempt was recorded
/// and the delivery goes on.
fn settled(
    log: &Logger,
    claim: &Claim,
    written: QueryResult<bool>,
    finish: Option<CallbackFinish>,
) -> bool {
    let latency = claim.claimed.elapsed();
    // Only a settle that committed ended the delivery.
    #[cfg(feature = "otel")]
    if let (Ok(true), Some(finish)) = (&written, finish) {
        bencher_otel::ApiMeter::record(
            bencher_otel::ApiHistogram::CallbackFinishDuration(finish),
            latency.as_secs_f64(),
        );
        bencher_otel::ApiMeter::record(
            bencher_otel::ApiHistogram::CallbackFinishAttempts(finish),
            f64::from(claim.attempts),
        );
    }
    let latency_ms = millis(latency);
    match (written, finish) {
        (Ok(true), None) => return true,
        (Ok(true), Some(CallbackFinish::Delivered)) => {
            slog::info!(log, "Callback delivered"; "job" => %claim.job_uuid, "organization" => %claim.organization, "project" => %claim.project, "attempts" => claim.attempts, "latency_ms" => latency_ms);
        },
        (Ok(true), Some(CallbackFinish::Failed(failure))) => {
            slog::warn!(log, "Callback failed"; "job" => %claim.job_uuid, "organization" => %claim.organization, "project" => %claim.project, "attempts" => claim.attempts, "reason" => ?failure, "latency_ms" => latency_ms);
        },
        (Ok(false), _) => {
            slog::warn!(log, "Job callback is no longer pending"; "job" => %claim.job_uuid);
        },
        (Err(e), _) => {
            slog::error!(log, "Failed to write a job callback"; "job" => %claim.job_uuid, "error" => %e);
        },
    }
    false
}

fn verdict(attempt: &CallbackAttempt) -> Verdict {
    match attempt {
        CallbackAttempt::Delivered(_) => Verdict::Delivered,
        CallbackAttempt::Refused(status, _)
            if retries(*status) || rate_limit(attempt).is_some() =>
        {
            Verdict::Retry
        },
        CallbackAttempt::Refused(..) => Verdict::Final(CallbackFailure::Refused),
        CallbackAttempt::TimedOut | CallbackAttempt::Connection(_) => Verdict::Retry,
        CallbackAttempt::Blocked(block) => Verdict::Final(CallbackFailure::Blocked(block.reason())),
        CallbackAttempt::Unminted => Verdict::Final(CallbackFailure::Unminted),
    }
}

/// Besides a rate limit, only these answers can change on a retry.
fn retries(status: StatusCode) -> bool {
    status == StatusCode::REQUEST_TIMEOUT || status.is_server_error()
}

fn response_status(attempt: &CallbackAttempt) -> Option<StatusCode> {
    match attempt {
        CallbackAttempt::Delivered(status) | CallbackAttempt::Refused(status, _) => Some(*status),
        CallbackAttempt::TimedOut
        | CallbackAttempt::Connection(_)
        | CallbackAttempt::Blocked(_)
        | CallbackAttempt::Unminted => None,
    }
}

/// One line per attempt: the destination host, never the rest of the URL or a header value.
fn log_attempt(
    log: &Logger,
    claim: &Claim,
    Reached { host, stage }: Reached<'_>,
    number: i32,
    attempt: &CallbackAttempt,
    duration: Duration,
    pause: Option<Duration>,
) {
    let (address, error) = match attempt {
        CallbackAttempt::Blocked(CallbackBlock::Address { address, class: _ }) => {
            (Some(address.to_string()), None)
        },
        CallbackAttempt::Connection(error) => (None, Some(error_chain(error))),
        CallbackAttempt::Delivered(_)
        | CallbackAttempt::Refused(..)
        | CallbackAttempt::TimedOut
        | CallbackAttempt::Blocked(CallbackBlock::NotHttps)
        | CallbackAttempt::Unminted => (None, None),
    };
    slog::info!(log, "Callback attempt";
        "job" => %claim.job_uuid,
        "organization" => %claim.organization,
        "project" => %claim.project,
        "host" => host,
        "stage" => %stage,
        "attempt" => number,
        "outcome" => %attempt.class(),
        "status" => response_status(attempt).map(|status| status.as_u16()),
        "duration_ms" => millis(duration),
        "pause_ms" => pause.map(millis),
        "address" => address,
        "error" => error,
    );
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
