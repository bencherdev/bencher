use core::fmt;
use std::sync::LazyLock;

use bencher_callback::CallbackAttemptClass;
use opentelemetry::metrics::Meter;
use uuid::Uuid;

use crate::api_gauge::ApiGauge;
use crate::api_histogram::{ApiHistogram, Priority, priority_attribute};
use crate::callback::attempt_attributes;
use crate::oci::{OciFinalizeOutcome, OciStorageErrorCode, OciStorageOperation, OciSweepAction};

static METER: LazyLock<Meter> = LazyLock::new(|| opentelemetry::global::meter(ApiMeter::NAME));

pub struct ApiMeter;

impl ApiMeter {
    const NAME: &str = "bencher_api";

    /// Increment a counter by 1.
    ///
    /// The `OTel` SDK deduplicates instruments by (name, description, unit),
    /// so re-building on every call is cheap and returns the same instrument.
    pub fn increment(api_counter: ApiCounter) {
        Self::increment_by(api_counter, 1);
    }

    /// Increment a counter by `value`.
    ///
    /// The `OTel` SDK deduplicates instruments by (name, description, unit),
    /// so re-building on every call is cheap and returns the same instrument.
    pub fn increment_by(api_counter: ApiCounter, value: u64) {
        let counter = METER
            .u64_counter(api_counter.name())
            .with_description(api_counter.description())
            .with_unit(api_counter.unit())
            .build();
        let attributes = api_counter.attributes();
        counter.add(value, &attributes);
    }

    pub fn up(api_gauge: ApiGauge) {
        Self::adjust(api_gauge, 1);
    }

    pub fn down(api_gauge: ApiGauge) {
        Self::adjust(api_gauge, -1);
    }

    /// Observe a gauge at each export with `read`, which skips the point when it returns `None`.
    pub fn observe<F>(api_gauge: ApiGauge, read: F)
    where
        F: Fn() -> Option<i64> + Send + Sync + 'static,
    {
        let attributes = api_gauge.attributes();
        METER
            .i64_observable_gauge(api_gauge.name())
            .with_description(api_gauge.description())
            .with_unit(api_gauge.unit())
            .with_callback(move |observer| {
                if let Some(value) = read() {
                    observer.observe(value, &attributes);
                }
            })
            .build();
    }

    fn adjust(api_gauge: ApiGauge, value: i64) {
        let counter = METER
            .i64_up_down_counter(api_gauge.name())
            .with_description(api_gauge.description())
            .with_unit(api_gauge.unit())
            .build();
        let attributes = api_gauge.attributes();
        counter.add(value, &attributes);
    }

    /// Record a histogram observation.
    ///
    /// The `OTel` SDK deduplicates instruments by (name, description, unit),
    /// so re-building on every call is cheap and returns the same instrument.
    pub fn record(api_histogram: ApiHistogram, value: f64) {
        let builder = METER
            .f64_histogram(api_histogram.name())
            .with_description(api_histogram.description())
            .with_unit(api_histogram.unit());
        let histogram = match api_histogram.boundaries() {
            Some(boundaries) => builder.with_boundaries(boundaries.to_vec()),
            None => builder,
        }
        .build();
        let attributes = api_histogram.attributes();
        histogram.record(value, &attributes);
    }

    /// Record a histogram observation of a whole number, such as a size in bytes.
    ///
    /// The `OTel` SDK deduplicates instruments by (name, description, unit),
    /// so re-building on every call is cheap and returns the same instrument.
    pub fn record_u64(api_histogram: ApiHistogram, value: u64) {
        let builder = METER
            .u64_histogram(api_histogram.name())
            .with_description(api_histogram.description())
            .with_unit(api_histogram.unit());
        let histogram = match api_histogram.boundaries() {
            Some(boundaries) => builder.with_boundaries(boundaries.to_vec()),
            None => builder,
        }
        .build();
        let attributes = api_histogram.attributes();
        histogram.record(value, &attributes);
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ApiCounter {
    ServerStartup,

    OrganizationCreate,
    OrganizationDelete,
    OrganizationPlanUpdateBlocked,

    ProjectCreate,
    ProjectDelete,

    Run(Priority),

    ReportCreate,
    ReportDelete,

    ThresholdCapSkip,
    ThresholdCeilingSkip,

    ChangepointScanSkip(ChangepointSkipReason),

    MetricsCreate(Priority),
    MetricNamesDropped,
    ActiveSeriesBilled,
    ActiveSeriesBilledFailed,

    UserIp,
    UserIpNotFound,
    UserSignup(AuthMethod),
    UserLogin(AuthMethod),
    UserInvite,
    UserAccept(Option<AuthMethod>),
    UserClaim,
    UserSsoJoin(AuthMethod),
    UserCheckout,

    UserTokenRevoke,
    UserTokenRevokedUse,

    UserKeyCreate,
    UserKeyCreateBlocked,
    UserKeyViewBlocked,
    UserKeyUpdateBlocked,
    UserKeyRevoke,
    UserKeyRevokeBlocked,
    UserKeyAuthFailed(UserKeyAuthFailureReason),

    SessionAuthFailed(SessionAuthFailureReason),
    SignInRefused(SignInRefusalReason),

    ProjectKeyAuthFailed(ProjectKeyAuthFailureReason),

    CiTokenCreate,
    CiTokenRefused(CiTokenRefusalReason),
    CiTokenAuthFailed(CiTokenAuthFailureReason),

    OAuthGrantRevoke,
    OAuthGrantBlocked,
    OAuthTokenAuthFailed(OAuthTokenAuthFailureReason),
    OAuthAuthorize,
    OAuthAuthorizeFailed(OAuthAuthorizeFailureReason),
    OAuthConsent(OAuthConsentKind),
    OAuthConsentBlocked,
    OAuthTokenIssue(OAuthGrantKind),
    OAuthTokenFailed(OAuthTokenFailureReason),
    OAuthRevoke(OAuthRevokeKind),
    McpChallenge(McpChallengeKind, McpClientStyle),

    RequestMax(IntervalKind, AuthorizationKind),
    RequestBodyMax(RequestBodyLimit),

    RunClaimedMax(IntervalKind),
    RunUnclaimedMax(IntervalKind),

    UserAttemptMax(IntervalKind, AuthorizationKind),
    UserCredentialMax(IntervalKind),
    UserOrganizationMax(IntervalKind),
    UserInviteMax(IntervalKind),
    UserRepositoryReadMax,
    UserCheckoutMax,

    Create(AuthorizationKind),
    CreateMax(AuthorizationKind),

    // Email
    EmailSend,
    EmailSendFailed,

    // OCI Registry metrics
    OciBlobPush,
    OciBlobPull,
    OciManifestPush,
    OciManifestPull,
    OciTagsList,
    OciBandwidthMax(Priority),
    OciStorageError(OciStorageOperation, OciStorageErrorCode),
    OciFinalize(OciFinalizeOutcome),
    OciUploadSweep(OciSweepAction),

    RunnerRequestMax(IntervalKind),

    // Runner metrics
    RunnerCreate,
    RunnerUpdate,
    RunnerKeyRotate,
    RunnerJobClaim,
    RunnerJobUpdate(JobStatusKind),
    RunnerMinutesBilled,
    RunnerMinutesBilledFailed,
    RunnerHeartbeatTimeout,
    RunnerJobTimeout,
    RunnerJobReturn,
    RunnerLateResultDiscarded,
    RunnerDisconnect,
    RunnerSelfUpdateSent(UpdateChannelKind),
    RunnerSelfUpdateCheckFailed(UpdateChannelKind),
    RunnerPause(PauseReasonKind),

    // Callback metrics
    CallbackSubmit(PlanKind),
    CallbackSkip(PlanKind),
    CallbackAttempt(CallbackAttemptClass),

    // GitHub App metrics
    GitHubWebhookRefused,
    GitHubCommitTitlesFailed(CommitTitlesFailureReason),

    // Self-hosted specific metrics
    SelfHostedServerStartup(Uuid),
    SelfHostedServerStats(Uuid),
    SelfHostedStatsEmailMax,
}

impl ApiCounter {
    fn unit(&self) -> &'static str {
        match self {
            Self::ServerStartup | Self::SelfHostedServerStartup(_) => "{startup}",

            Self::OrganizationCreate | Self::OrganizationDelete | Self::UserOrganizationMax(_) => {
                "{organization}"
            },

            Self::ProjectCreate | Self::ProjectDelete => "{project}",

            Self::Run(_) | Self::RunClaimedMax(_) | Self::RunUnclaimedMax(_) => "{run}",

            Self::ReportCreate | Self::ReportDelete | Self::SelfHostedServerStats(_) => "{report}",

            Self::ThresholdCapSkip | Self::ThresholdCeilingSkip => "{threshold}",

            Self::ChangepointScanSkip(_) => "{scan}",

            Self::MetricsCreate(_) | Self::MetricNamesDropped => "{metric}",

            Self::ActiveSeriesBilled | Self::ActiveSeriesBilledFailed => "{series}",

            Self::UserIp
            | Self::UserIpNotFound
            | Self::RequestMax(_, _)
            | Self::RequestBodyMax(_)
            | Self::RunnerRequestMax(_)
            | Self::UserRepositoryReadMax
            | Self::OciTagsList
            | Self::OAuthAuthorize
            | Self::OAuthAuthorizeFailed(_)
            | Self::OAuthTokenFailed(_) => "{request}",

            Self::UserSignup(_) => "{signup}",
            Self::UserLogin(_) => "{login}",
            Self::RunnerSelfUpdateCheckFailed(_)
            | Self::GitHubWebhookRefused
            | Self::GitHubCommitTitlesFailed(_) => "{failure}",
            Self::UserInvite | Self::UserInviteMax(_) => "{invite}",
            Self::UserAccept(_) => "{accept}",
            Self::UserClaim => "{claim}",
            Self::UserSsoJoin(_) => "{join}",
            Self::UserCheckout | Self::UserCheckoutMax => "{checkout}",

            Self::UserAttemptMax(_, _)
            | Self::UserTokenRevokedUse
            | Self::UserKeyCreateBlocked
            | Self::UserKeyViewBlocked
            | Self::UserKeyUpdateBlocked
            | Self::UserKeyRevokeBlocked
            | Self::OAuthGrantBlocked
            | Self::OAuthConsentBlocked
            | Self::OrganizationPlanUpdateBlocked
            | Self::CallbackAttempt(_) => "{attempt}",
            Self::UserCredentialMax(_)
            | Self::UserTokenRevoke
            | Self::CiTokenCreate
            | Self::OAuthTokenIssue(_)
            | Self::OAuthRevoke(_) => "{token}",
            Self::UserKeyCreate | Self::UserKeyRevoke | Self::RunnerKeyRotate => "{key}",
            Self::ProjectKeyAuthFailed(_)
            | Self::CiTokenRefused(_)
            | Self::CiTokenAuthFailed(_)
            | Self::UserKeyAuthFailed(_)
            | Self::SessionAuthFailed(_)
            | Self::SignInRefused(_)
            | Self::OAuthTokenAuthFailed(_) => "{auth_failure}",
            Self::OAuthGrantRevoke => "{grant}",
            Self::OAuthConsent(_) => "{consent}",
            Self::McpChallenge(_, _) => "{challenge}",

            Self::Create(_) | Self::CreateMax(_) => "{resource}",

            Self::EmailSend | Self::EmailSendFailed | Self::SelfHostedStatsEmailMax => "{email}",

            Self::OciBlobPush | Self::OciBlobPull => "{blob}",
            Self::OciManifestPush | Self::OciManifestPull => "{manifest}",
            Self::OciBandwidthMax(_) => "{bandwidth}",
            Self::OciStorageError(_, _) => "{error}",
            Self::OciFinalize(_) => "{upload}",
            Self::OciUploadSweep(_) => "{action}",

            Self::RunnerCreate | Self::RunnerUpdate => "{runner}",
            Self::RunnerJobClaim | Self::RunnerJobReturn | Self::RunnerJobUpdate(_) => "{job}",
            Self::RunnerMinutesBilled | Self::RunnerMinutesBilledFailed => "{minute}",
            Self::RunnerHeartbeatTimeout | Self::RunnerJobTimeout => "{timeout}",
            Self::RunnerLateResultDiscarded => "{result}",
            Self::RunnerDisconnect => "{disconnect}",
            Self::RunnerSelfUpdateSent(_) => "{update}",
            Self::RunnerPause(_) => "{pause}",

            Self::CallbackSubmit(_) | Self::CallbackSkip(_) => "{callback}",
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::ServerStartup => "server.startup",

            Self::OrganizationCreate => "organization.create",
            Self::OrganizationDelete => "organization.delete",
            Self::OrganizationPlanUpdateBlocked => "organization.plan.update.blocked",

            Self::ProjectCreate => "project.create",
            Self::ProjectDelete => "project.delete",

            Self::Run(_) => "run.create",

            Self::ReportCreate => "report.create",
            Self::ReportDelete => "report.delete",

            Self::ThresholdCapSkip => "threshold.cap.skip",
            Self::ThresholdCeilingSkip => "threshold.ceiling.skip",

            Self::ChangepointScanSkip(_) => "changepoint.scan.skip",

            Self::MetricsCreate(_) => "metrics.create",
            Self::MetricNamesDropped => "metrics.names.dropped",
            Self::ActiveSeriesBilled => "active_series.billed",
            Self::ActiveSeriesBilledFailed => "active_series.billed.failed",

            Self::UserIp => "user.ip",
            Self::UserIpNotFound => "user.ip.not_found",

            Self::UserSignup(_) => "user.signup",
            Self::UserLogin(_) => "user.login",
            Self::UserInvite => "user.invite",
            Self::UserAccept(_) => "user.accept",
            Self::UserClaim => "user.claim",
            Self::UserSsoJoin(_) => "user.sso.join",
            Self::UserCheckout => "user.checkout",

            Self::UserTokenRevoke => "user.token.revoke",
            Self::UserTokenRevokedUse => "user.token.revoked.use",

            Self::UserKeyCreate => "user.key.create",
            Self::UserKeyCreateBlocked => "user.key.create.blocked",
            Self::UserKeyViewBlocked => "user.key.view.blocked",
            Self::UserKeyUpdateBlocked => "user.key.update.blocked",
            Self::UserKeyRevoke => "user.key.revoke",
            Self::UserKeyRevokeBlocked => "user.key.revoke.blocked",
            Self::UserKeyAuthFailed(_) => "user.key.auth.failed",
            Self::SessionAuthFailed(_) => "session.auth.failed",
            Self::SignInRefused(_) => "sign_in.refused",
            Self::OAuthGrantRevoke => "oauth.grant.revoke",
            Self::OAuthGrantBlocked => "oauth.grant.blocked",
            Self::OAuthTokenAuthFailed(_) => "oauth.token.auth.failed",
            Self::OAuthAuthorize => "oauth.authorize",
            Self::OAuthAuthorizeFailed(_) => "oauth.authorize.failed",
            Self::OAuthConsent(_) => "oauth.consent",
            Self::OAuthConsentBlocked => "oauth.consent.blocked",
            Self::OAuthTokenIssue(_) => "oauth.token.issue",
            Self::OAuthTokenFailed(_) => "oauth.token.failed",
            Self::OAuthRevoke(_) => "oauth.revoke",
            Self::McpChallenge(_, _) => "mcp.challenge",

            Self::RequestMax(_, _) => "request.max",
            Self::RequestBodyMax(_) => "request.body.max",

            Self::RunClaimedMax(_) => "run.claimed.max",
            Self::RunUnclaimedMax(_) => "run.unclaimed.max",

            Self::UserAttemptMax(_, _) => "user.auth.max",
            Self::UserCredentialMax(_) => "user.credential.max",
            Self::UserOrganizationMax(_) => "user.organization.max",
            Self::UserInviteMax(_) => "user.invite.max",
            Self::UserRepositoryReadMax => "user.repository_read.max",
            Self::UserCheckoutMax => "user.checkout.max",

            Self::Create(_) => "resource.create",
            Self::CreateMax(_) => "resource.create.max",

            Self::EmailSend => "email.send",
            Self::EmailSendFailed => "email.send.failed",

            // OCI Registry metrics
            Self::OciBlobPush => "oci.blob.push",
            Self::OciBlobPull => "oci.blob.pull",
            Self::OciManifestPush => "oci.manifest.push",
            Self::OciManifestPull => "oci.manifest.pull",
            Self::OciTagsList => "oci.tags.list",
            Self::OciBandwidthMax(_) => "oci.bandwidth.max",
            Self::OciStorageError(_, _) => "oci.storage.errors",
            Self::OciFinalize(_) => "oci.finalize",
            Self::OciUploadSweep(_) => "oci.upload.sweep",

            Self::RunnerRequestMax(_) => "runner.request.max",

            // Project key metrics
            Self::ProjectKeyAuthFailed(_) => "project.key.auth.failed",

            // CI token metrics
            Self::CiTokenCreate => "ci.token.create",
            Self::CiTokenRefused(_) => "ci.token.refused",
            Self::CiTokenAuthFailed(_) => "ci.token.auth.failed",

            // Runner metrics
            Self::RunnerCreate => "runner.create",
            Self::RunnerUpdate => "runner.update",
            Self::RunnerKeyRotate => "runner.key.rotate",
            Self::RunnerJobClaim => "runner.job.claim",
            Self::RunnerJobUpdate(_) => "runner.job.update",
            Self::RunnerMinutesBilled => "runner.minutes.billed",
            Self::RunnerMinutesBilledFailed => "runner.minutes.billed.failed",
            Self::RunnerHeartbeatTimeout => "runner.heartbeat.timeout",
            Self::RunnerJobTimeout => "runner.job.timeout",
            Self::RunnerJobReturn => "runner.job.return",
            Self::RunnerLateResultDiscarded => "runner.late_result.discarded",
            Self::RunnerDisconnect => "runner.disconnect",
            Self::RunnerSelfUpdateSent(_) => "runner.self_update.sent",
            Self::RunnerSelfUpdateCheckFailed(_) => "runner.self_update.check.failed",
            Self::RunnerPause(_) => "runner.pause",

            // Callback metrics
            Self::CallbackSubmit(_) => "callback.submit",
            Self::CallbackSkip(_) => "callback.skip",
            Self::CallbackAttempt(_) => "callback.attempt",

            // GitHub App metrics
            Self::GitHubWebhookRefused => "github.webhook_refused",
            Self::GitHubCommitTitlesFailed(_) => "github.commit_titles_failed",

            // Self-hosted specific metrics
            Self::SelfHostedServerStartup(_) => "self_hosted.server.startup",
            Self::SelfHostedServerStats(_) => "self_hosted.server.stats",
            Self::SelfHostedStatsEmailMax => "self_hosted.stats.email.max",
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over every counter variant"
    )]
    fn description(&self) -> &'static str {
        match self {
            Self::ServerStartup => "Counts the number of server startups",

            Self::OrganizationCreate => "Counts the number of organization creations",
            Self::OrganizationDelete => "Counts the number of organization deletions",
            Self::OrganizationPlanUpdateBlocked => {
                "Counts the number of organization plan update attempts blocked because the caller authenticated with a user API key"
            },

            Self::ProjectCreate => "Counts the number of project creations",
            Self::ProjectDelete => "Counts the number of project deletions",

            Self::Run(_) => "Counts the number of runs",

            Self::ReportCreate => "Counts the number of report creations",
            Self::ReportDelete => "Counts the number of report deletions",

            Self::ThresholdCapSkip => {
                "Counts the thresholds a report or a start point clone skipped over the per measure cap on thresholds with a model"
            },
            Self::ThresholdCeilingSkip => {
                "Counts the threshold creations a report or a start point clone skipped over the daily ceiling"
            },

            Self::ChangepointScanSkip(_) => {
                "Counts the changepoint scans skipped for a line over a limit, by reason"
            },

            Self::MetricsCreate(_) => "Counts the number of metrics created",
            Self::MetricNamesDropped => {
                "Counts the named metric values dropped over the per measure cap or a report's limits"
            },
            Self::ActiveSeriesBilled => "Counts the number of active series successfully billed",
            Self::ActiveSeriesBilledFailed => "Counts the number of active series billing failures",

            Self::UserIp => "Counts the number of user IP address found occurrences",
            Self::UserIpNotFound => "Counts the number of user IP address not found occurrences",

            Self::UserSignup(_) => "Counts the number of user signups",
            Self::UserLogin(_) => "Counts the number of user logins",
            Self::UserInvite => "Counts the number of user invitations",
            Self::UserAccept(_) => "Counts the number of user acceptances",
            Self::UserClaim => "Counts the number of user claims",
            Self::UserSsoJoin(_) => "Counts the number of user SSO joins",
            Self::UserCheckout => "Counts the number of user checkouts",

            Self::UserTokenRevoke => "Counts the number of user API token revocations",
            Self::UserTokenRevokedUse => {
                "Counts the number of authentication attempts with a revoked API token"
            },

            Self::UserKeyCreate => "Counts the number of user API key creations",
            Self::UserKeyCreateBlocked => {
                "Counts the number of user API key creation attempts blocked because the caller authenticated with a user API key"
            },
            Self::UserKeyViewBlocked => {
                "Counts the number of user API key view attempts blocked because the caller authenticated with a different user API key"
            },
            Self::UserKeyUpdateBlocked => {
                "Counts the number of user API key update attempts blocked because the caller authenticated with a different user API key"
            },
            Self::UserKeyRevoke => "Counts the number of user API key revocations",
            Self::UserKeyRevokeBlocked => {
                "Counts the number of user API key revocation attempts blocked because the caller authenticated with a different user API key"
            },
            Self::UserKeyAuthFailed(_) => "Counts the number of user key authentication failures",
            Self::SessionAuthFailed(_) => {
                "Counts the number of session cookie authentication failures"
            },
            Self::SignInRefused(_) => "Counts the number of email sign-in steps refused, by reason",
            Self::OAuthGrantRevoke => "Counts the number of OAuth grant revocations by their user",
            Self::OAuthGrantBlocked => {
                "Counts the number of OAuth grant management attempts blocked because the caller did not authenticate with a user session"
            },
            Self::OAuthTokenAuthFailed(_) => {
                "Counts the number of OAuth token authentication failures"
            },
            Self::OAuthAuthorize => {
                "Counts the number of OAuth authorization requests sent on for consent"
            },
            Self::OAuthAuthorizeFailed(_) => {
                "Counts the number of OAuth authorization requests refused"
            },
            Self::OAuthConsent(_) => "Counts the number of answers to OAuth authorization requests",
            Self::OAuthConsentBlocked => {
                "Counts the number of OAuth authorization approvals blocked because the caller authenticated with a project API key or an API token"
            },
            Self::OAuthTokenIssue(_) => {
                "Counts the number of OAuth access tokens issued at the token endpoint"
            },
            Self::OAuthTokenFailed(_) => {
                "Counts the number of OAuth token endpoint requests refused"
            },
            Self::OAuthRevoke(_) => "Counts the number of OAuth tokens presented for revocation",
            Self::McpChallenge(_, _) => {
                "Counts the number of MCP tool calls answered with a challenge to sign in"
            },

            Self::RequestMax(_, _) => "Counts the number of request maximums reached",
            Self::RequestBodyMax(_) => {
                "Counts the number of requests refused or ended by a limit on request bodies"
            },

            Self::RunClaimedMax(_) => "Counts the number of claimed run maximums reached",
            Self::RunUnclaimedMax(_) => "Counts the number of unclaimed run maximums reached",

            Self::UserAttemptMax(_, _) => {
                "Counts the number of user authentication attempt maximums reached"
            },
            Self::UserCredentialMax(_) => "Counts the number of user credential maximums reached",
            Self::UserOrganizationMax(_) => {
                "Counts the number of user organization maximums reached"
            },
            Self::UserInviteMax(_) => "Counts the number of user invite maximums reached",
            Self::UserRepositoryReadMax => {
                "Counts the number of user repository read maximums reached"
            },
            Self::UserCheckoutMax => "Counts the number of user checkout maximums reached",

            Self::Create(_) => "Counts the number of resource creations",
            Self::CreateMax(_) => "Counts the number of resource creation maximums reached",

            Self::EmailSend => "Counts the number of sent emails",
            Self::EmailSendFailed => "Counts the number of emails that failed to send",

            // OCI Registry metrics
            Self::OciBlobPush => "Counts the number of OCI blob pushes",
            Self::OciBlobPull => "Counts the number of OCI blob pulls",
            Self::OciManifestPush => "Counts the number of OCI manifest pushes",
            Self::OciManifestPull => "Counts the number of OCI manifest pulls",
            Self::OciTagsList => "Counts the number of OCI tags list requests",
            Self::OciBandwidthMax(_) => "Counts the number of OCI bandwidth limit hits",
            Self::OciStorageError(_, _) => "Counts the number of failed registry storage calls",
            Self::OciFinalize(_) => "Counts the number of OCI blob upload finalizes, by outcome",
            Self::OciUploadSweep(_) => {
                "Counts the stale OCI upload sessions the sweep deleted, and the multipart uploads it aborted"
            },

            Self::RunnerRequestMax(_) => "Counts the number of runner request maximums reached",

            // Project key metrics
            Self::ProjectKeyAuthFailed(_) => {
                "Counts the number of project key authentication failures"
            },

            // CI token metrics
            Self::CiTokenCreate => "Counts the number of CI tokens given to a job",
            Self::CiTokenRefused(_) => "Counts the number of jobs refused a CI token",
            Self::CiTokenAuthFailed(_) => "Counts the number of CI token authentication failures",

            // Runner metrics
            Self::RunnerCreate => "Counts the number of runner creations",
            Self::RunnerUpdate => "Counts the number of runner updates",
            Self::RunnerKeyRotate => "Counts the number of runner key rotations",
            Self::RunnerJobClaim => "Counts the number of runner job claims",
            Self::RunnerJobUpdate(_) => "Counts the number of runner job status updates",
            Self::RunnerMinutesBilled => "Counts the number of runner minutes successfully billed",
            Self::RunnerMinutesBilledFailed => {
                "Counts the number of runner minutes billed failures"
            },
            Self::RunnerHeartbeatTimeout => {
                "Counts the number of jobs marked unknown due to heartbeat timeout"
            },
            Self::RunnerJobTimeout => {
                "Counts the number of jobs canceled due to exceeding job timeout"
            },
            Self::RunnerJobReturn => {
                "Counts the number of executions that went back to the queue because their runner never started them"
            },
            Self::RunnerLateResultDiscarded => {
                "Counts the number of late runner results discarded because the job already had an outcome"
            },
            Self::RunnerDisconnect => "Counts the number of runner disconnections",
            Self::RunnerSelfUpdateSent(_) => {
                "Counts the number of runner self-update directives sent"
            },
            Self::RunnerSelfUpdateCheckFailed(_) => {
                "Counts the number of runner self-update checksum fetch failures"
            },
            Self::RunnerPause(_) => "Counts the number of runner pauses that began, by reason",

            // Callback metrics
            Self::CallbackSubmit(_) => "Counts the number of callbacks submitted with a run",
            Self::CallbackSkip(_) => "Counts the number of callbacks skipped",
            Self::CallbackAttempt(_) => "Counts the number of callback delivery attempts",

            // GitHub App metrics
            Self::GitHubWebhookRefused => {
                "Counts the number of GitHub webhook deliveries refused for their signature"
            },
            Self::GitHubCommitTitlesFailed(_) => {
                "Counts the number of commit title fetches that stored nothing, by reason"
            },

            // Self-hosted specific metrics
            Self::SelfHostedServerStartup(_) => "Counts the number of self-hosted server startups",
            Self::SelfHostedServerStats(_) => "Counts the number of self-hosted server stats sent",
            Self::SelfHostedStatsEmailMax => {
                "Counts the number of self-hosted server stats not emailed past the day's limit"
            },
        }
    }

    fn attributes(self) -> Vec<opentelemetry::KeyValue> {
        match self {
            Self::ServerStartup
            | Self::OrganizationCreate
            | Self::OrganizationDelete
            | Self::OrganizationPlanUpdateBlocked
            | Self::ProjectCreate
            | Self::ProjectDelete
            | Self::ReportCreate
            | Self::ReportDelete
            | Self::ThresholdCapSkip
            | Self::ThresholdCeilingSkip
            | Self::UserIp
            | Self::UserIpNotFound
            | Self::UserRepositoryReadMax
            | Self::UserCheckoutMax
            | Self::GitHubWebhookRefused
            | Self::UserInvite
            | Self::UserClaim
            | Self::UserCheckout
            | Self::UserTokenRevoke
            | Self::UserTokenRevokedUse
            | Self::UserKeyCreate
            | Self::UserKeyCreateBlocked
            | Self::UserKeyViewBlocked
            | Self::UserKeyUpdateBlocked
            | Self::UserKeyRevoke
            | Self::UserKeyRevokeBlocked
            | Self::CiTokenCreate
            | Self::OAuthGrantRevoke
            | Self::OAuthGrantBlocked
            | Self::OAuthAuthorize
            | Self::OAuthConsentBlocked
            | Self::MetricNamesDropped
            | Self::ActiveSeriesBilled
            | Self::ActiveSeriesBilledFailed
            | Self::EmailSend
            | Self::EmailSendFailed
            | Self::OciBlobPush
            | Self::OciBlobPull
            | Self::OciManifestPush
            | Self::OciManifestPull
            | Self::OciTagsList
            | Self::RunnerCreate
            | Self::RunnerUpdate
            | Self::RunnerKeyRotate
            | Self::RunnerJobClaim
            | Self::RunnerMinutesBilled
            | Self::RunnerMinutesBilledFailed
            | Self::RunnerHeartbeatTimeout
            | Self::RunnerJobTimeout
            | Self::RunnerJobReturn
            | Self::RunnerLateResultDiscarded
            | Self::RunnerDisconnect
            | Self::SelfHostedStatsEmailMax => Vec::new(),
            Self::Run(priority)
            | Self::MetricsCreate(priority)
            | Self::OciBandwidthMax(priority) => vec![priority_attribute(priority)],
            Self::UserSignup(auth_method)
            | Self::UserLogin(auth_method)
            | Self::UserSsoJoin(auth_method) => auth_method.attributes(),
            Self::UserAccept(auth_method) => AuthMethod::nullable_attributes(auth_method),
            Self::RequestMax(interval, kind) | Self::UserAttemptMax(interval, kind) => {
                vec![interval.into(), kind.into()]
            },
            Self::RequestBodyMax(limit) => vec![limit.into()],
            Self::Create(kind) | Self::CreateMax(kind) => vec![kind.into()],
            Self::RunnerSelfUpdateSent(kind) | Self::RunnerSelfUpdateCheckFailed(kind) => {
                vec![kind.into()]
            },
            Self::CallbackSubmit(kind) | Self::CallbackSkip(kind) => vec![kind.into()],
            Self::CallbackAttempt(class) => attempt_attributes(class),
            Self::GitHubCommitTitlesFailed(reason) => vec![reason.into()],
            Self::ChangepointScanSkip(reason) => vec![reason.into()],
            Self::OciStorageError(operation, code) => vec![operation.into(), code.into()],
            Self::OciFinalize(outcome) => vec![outcome.into()],
            Self::OciUploadSweep(action) => vec![action.into()],
            Self::RunnerRequestMax(interval_kind)
            | Self::RunUnclaimedMax(interval_kind)
            | Self::RunClaimedMax(interval_kind)
            | Self::UserCredentialMax(interval_kind)
            | Self::UserOrganizationMax(interval_kind)
            | Self::UserInviteMax(interval_kind) => vec![interval_kind.into()],
            Self::ProjectKeyAuthFailed(reason) => vec![reason.into()],
            Self::CiTokenRefused(reason) => vec![reason.into()],
            Self::CiTokenAuthFailed(reason) => vec![reason.into()],
            Self::UserKeyAuthFailed(reason) => vec![reason.into()],
            Self::SessionAuthFailed(reason) => vec![reason.into()],
            Self::SignInRefused(reason) => vec![reason.into()],
            Self::OAuthTokenAuthFailed(reason) => vec![reason.into()],
            Self::OAuthAuthorizeFailed(reason) => vec![reason.into()],
            Self::OAuthConsent(kind) => vec![kind.into()],
            Self::OAuthTokenIssue(kind) => vec![kind.into()],
            Self::OAuthTokenFailed(reason) => vec![reason.into()],
            Self::OAuthRevoke(kind) => vec![kind.into()],
            Self::McpChallenge(kind, style) => vec![kind.into(), style.into()],
            Self::RunnerJobUpdate(status_kind) => vec![status_kind.into()],
            Self::RunnerPause(reason_kind) => vec![reason_kind.into()],
            // Self-hosted specific metrics
            Self::SelfHostedServerStartup(server_uuid)
            | Self::SelfHostedServerStats(server_uuid) => self_hosted_attributes(server_uuid),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum AuthMethod {
    Email,
    OAuth(OAuthProvider),
}

impl fmt::Display for AuthMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Email => write!(f, "email"),
            Self::OAuth(_) => write!(f, "oauth"),
        }
    }
}

impl From<AuthMethod> for opentelemetry::KeyValue {
    fn from(auth_method: AuthMethod) -> Self {
        Self::new(AuthMethod::KEY, auth_method.to_string())
    }
}

impl AuthMethod {
    const KEY: &str = "auth.method";

    fn attributes(self) -> Vec<opentelemetry::KeyValue> {
        std::iter::once(self.into())
            .chain(self.provider_attribute())
            .collect()
    }

    fn nullable_attributes(auth_method: Option<Self>) -> Vec<opentelemetry::KeyValue> {
        match auth_method {
            Some(auth_method) => auth_method.attributes(),
            None => vec![opentelemetry::KeyValue::new(Self::KEY, "unknown")],
        }
    }

    fn provider_attribute(self) -> Option<opentelemetry::KeyValue> {
        match self {
            Self::Email => None,
            Self::OAuth(provider) => Some(provider.into()),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum OAuthProvider {
    GitHub,
    Google,
}

impl fmt::Display for OAuthProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub => write!(f, "github"),
            Self::Google => write!(f, "google"),
        }
    }
}

impl From<OAuthProvider> for opentelemetry::KeyValue {
    fn from(provider: OAuthProvider) -> Self {
        Self::new(OAuthProvider::KEY, provider.to_string())
    }
}

impl OAuthProvider {
    const KEY: &str = "auth.provider";
}

#[derive(Debug, Clone, Copy)]
pub enum IntervalKind {
    Second,
    Minute,
    Hour,
    Day,
}

impl fmt::Display for IntervalKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Second => write!(f, "second"),
            Self::Minute => write!(f, "minute"),
            Self::Hour => write!(f, "hour"),
            Self::Day => write!(f, "day"),
        }
    }
}

impl From<IntervalKind> for opentelemetry::KeyValue {
    fn from(interval_kind: IntervalKind) -> Self {
        Self::new(IntervalKind::KEY, interval_kind.to_string())
    }
}

impl IntervalKind {
    const KEY: &str = "interval";
}

#[derive(Debug, Clone, Copy)]
pub enum AuthorizationKind {
    Public,
    User,
    Project,
    Repository,
}

impl fmt::Display for AuthorizationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Public => write!(f, "public"),
            Self::User => write!(f, "user"),
            Self::Project => write!(f, "project"),
            Self::Repository => write!(f, "repository"),
        }
    }
}

impl From<AuthorizationKind> for opentelemetry::KeyValue {
    fn from(authorization_kind: AuthorizationKind) -> Self {
        Self::new(AuthorizationKind::KEY, authorization_kind.to_string())
    }
}

impl AuthorizationKind {
    const KEY: &str = "authorization";
}

/// The limit that refused a request for its body, or ended it.
#[derive(Debug, Clone, Copy)]
pub enum RequestBodyLimit {
    /// The bodies on their way from one client address
    Client,
    /// The bodies on their way from all clients together
    Server,
    /// The pace of a body
    Pace,
}

impl fmt::Display for RequestBodyLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Client => write!(f, "client"),
            Self::Server => write!(f, "server"),
            Self::Pace => write!(f, "pace"),
        }
    }
}

impl From<RequestBodyLimit> for opentelemetry::KeyValue {
    fn from(limit: RequestBodyLimit) -> Self {
        Self::new(RequestBodyLimit::KEY, limit.to_string())
    }
}

impl RequestBodyLimit {
    const KEY: &str = "request.body.limit";
}

#[derive(Debug, Clone, Copy)]
pub enum JobStatusKind {
    Running,
    Completed,
    Processed,
    Failed,
    Canceled,
    Unknown,
}

impl fmt::Display for JobStatusKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Running => write!(f, "running"),
            Self::Completed => write!(f, "completed"),
            Self::Processed => write!(f, "processed"),
            Self::Failed => write!(f, "failed"),
            Self::Canceled => write!(f, "canceled"),
            Self::Unknown => write!(f, "unknown"),
        }
    }
}

impl From<JobStatusKind> for opentelemetry::KeyValue {
    fn from(status_kind: JobStatusKind) -> Self {
        Self::new(JobStatusKind::KEY, status_kind.to_string())
    }
}

impl JobStatusKind {
    const KEY: &str = "job.status";
}

#[derive(Debug, Clone, Copy)]
pub enum PlanKind {
    Metered,
    Licensed,
    None,
}

impl fmt::Display for PlanKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Metered => write!(f, "metered"),
            Self::Licensed => write!(f, "licensed"),
            Self::None => write!(f, "none"),
        }
    }
}

impl From<PlanKind> for opentelemetry::KeyValue {
    fn from(plan_kind: PlanKind) -> Self {
        Self::new(PlanKind::KEY, plan_kind.to_string())
    }
}

impl PlanKind {
    const KEY: &str = "plan.kind";
}

#[derive(Debug, Clone, Copy)]
pub enum UpdateChannelKind {
    Stable,
    Canary,
}

impl fmt::Display for UpdateChannelKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stable => write!(f, "stable"),
            Self::Canary => write!(f, "canary"),
        }
    }
}

impl From<UpdateChannelKind> for opentelemetry::KeyValue {
    fn from(update_channel_kind: UpdateChannelKind) -> Self {
        Self::new(UpdateChannelKind::KEY, update_channel_kind.to_string())
    }
}

impl UpdateChannelKind {
    const KEY: &str = "update.channel";
}

/// Why a fetch of commit titles stored nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitTitlesFailureReason {
    /// GitHub rate limited the installation.
    RateLimited,
    /// GitHub refused to mint a read token.
    Mint,
    /// GitHub did not answer for every commit.
    Fetch,
    /// The titles did not store.
    Store,
    /// The queue was full, so the work waits for the next sweep.
    Dropped,
}

impl fmt::Display for CommitTitlesFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited => write!(f, "rate_limited"),
            Self::Mint => write!(f, "mint"),
            Self::Fetch => write!(f, "fetch"),
            Self::Store => write!(f, "store"),
            Self::Dropped => write!(f, "dropped"),
        }
    }
}

impl From<CommitTitlesFailureReason> for opentelemetry::KeyValue {
    fn from(reason: CommitTitlesFailureReason) -> Self {
        Self::new(CommitTitlesFailureReason::KEY, reason.to_string())
    }
}

impl CommitTitlesFailureReason {
    const KEY: &str = "commit_titles.failure";
}

/// The limit that kept a line from its changepoint scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangepointSkipReason {
    /// The metrics of the line.
    Metrics,
    /// The work of its analysis.
    Work,
}

impl fmt::Display for ChangepointSkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Metrics => write!(f, "metrics"),
            Self::Work => write!(f, "work"),
        }
    }
}

impl From<ChangepointSkipReason> for opentelemetry::KeyValue {
    fn from(reason: ChangepointSkipReason) -> Self {
        Self::new(ChangepointSkipReason::KEY, reason.to_string())
    }
}

impl ChangepointSkipReason {
    const KEY: &str = "reason";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReasonKind {
    Raid,
    Maintenance,
    Other,
}

impl fmt::Display for PauseReasonKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Raid => write!(f, "raid"),
            Self::Maintenance => write!(f, "maintenance"),
            Self::Other => write!(f, "other"),
        }
    }
}

impl From<PauseReasonKind> for opentelemetry::KeyValue {
    fn from(reason_kind: PauseReasonKind) -> Self {
        Self::new(PauseReasonKind::KEY, reason_kind.to_string())
    }
}

impl PauseReasonKind {
    const KEY: &str = "pause.reason";
}

#[derive(Debug, Clone, Copy)]
pub enum ProjectKeyAuthFailureReason {
    Invalid,
    NotFound,
}

impl fmt::Display for ProjectKeyAuthFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid => write!(f, "invalid"),
            Self::NotFound => write!(f, "not_found"),
        }
    }
}

impl From<ProjectKeyAuthFailureReason> for opentelemetry::KeyValue {
    fn from(reason: ProjectKeyAuthFailureReason) -> Self {
        Self::new(ProjectKeyAuthFailureReason::KEY, reason.to_string())
    }
}

impl ProjectKeyAuthFailureReason {
    const KEY: &str = "reason";
}

/// Why a job got no CI token.
#[derive(Debug, Clone, Copy)]
pub enum CiTokenRefusalReason {
    /// The project needs no credential.
    Unclaimed,
    TokenInvalid,
    IssuerRefused,
    GitHubUnreachable,
    ConsoleUrlLocal,
    NotFound,
    LicenseMissing,
    EventRefused,
    OwnerChanged,
    NameMismatch,
    Suspended,
}

impl fmt::Display for CiTokenRefusalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unclaimed => write!(f, "unclaimed"),
            Self::TokenInvalid => write!(f, "token_invalid"),
            Self::IssuerRefused => write!(f, "issuer_refused"),
            Self::GitHubUnreachable => write!(f, "github_unreachable"),
            Self::ConsoleUrlLocal => write!(f, "console_url_local"),
            Self::NotFound => write!(f, "not_found"),
            Self::LicenseMissing => write!(f, "license_missing"),
            Self::EventRefused => write!(f, "event_refused"),
            Self::OwnerChanged => write!(f, "owner_changed"),
            Self::NameMismatch => write!(f, "name_mismatch"),
            Self::Suspended => write!(f, "suspended"),
        }
    }
}

impl From<CiTokenRefusalReason> for opentelemetry::KeyValue {
    fn from(reason: CiTokenRefusalReason) -> Self {
        Self::new(CiTokenRefusalReason::KEY, reason.to_string())
    }
}

impl CiTokenRefusalReason {
    const KEY: &str = "reason";
}

/// Why a CI token that a request presented is not good.
#[derive(Debug, Clone, Copy)]
pub enum CiTokenAuthFailureReason {
    Invalid,
    NotFound,
    Expired,
    /// The access that gave the token has ended.
    Ended,
}

impl fmt::Display for CiTokenAuthFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid => write!(f, "invalid"),
            Self::NotFound => write!(f, "not_found"),
            Self::Expired => write!(f, "expired"),
            Self::Ended => write!(f, "ended"),
        }
    }
}

impl From<CiTokenAuthFailureReason> for opentelemetry::KeyValue {
    fn from(reason: CiTokenAuthFailureReason) -> Self {
        Self::new(CiTokenAuthFailureReason::KEY, reason.to_string())
    }
}

impl CiTokenAuthFailureReason {
    const KEY: &str = "reason";
}

#[derive(Debug, Clone, Copy)]
pub enum UserKeyAuthFailureReason {
    Invalid,
    NotFound,
    Revoked,
    Expired,
    Locked,
}

impl fmt::Display for UserKeyAuthFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid => write!(f, "invalid"),
            Self::NotFound => write!(f, "not_found"),
            Self::Revoked => write!(f, "revoked"),
            Self::Expired => write!(f, "expired"),
            Self::Locked => write!(f, "locked"),
        }
    }
}

impl From<UserKeyAuthFailureReason> for opentelemetry::KeyValue {
    fn from(reason: UserKeyAuthFailureReason) -> Self {
        Self::new(UserKeyAuthFailureReason::KEY, reason.to_string())
    }
}

impl UserKeyAuthFailureReason {
    const KEY: &str = "reason";
}

#[derive(Debug, Clone, Copy)]
pub enum SessionAuthFailureReason {
    Invalid,
    NotFound,
    Expired,
    Locked,
    CrossOrigin,
}

impl fmt::Display for SessionAuthFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid => write!(f, "invalid"),
            Self::NotFound => write!(f, "not_found"),
            Self::Expired => write!(f, "expired"),
            Self::Locked => write!(f, "locked"),
            Self::CrossOrigin => write!(f, "cross_origin"),
        }
    }
}

impl From<SessionAuthFailureReason> for opentelemetry::KeyValue {
    fn from(reason: SessionAuthFailureReason) -> Self {
        Self::new(SessionAuthFailureReason::KEY, reason.to_string())
    }
}

impl SessionAuthFailureReason {
    const KEY: &str = "reason";
}

#[derive(Debug, Clone, Copy)]
pub enum SignInRefusalReason {
    WrongCode,
    CodesPaused,
    TurnstileFailed,
    AddressCapped,
    ProviderRefused,
}

impl fmt::Display for SignInRefusalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongCode => write!(f, "wrong_code"),
            Self::CodesPaused => write!(f, "codes_paused"),
            Self::TurnstileFailed => write!(f, "turnstile_failed"),
            Self::AddressCapped => write!(f, "address_capped"),
            Self::ProviderRefused => write!(f, "provider_refused"),
        }
    }
}

impl From<SignInRefusalReason> for opentelemetry::KeyValue {
    fn from(reason: SignInRefusalReason) -> Self {
        Self::new(SignInRefusalReason::KEY, reason.to_string())
    }
}

impl SignInRefusalReason {
    const KEY: &str = "reason";
}

#[derive(Debug, Clone, Copy)]
pub enum OAuthTokenAuthFailureReason {
    Invalid,
    NotFound,
    Kind,
    Expired,
    GrantRevoked,
    GrantExpired,
    Resource,
    UnlistedClient,
    Locked,
    KeyRevoked,
    KeyExpired,
    /// A token presented to the REST API that it does not take: an outside app's, a refresh
    /// token, or an authorization code.
    RestApi,
    /// The Bencher CLI's token, presented to the MCP server or the user info endpoint.
    CliClient,
}

impl fmt::Display for OAuthTokenAuthFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid => write!(f, "invalid"),
            Self::NotFound => write!(f, "not_found"),
            Self::Kind => write!(f, "kind"),
            Self::Expired => write!(f, "expired"),
            Self::GrantRevoked => write!(f, "grant_revoked"),
            Self::GrantExpired => write!(f, "grant_expired"),
            Self::Resource => write!(f, "resource"),
            Self::UnlistedClient => write!(f, "unlisted_client"),
            Self::Locked => write!(f, "locked"),
            Self::KeyRevoked => write!(f, "key_revoked"),
            Self::KeyExpired => write!(f, "key_expired"),
            Self::RestApi => write!(f, "rest_api"),
            Self::CliClient => write!(f, "cli_client"),
        }
    }
}

impl From<OAuthTokenAuthFailureReason> for opentelemetry::KeyValue {
    fn from(reason: OAuthTokenAuthFailureReason) -> Self {
        Self::new(OAuthTokenAuthFailureReason::KEY, reason.to_string())
    }
}

impl OAuthTokenAuthFailureReason {
    const KEY: &str = "reason";
}

#[derive(Debug, Clone, Copy)]
pub enum OAuthAuthorizeFailureReason {
    InvalidRequest,
    InvalidClient,
    ClientFetch,
    ClientDocument,
    ClientBusy,
    Throttled,
    RedirectUri,
    ResponseType,
    Resource,
    ConsentRequired,
    LoginRequired,
    ServerError,
}

impl fmt::Display for OAuthAuthorizeFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest => write!(f, "invalid_request"),
            Self::InvalidClient => write!(f, "invalid_client"),
            Self::ClientFetch => write!(f, "client_fetch"),
            Self::ClientDocument => write!(f, "client_document"),
            Self::ClientBusy => write!(f, "client_busy"),
            Self::Throttled => write!(f, "throttled"),
            Self::RedirectUri => write!(f, "redirect_uri"),
            Self::ResponseType => write!(f, "response_type"),
            Self::Resource => write!(f, "resource"),
            Self::ConsentRequired => write!(f, "consent_required"),
            Self::LoginRequired => write!(f, "login_required"),
            Self::ServerError => write!(f, "server_error"),
        }
    }
}

impl From<OAuthAuthorizeFailureReason> for opentelemetry::KeyValue {
    fn from(reason: OAuthAuthorizeFailureReason) -> Self {
        Self::new(OAuthAuthorizeFailureReason::KEY, reason.to_string())
    }
}

impl OAuthAuthorizeFailureReason {
    const KEY: &str = "reason";
}

#[derive(Debug, Clone, Copy)]
pub enum OAuthConsentKind {
    ApproveSession,
    ApproveKey,
    Deny,
    /// An approval with too old a sign in, which denied the request.
    LoginRequired,
}

impl fmt::Display for OAuthConsentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApproveSession => write!(f, "approve_session"),
            Self::ApproveKey => write!(f, "approve_key"),
            Self::Deny => write!(f, "deny"),
            Self::LoginRequired => write!(f, "login_required"),
        }
    }
}

impl From<OAuthConsentKind> for opentelemetry::KeyValue {
    fn from(kind: OAuthConsentKind) -> Self {
        Self::new(OAuthConsentKind::KEY, kind.to_string())
    }
}

impl OAuthConsentKind {
    const KEY: &str = "kind";
}

#[derive(Debug, Clone, Copy)]
pub enum OAuthGrantKind {
    AuthorizationCode,
    RefreshToken,
}

impl fmt::Display for OAuthGrantKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthorizationCode => write!(f, "authorization_code"),
            Self::RefreshToken => write!(f, "refresh_token"),
        }
    }
}

impl From<OAuthGrantKind> for opentelemetry::KeyValue {
    fn from(kind: OAuthGrantKind) -> Self {
        Self::new(OAuthGrantKind::KEY, kind.to_string())
    }
}

impl OAuthGrantKind {
    const KEY: &str = "grant_type";
}

#[derive(Debug, Clone, Copy)]
pub enum OAuthTokenFailureReason {
    InvalidRequest,
    InvalidClient,
    UnsupportedGrantType,
    InvalidScope,
    InvalidTarget,
    Throttled,
    ServerError,
    UnknownCode,
    CodeReused,
    CodeExpired,
    OtherClient,
    RedirectUri,
    Resource,
    CodeVerifier,
    ResourceUnserved,
    UnlistedClient,
    UnknownToken,
    Vanished,
    NoChoice,
    SetupRefused,
    TokenKind,
    TokenReused,
    TokenExpired,
    GrantRevoked,
    GrantExpired,
    Locked,
    KeyRevoked,
    KeyExpired,
}

impl fmt::Display for OAuthTokenFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest => write!(f, "invalid_request"),
            Self::InvalidClient => write!(f, "invalid_client"),
            Self::UnsupportedGrantType => write!(f, "unsupported_grant_type"),
            Self::InvalidScope => write!(f, "invalid_scope"),
            Self::InvalidTarget => write!(f, "invalid_target"),
            Self::Throttled => write!(f, "throttled"),
            Self::ServerError => write!(f, "server_error"),
            Self::UnknownCode => write!(f, "unknown_code"),
            Self::CodeReused => write!(f, "code_reused"),
            Self::CodeExpired => write!(f, "code_expired"),
            Self::OtherClient => write!(f, "other_client"),
            Self::RedirectUri => write!(f, "redirect_uri"),
            Self::Resource => write!(f, "resource"),
            Self::CodeVerifier => write!(f, "code_verifier"),
            Self::ResourceUnserved => write!(f, "resource_unserved"),
            Self::UnlistedClient => write!(f, "unlisted_client"),
            Self::UnknownToken => write!(f, "unknown_token"),
            Self::Vanished => write!(f, "vanished"),
            Self::NoChoice => write!(f, "no_choice"),
            Self::SetupRefused => write!(f, "setup_refused"),
            Self::TokenKind => write!(f, "token_kind"),
            Self::TokenReused => write!(f, "token_reused"),
            Self::TokenExpired => write!(f, "token_expired"),
            Self::GrantRevoked => write!(f, "grant_revoked"),
            Self::GrantExpired => write!(f, "grant_expired"),
            Self::Locked => write!(f, "locked"),
            Self::KeyRevoked => write!(f, "key_revoked"),
            Self::KeyExpired => write!(f, "key_expired"),
        }
    }
}

impl From<OAuthTokenFailureReason> for opentelemetry::KeyValue {
    fn from(reason: OAuthTokenFailureReason) -> Self {
        Self::new(OAuthTokenFailureReason::KEY, reason.to_string())
    }
}

impl OAuthTokenFailureReason {
    const KEY: &str = "reason";
}

#[derive(Debug, Clone, Copy)]
pub enum OAuthRevokeKind {
    /// A refresh token, which revoked its grant.
    Grant,
    /// An access token, which was deleted.
    AccessToken,
    /// A token of another client, or of a dead grant, which changed nothing.
    Ignored,
    /// A token this server does not know.
    Unknown,
}

impl fmt::Display for OAuthRevokeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Grant => write!(f, "grant"),
            Self::AccessToken => write!(f, "access_token"),
            Self::Ignored => write!(f, "ignored"),
            Self::Unknown => write!(f, "unknown"),
        }
    }
}

impl From<OAuthRevokeKind> for opentelemetry::KeyValue {
    fn from(kind: OAuthRevokeKind) -> Self {
        Self::new(OAuthRevokeKind::KEY, kind.to_string())
    }
}

impl OAuthRevokeKind {
    const KEY: &str = "kind";
}

#[derive(Debug, Clone, Copy)]
pub enum McpChallengeKind {
    /// An anonymous caller that a tool refused, or that found nothing it may see.
    SignIn,
    /// An anonymous caller over its address's request limit.
    OverLimit,
    /// An access token whose scopes do not permit the tool.
    InsufficientScope,
}

impl fmt::Display for McpChallengeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SignIn => write!(f, "sign_in"),
            Self::OverLimit => write!(f, "over_limit"),
            Self::InsufficientScope => write!(f, "insufficient_scope"),
        }
    }
}

impl From<McpChallengeKind> for opentelemetry::KeyValue {
    fn from(kind: McpChallengeKind) -> Self {
        Self::new(McpChallengeKind::KEY, kind.to_string())
    }
}

impl McpChallengeKind {
    const KEY: &str = "kind";
}

#[derive(Debug, Clone, Copy)]
pub enum McpClientStyle {
    /// Answered in the tool result.
    ChatGpt,
    /// Answered with the HTTP status.
    Standard,
}

impl fmt::Display for McpClientStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChatGpt => write!(f, "chatgpt"),
            Self::Standard => write!(f, "standard"),
        }
    }
}

impl From<McpClientStyle> for opentelemetry::KeyValue {
    fn from(style: McpClientStyle) -> Self {
        Self::new(McpClientStyle::KEY, style.to_string())
    }
}

impl McpClientStyle {
    const KEY: &str = "client.style";
}

fn self_hosted_attributes(server_uuid: Uuid) -> Vec<opentelemetry::KeyValue> {
    const KEY: &str = "server.uuid";

    vec![opentelemetry::KeyValue::new(KEY, server_uuid.to_string())]
}
