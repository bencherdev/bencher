//! The stable code of every error the API returns, which its error body carries as `error_code`.

use std::fmt;

use crate::SignInRefusal;

/// A resource the API reads or writes, which its not-found and conflict errors name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BencherResource {
    Organization,
    OrganizationRole,
    Invite,
    Project,
    ProjectRole,
    ProjectKey,
    Report,
    ReportBenchmark,
    Plot,
    PlotBranch,
    PlotTestbed,
    PlotBenchmark,
    Branch,
    Head,
    Version,
    Commit,
    HeadVersion,
    Testbed,
    Benchmark,
    Variant,
    Measure,
    Metric,
    Threshold,
    Model,
    Boundary,
    Alert,
    Runner,
    RunnerSpec,
    Spec,
    Job,
    User,
    UserKey,
    Token,
    #[cfg(feature = "plus")]
    OAuthGrant,
    #[cfg(feature = "plus")]
    Plan,
    #[cfg(feature = "plus")]
    Sso,
    #[cfg(feature = "plus")]
    Server,
    #[cfg(feature = "plus")]
    LinkedRepository,
    #[cfg(feature = "plus")]
    CiAccess,
    #[cfg(feature = "plus")]
    ProjectSetup,
    #[cfg(feature = "plus")]
    Changepoint,
    #[cfg(feature = "plus")]
    Artifact,
}

impl BencherResource {
    /// Every resource.
    pub const ALL: &[Self] = &[
        Self::Organization,
        Self::OrganizationRole,
        Self::Invite,
        Self::Project,
        Self::ProjectRole,
        Self::ProjectKey,
        Self::Report,
        Self::ReportBenchmark,
        Self::Plot,
        Self::PlotBranch,
        Self::PlotTestbed,
        Self::PlotBenchmark,
        Self::Branch,
        Self::Head,
        Self::Version,
        Self::Commit,
        Self::HeadVersion,
        Self::Testbed,
        Self::Benchmark,
        Self::Variant,
        Self::Measure,
        Self::Metric,
        Self::Threshold,
        Self::Model,
        Self::Boundary,
        Self::Alert,
        Self::Runner,
        Self::RunnerSpec,
        Self::Spec,
        Self::Job,
        Self::User,
        Self::UserKey,
        Self::Token,
        #[cfg(feature = "plus")]
        Self::OAuthGrant,
        #[cfg(feature = "plus")]
        Self::Plan,
        #[cfg(feature = "plus")]
        Self::Sso,
        #[cfg(feature = "plus")]
        Self::Server,
        #[cfg(feature = "plus")]
        Self::LinkedRepository,
        #[cfg(feature = "plus")]
        Self::CiAccess,
        #[cfg(feature = "plus")]
        Self::ProjectSetup,
        #[cfg(feature = "plus")]
        Self::Changepoint,
        #[cfg(feature = "plus")]
        Self::Artifact,
    ];

    /// Every resource that an error can name as not found.
    pub const NOT_FOUND: &[Self] = &[
        Self::Organization,
        Self::OrganizationRole,
        Self::Invite,
        Self::Project,
        Self::ProjectKey,
        Self::Report,
        Self::ReportBenchmark,
        Self::Plot,
        Self::PlotBranch,
        Self::PlotTestbed,
        Self::PlotBenchmark,
        Self::Branch,
        Self::Head,
        Self::Version,
        Self::Commit,
        Self::HeadVersion,
        Self::Testbed,
        Self::Benchmark,
        Self::Variant,
        Self::Measure,
        Self::Metric,
        Self::Threshold,
        Self::Model,
        Self::Alert,
        Self::Runner,
        Self::RunnerSpec,
        Self::Spec,
        Self::Job,
        Self::User,
        Self::UserKey,
        Self::Token,
        #[cfg(feature = "plus")]
        Self::OAuthGrant,
        #[cfg(feature = "plus")]
        Self::Plan,
        #[cfg(feature = "plus")]
        Self::Sso,
        #[cfg(feature = "plus")]
        Self::Server,
        #[cfg(feature = "plus")]
        Self::LinkedRepository,
        #[cfg(feature = "plus")]
        Self::CiAccess,
        #[cfg(feature = "plus")]
        Self::ProjectSetup,
        #[cfg(feature = "plus")]
        Self::Changepoint,
        #[cfg(feature = "plus")]
        Self::Artifact,
    ];

    /// Every resource that an error can name as a conflict.
    pub const CONFLICT: &[Self] = &[
        Self::Organization,
        Self::OrganizationRole,
        Self::Project,
        Self::ProjectKey,
        Self::Report,
        Self::Plot,
        Self::Branch,
        Self::Version,
        Self::Testbed,
        Self::Benchmark,
        Self::Variant,
        Self::Measure,
        Self::Threshold,
        Self::Alert,
        Self::Runner,
        Self::RunnerSpec,
        Self::Spec,
        Self::Job,
        Self::User,
        Self::UserKey,
        Self::Token,
        #[cfg(feature = "plus")]
        Self::OAuthGrant,
        #[cfg(feature = "plus")]
        Self::Plan,
        #[cfg(feature = "plus")]
        Self::Sso,
        #[cfg(feature = "plus")]
        Self::Server,
        #[cfg(feature = "plus")]
        Self::LinkedRepository,
        #[cfg(feature = "plus")]
        Self::CiAccess,
        #[cfg(feature = "plus")]
        Self::Changepoint,
        #[cfg(feature = "plus")]
        Self::Artifact,
    ];

    /// The resource's name in an error code.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Organization => "organization",
            Self::OrganizationRole => "organization_role",
            Self::Invite => "invite",
            Self::Project => "project",
            Self::ProjectRole => "project_role",
            Self::ProjectKey => "project_key",
            Self::Report => "report",
            Self::ReportBenchmark => "report_benchmark",
            Self::Plot => "plot",
            Self::PlotBranch => "plot_branch",
            Self::PlotTestbed => "plot_testbed",
            Self::PlotBenchmark => "plot_benchmark",
            Self::Branch => "branch",
            Self::Head => "head",
            Self::Version => "version",
            Self::Commit => "commit",
            Self::HeadVersion => "head_version",
            Self::Testbed => "testbed",
            Self::Benchmark => "benchmark",
            Self::Variant => "variant",
            Self::Measure => "measure",
            Self::Metric => "metric",
            Self::Threshold => "threshold",
            Self::Model => "model",
            Self::Boundary => "boundary",
            Self::Alert => "alert",
            Self::Runner => "runner",
            Self::RunnerSpec => "runner_spec",
            Self::Spec => "spec",
            Self::Job => "job",
            Self::User => "user",
            Self::UserKey => "user_key",
            Self::Token => "token",
            #[cfg(feature = "plus")]
            Self::OAuthGrant => "oauth_grant",
            #[cfg(feature = "plus")]
            Self::Plan => "plan",
            #[cfg(feature = "plus")]
            Self::Sso => "sso",
            #[cfg(feature = "plus")]
            Self::Server => "server",
            #[cfg(feature = "plus")]
            Self::LinkedRepository => "linked_repository",
            #[cfg(feature = "plus")]
            Self::CiAccess => "ci_access",
            #[cfg(feature = "plus")]
            Self::ProjectSetup => "project_setup",
            #[cfg(feature = "plus")]
            Self::Changepoint => "changepoint",
            #[cfg(feature = "plus")]
            Self::Artifact => "artifact",
        }
    }
}

impl fmt::Display for BencherResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Organization => "Organization",
            Self::OrganizationRole => "Organization Role",
            Self::Invite => "Invite",
            Self::Project => "Project",
            Self::ProjectRole => "Project Role",
            Self::ProjectKey => "Project Key",
            Self::Report => "Report",
            Self::ReportBenchmark => "Report Benchmark",
            Self::Plot => "Plot",
            Self::PlotBranch => "Plot Branch",
            Self::PlotTestbed => "Plot Testbed",
            Self::PlotBenchmark => "Plot Benchmark",
            Self::Branch => "Branch",
            Self::Head => "Head",
            Self::Commit => "Commit",
            Self::Version => "Version",
            Self::HeadVersion => "Head Version",
            Self::Testbed => "Testbed",
            Self::Benchmark => "Benchmark",
            Self::Variant => "Variant",
            Self::Measure => "Measure",
            Self::Metric => "Metric",
            Self::Threshold => "Threshold",
            Self::Model => "Model",
            Self::Boundary => "Boundary",
            Self::Alert => "Alert",
            Self::Runner => "Runner",
            Self::RunnerSpec => "Runner Spec",
            Self::Spec => "Spec",
            Self::Job => "Job",
            Self::User => "User",
            Self::UserKey => "User Key",
            Self::Token => "Token",
            #[cfg(feature = "plus")]
            Self::OAuthGrant => "OAuth Grant",
            #[cfg(feature = "plus")]
            Self::Plan => "Plan",
            #[cfg(feature = "plus")]
            Self::Sso => "SSO",
            #[cfg(feature = "plus")]
            Self::Server => "Server",
            #[cfg(feature = "plus")]
            Self::LinkedRepository => "Linked Repository",
            #[cfg(feature = "plus")]
            Self::CiAccess => "CI Access",
            #[cfg(feature = "plus")]
            Self::ProjectSetup => "Project Setup",
            #[cfg(feature = "plus")]
            Self::Changepoint => "Changepoint",
            #[cfg(feature = "plus")]
            Self::Artifact => "Artifact",
        })
    }
}

macro_rules! error_codes {
    ($($(#[$doc:meta])* $variant:ident = $code:literal, $status:literal, $cause:literal;)*) => {
        /// The stable code of an error, with its HTTP status and its cause.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum ErrorCode {
            /// A resource the request names does not exist, or the request may not see it.
            NotFound(BencherResource),
            /// A write conflicts with a resource that already exists.
            Conflict(BencherResource),
            /// A sign-in endpoint, or an action that needs a fresh sign-in, refused the request.
            SignIn(SignInRefusal),
            $($(#[$doc])* $variant,)*
        }

        impl ErrorCode {
            /// Every code with a cause of its own, besides the resource and sign-in codes.
            const CAUSES: &[Self] = &[$(Self::$variant,)*];

            /// Every code the API can return.
            pub fn all() -> Vec<Self> {
                Self::CAUSES
                    .iter()
                    .copied()
                    .chain(BencherResource::NOT_FOUND.iter().copied().map(Self::NotFound))
                    .chain(BencherResource::CONFLICT.iter().copied().map(Self::Conflict))
                    .chain(SignInRefusal::ALL.iter().copied().map(Self::SignIn))
                    .collect()
            }

            /// The code whose value is `code`, if the catalog lists one.
            pub fn from_code(code: &str) -> Option<Self> {
                Self::all().into_iter().find(|known| known.code() == code)
            }

            /// The code, as the error body's `error_code` carries it.
            pub fn code(self) -> String {
                match self {
                    Self::NotFound(resource) => format!("{}_not_found", resource.slug()),
                    Self::Conflict(resource) => format!("{}_conflict", resource.slug()),
                    Self::SignIn(refusal) => refusal.as_ref().to_owned(),
                    $(Self::$variant => $code.to_owned(),)*
                }
            }

            /// The HTTP status of the error.
            pub fn status(self) -> u16 {
                match self {
                    Self::NotFound(_) => 404,
                    Self::Conflict(_) => 409,
                    Self::SignIn(refusal) => refusal.status(),
                    $(Self::$variant => $status,)*
                }
            }

            /// The line that ends the error's message with its page.
            pub fn docs_line(self) -> String {
                docs_line(&self.code())
            }

            /// Why the error happens.
            pub fn cause(self) -> String {
                match self {
                    Self::NotFound(resource) => format!(
                        "The {resource} does not exist, or it is private and the request has no credential that can view it."
                    ),
                    Self::Conflict(resource) => format!(
                        "The write conflicts with an existing {resource}."
                    ),
                    Self::SignIn(refusal) => refusal.cause().to_owned(),
                    $(Self::$variant => $cause.to_owned(),)*
                }
            }
        }
    };
}

error_codes! {
    InternalError = "internal_error", 500, "The server failed in a way it did not expect. The message holds an error ID to quote in a report.";
    ServerBusy = "server_busy", 503, "The server could not finish the request right now. A retry is likely to succeed.";
    ServerUnhealthy = "server_unhealthy", 503, "The server could not reach its database.";
    GitHubUnreachable = "github_unreachable", 503, "The server cannot read the signing keys of GitHub Actions, or the repository, from GitHub.";
    BillingUnavailable = "billing_unavailable", 503, "The billing provider did not answer, so the plan could not be read or changed.";
    DocsUnavailable = "docs_unavailable", 503, "The server could not read the docs from its Bencher Console.";
    InvalidCredential = "invalid_credential", 401, "The credential is not valid: it is unknown, revoked, or expired, or its user is locked.";
    AuthenticationRequired = "authentication_required", 401, "The request needs a credential, such as an API key, and it sent none.";
    TokenNotAccepted = "token_not_accepted", 401, "The credential is a kind of token that this endpoint does not accept.";
    ExecutionTokenInvalid = "execution_token_invalid", 401, "The runner's execution token is not valid: it expired, or its execution is gone.";
    OidcTokenInvalid = "oidc_token_invalid", 401, "The OIDC token of the GitHub Actions job is missing or not valid: its signature, its audience, its time, or a claim. The message names the check that failed.";
    OidcIssuerRefused = "oidc_issuer_refused", 401, "The job's OIDC token is not from the GitHub that the server trusts.";
    WebhookSignatureInvalid = "webhook_signature_invalid", 401, "The GitHub webhook's signature does not match the server's GitHub App secret.";
    PermissionDenied = "permission_denied", 403, "The credential's user does not have the role that the action needs.";
    NotAServerAdmin = "not_a_server_admin", 403, "The action needs a server admin.";
    SessionRequired = "session_required", 403, "The action needs a browser session. An API key or token cannot take it.";
    ProjectKeyNotAllowed = "project_key_not_allowed", 403, "A project API key cannot take this action. Use a user API key or a session.";
    ApiTokenNotAllowed = "api_token_not_allowed", 403, "A user API token cannot take this action. Use a user API key or a session.";
    CiTokenNotAllowed = "ci_token_not_allowed", 403, "The CI token of a GitHub Actions job cannot take this action. Use an API key.";
    CiAccessNameMismatch = "ci_access_name_mismatch", 403, "The first job of the CI access runs in a repository with another name than the one that a person approved.";
    CiAccessOwnerChanged = "ci_access_owner_changed", 403, "The repository has another owner than when it got CI access, so the access has ended.";
    CiAccessSuspended = "ci_access_suspended", 403, "The GitHub App of the project's linked repository is suspended, so its CI access waits.";
    CiEventRefused = "ci_event_refused", 403, "The event that started the GitHub Actions job can come from someone who cannot write to the repository, so the job gets no CI token.";
    ForeignUserKey = "foreign_user_key", 403, "The user API key is not the key of the user the request is for.";
    GitHubGrantMismatch = "github_grant_mismatch", 403, "The GitHub grant or link was started for another project or by another user.";
    EnterprisePlanLocked = "enterprise_plan_locked", 403, "An Enterprise plan runs under a contract, so it cannot be ended or changed here.";
    StatsCloudOnly = "stats_cloud_only", 403, "Only Bencher Cloud receives server stats.";
    ExecutionTokenScope = "execution_token_scope", 403, "The runner's execution token does not reach this upload: another project, report, iteration, or artifact, or an execution that has its result.";
    ArtifactsNeedClaim = "artifacts_need_claim", 403, "The project is not claimed, so it cannot store artifacts.";
    InvalidQuery = "invalid_query", 400, "A query parameter is not valid, is out of range, or conflicts with another.";
    InvalidBody = "invalid_body", 400, "A field of the request body is not valid.";
    SetupChoiceMissing = "setup_choice_missing", 400, "The request to connect proposes a setup, and its approval has no choices for one.";
    ChangepointStatusFixed = "changepoint_status_fixed", 400, "The changepoint's status cannot change: only an active or a dismissed changepoint can be dismissed or made active.";
    GitHubGrantInvalid = "github_grant_invalid", 400, "The GitHub grant or link state is not valid.";
    GitHubRepositoriesUnreadable = "github_repositories_unreadable", 400, "GitHub did not return the user's repositories.";
    CiRepositoryUnreadable = "ci_repository_unreadable", 400, "GitHub shows the server no such public repository. Either the project is linked to a repository that has another name now, or neither the request nor the project has the repository's IDs.";
    WebhookPayloadInvalid = "webhook_payload_invalid", 400, "The GitHub webhook's payload is not valid JSON of the event it names.";
    NoMeteredPlan = "no_metered_plan", 400, "The organization has no metered subscription, so its plan cannot be updated.";
    PlanAttachRefused = "plan_attach_refused", 400, "The subscription cannot be attached to the organization.";
    RunProjectMissing = "run_project_missing", 400, "The run names no project, and it has no context to name one from.";
    ImageInvalid = "image_invalid", 400, "The image reference, its tag, its repository, or its digest is not valid, or it does not resolve.";
    GitHubApiUrlInvalid = "github_api_url_invalid", 400, "The GitHub API URL of the detached run is not valid.";
    TokenlessDispatch = "tokenless_dispatch", 400, "The detached run's callback is the token-free GitHub Actions dispatch that an old CLI sends, which the server no longer sends.";
    BmfVersionMismatch = "bmf_version_mismatch", 400, "The results are at a BMF version other than the report's, or the adapter reads another BMF version only.";
    UploadIncomplete = "upload_incomplete", 400, "The upload holds fewer bytes than it declared.";
    UploadDigestMismatch = "upload_digest_mismatch", 400, "The uploaded bytes do not hash to the digest the upload declared.";
    UploadInvalid = "upload_invalid", 400, "The uploaded content or its digest is not valid.";
    SpecMissing = "spec_missing", 400, "No spec was given, the testbed has none, and the server has no fallback spec.";
    ThresholdLimit = "threshold_limit", 400, "The branch, testbed, and measure already have as many thresholds with a model as they can.";
    ThresholdModelsVersion = "threshold_models_version", 400, "The report's thresholds do not fit its BMF version.";
    ThresholdModelInvalid = "threshold_model_invalid", 400, "The threshold model is not valid, or its test does not fit the threshold's slot.";
    KeyTtlInvalid = "key_ttl_invalid", 400, "The API key's time to live is zero or longer than the server allows.";
    ProjectUrlInvalid = "project_url_invalid", 400, "The project URL does not use http or https.";
    AdapterFailed = "adapter_failed", 400, "The adapter could not read the benchmark results.";
    ParameterKeyReserved = "parameter_key_reserved", 400, "A parameter key reads as if it starts with `bencher.`, and only Bencher writes such a key.";
    PlotInvalid = "plot_invalid", 400, "The plot has too few or too many entries of a dimension, or a formula that it cannot draw.";
    PlotLimit = "plot_limit", 400, "The project already has as many plots as it can.";
    ToolArgumentsInvalid = "tool_arguments_invalid", 400, "The arguments of the MCP tool call are not valid.";
    PlanRequired = "plan_required", 402, "The action needs a Bencher Plus plan, such as a private project or a bare metal run.";
    EnterprisePlanRequired = "enterprise_plan_required", 402, "The action needs a Bencher Plus Enterprise plan or license.";
    SignInProviderUnavailable = "sign_in_provider_unavailable", 402, "The server cannot sign in with this provider: it is not configured, or no organization holds an Enterprise license.";
    LicenseInvalid = "license_invalid", 402, "The organization's license is not valid.";
    UploadNotFound = "upload_not_found", 404, "The upload does not exist, or it has ended.";
    GitHubNotConfigured = "github_not_configured", 404, "The server has no GitHub App, so a project cannot link a GitHub repository, and a detached run's check and pull request comment cannot be posted.";
    ChallengeNotConfigured = "challenge_not_configured", 404, "The server has no apps challenge configured.";
    OAuthNotConfigured = "oauth_not_configured", 404, "The server has no OAuth or OpenID Connect configured.";
    OAuthRequestNotFound = "oauth_request_not_found", 404, "The request to connect does not exist, or it has expired.";
    SubscriptionNotFound = "subscription_not_found", 404, "The billing provider has no such subscription.";
    DocsNotFound = "docs_not_found", 404, "The docs have no such page, or the page has no such section.";
    StatsUnavailable = "stats_unavailable", 404, "The server could not open its database to count its stats.";
    StatsInterrupted = "stats_interrupted", 408, "Counting the server's stats was interrupted.";
    ThresholdBoundaryFailed = "threshold_boundary_failed", 400, "The threshold could not compute a boundary limit from its history.";
    HistoryUnavailable = "history_unavailable", 404, "The server could not read the history a threshold checks.";
    ResourceDeleted = "resource_deleted", 404, "A resource that the write names, such as a branch, measure, threshold, or report, was deleted before the write. The message lists what it can be.";
    AlreadyRevoked = "already_revoked", 409, "The API key or token was already revoked.";
    EmptyVariant = "empty_variant", 409, "A benchmark's empty variant cannot be deleted. Archive it, or delete the benchmark.";
    NewerLicenseHeld = "newer_license_held", 409, "The organization holds a license whose term ends after this one's.";
    AlreadyAMember = "already_a_member", 409, "The email already belongs to a member of the organization.";
    LastLeader = "last_leader", 409, "The organization's last leader cannot leave or lose the role.";
    LastSignInProvider = "last_sign_in_provider", 409, "The server sends no email, so the linked account is the only way that the user can sign in.";
    AlreadyClaimed = "already_claimed", 409, "The organization has already been claimed.";
    UploadDeleted = "upload_deleted", 409, "The upload's bytes were deleted before it finished. Upload the file again.";
    DetachedRunCannotPost = "detached_run_cannot_post", 409, "The server cannot post the detached run's check and pull request comment: the project is not claimed, has no linked repository, or its link is disconnected or names another repository.";
    CiAccessUnclaimed = "ci_access_unclaimed", 409, "The project is public and not claimed, so a run needs no credential.";
    CiConsoleUrlLocal = "ci_console_url_local", 409, "The server's `console.url` is an address of its own machine, such as `localhost`. Other servers have that address too, so this server cannot give a repository CI access.";
    CiRepositoryMismatch = "ci_repository_mismatch", 409, "The project's linked repository or its CI access names another repository.";
    CiRepositoryMoved = "ci_repository_moved", 409, "GitHub answers the repository's name with a repository of another owner.";
    RunnerArchived = "runner_archived", 409, "The runner is archived, so its key cannot be rotated.";
    OAuthRequestAnswered = "oauth_request_answered", 409, "The request to connect was already answered.";
    SetupRefused = "setup_refused", 409, "Something is in the way of the setup, such as a project that another approval of it made with the other visibility. The message names it.";
    RateLimited = "rate_limited", 429, "The request is over a rate limit that a wait clears. The message names the limit.";
    UnclaimedDailyLimit = "unclaimed_daily_limit", 429, "An unclaimed organization or project reached its daily limit. Claiming it raises the limit.";
    FreeDailyLimit = "free_daily_limit", 429, "A claimed organization with no plan reached its daily limit. A Bencher Plus plan raises the limit.";
    BandwidthLimit = "bandwidth_limit", 429, "The organization reached its daily image bandwidth limit. A wait or a larger plan clears it.";
    UploadStalled = "upload_stalled", 408, "The body of the request arrived too slowly, or it stopped part way.";
    ArtifactEvicted = "artifact_evicted", 410, "The artifact was evicted to keep its organization under its plan's limit, so its bytes are gone.";
    ArtifactLimit = "artifact_limit", 413, "The file would take the run's artifacts over the plan's limit.";
    UploadOverSize = "upload_over_size", 413, "The upload would hold more bytes than it declared.";
    UploadOffsetMismatch = "upload_offset_mismatch", 416, "The chunk does not start where the upload ends. Send the chunk that starts there.";
    BencherCloudOnly = "bencher_cloud_only", 423, "The route is for Bencher Cloud only.";
    CloudLicenseLocked = "cloud_license_locked", 423, "On Bencher Cloud, a license comes with the plan, so it cannot be set directly.";
}

macro_rules! cli_error_codes {
    ($($variant:ident = $code:literal, $cause:literal;)*) => {
        /// The stable code of an error the CLI raises on its own, with its cause.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum CliErrorCode {
            /// A cause the API names too, with the same fix.
            Api(ErrorCode),
            $($variant,)*
        }

        impl CliErrorCode {
            /// Every code the CLI raises on its own, besides the API codes it shares.
            pub const CAUSES: &[Self] = &[$(Self::$variant,)*];

            /// The code, as the CLI prints it.
            pub fn code(self) -> String {
                match self {
                    Self::Api(code) => code.code(),
                    $(Self::$variant => $code.to_owned(),)*
                }
            }

            /// Why the error happens.
            pub fn cause(self) -> String {
                match self {
                    Self::Api(code) => code.cause(),
                    $(Self::$variant => $cause.to_owned(),)*
                }
            }
        }
    };
}

cli_error_codes! {
    CliInternalError = "cli_internal_error", "The CLI failed in a way it did not expect.";
    ArgumentsInvalid = "arguments_invalid", "The command's arguments are not valid: an unknown flag, a missing value, or flags that conflict.";
    ApiUnreachable = "api_unreachable", "The CLI could not reach the API server within its attempts.";
    ApiResponseInvalid = "api_response_invalid", "The API server's answer is not what this CLI expects. The CLI and the server may be different versions.";
    ApiRefused = "api_refused", "The API server refused the request without a code, such as for a path it does not serve.";
    HostInvalid = "host_invalid", "The host URL is not valid.";
    CredentialMissing = "credential_missing", "The endpoint needs a credential, and the CLI found none.";
    ConsoleUrlInvalid = "console_url_invalid", "The server's Console URL is not valid.";
    CiOnTheFly = "ci_on_the_fly", "In CI, a run names no project, so it would create one on the fly.";
    CiProjectMissing = "ci_project_missing", "A GitHub Actions job of a private repository has no credential, and the project that its run names does not exist.";
    ProjectKeyRequiresProject = "project_key_requires_project", "A project API key reaches one project, so the run must name it.";
    JobRequiresProject = "job_requires_project", "Attaching to a job with `--job` needs its project.";
    CallbackInvalid = "callback_invalid", "The detached run's callback is not valid: its URL, a header, or its body.";
    DetachNeedsNewerServer = "detach_needs_newer_server", "The API server is too old to post a detached run's GitHub Check and pull request comment.";
    ProfileNeedsNewerServer = "profile_needs_newer_server", "The API server is too old for `bencher run --profile`.";
    BuildTimeNeedsCommand = "build_time_needs_command", "`--build-time` needs a benchmark command or an image to time.";
    ShellUnknown = "shell_unknown", "The CLI knows no default shell or shell flag for this platform.";
    NoCommand = "no_command", "The run has no benchmark command, results file, or results on standard input.";
    ExecWithShell = "exec_with_shell", "`--exec` runs the command without a shell, so it takes no shell or shell flag.";
    CommandFailed = "command_failed", "The benchmark command could not start or run.";
    CommandExitStatus = "command_exit_status", "The benchmark command exited with a non-zero status.";
    TooManyFiles = "too_many_files", "The run names more files than it may.";
    OutputFileUnreadable = "output_file_unreadable", "The CLI could not read a results file or the size of a file.";
    NameInvalid = "name_invalid", "A benchmark, measure, metric, or file name is not valid.";
    AlertsDetected = "alerts_detected", "The run generated an alert, and `--error-on-alert` was set.";
    JobFailed = "job_failed", "The bare metal job failed.";
    ImagePullRefused = "image_pull_refused", "The registry refused the pull of the bare metal job's image: the organization is over its daily limit of image transfer, the image's tag is missing, or the image is in another project.";
    JobCanceled = "job_canceled", "The bare metal job was canceled.";
    JobTimeout = "job_timeout", "The bare metal job did not finish in time.";
    AttachArtifacts = "attach_artifacts", "A job attached with `--job` keeps the artifacts it was submitted with, so it takes no `--artifact`.";
    ArtifactPathInvalid = "artifact_path_invalid", "An `--artifact` path is not valid.";
    ArtifactsNotStored = "artifacts_not_stored", "The CLI could not copy or store the run's artifacts.";
    ArtifactsNeedNewerServer = "artifacts_need_newer_server", "The API server is too old to store a report's artifacts.";
    RegistryLoginNeedsNewerServer = "registry_login_needs_newer_server", "The API server is too old for `bencher auth docker`, or has no Bencher Plus.";
    ArtifactOutputNeeded = "artifact_output_needed", "The artifact's own file name is not a plain file name or starts with a dot, or a file with that name exists, so the download needs `--output`.";
    ArtifactNotWritten = "artifact_not_written", "The CLI could not write the artifact to the file or to standard output.";
    ArtifactDownloadCut = "artifact_download_cut", "The connection dropped before the end of the artifact.";
    ArtifactMismatch = "artifact_mismatch", "The downloaded bytes do not have the size or the digest that the report states for the artifact.";
    CiCallbackTokenRemoved = "ci_callback_token_removed", "`--ci-callback-token` is removed: with `--detach`, the server posts the GitHub Check and pull request comment.";
    ThresholdTestMissing = "threshold_test_missing", "A threshold names a measure but no model test.";
    ThresholdMetricMissing = "threshold_metric_missing", "A threshold names no metric, which BMF version 1 or a changepoint model needs.";
    ThresholdNeedsBmfV1 = "threshold_needs_bmf_v1", "A threshold's metric, parameters, or changepoint model needs BMF version 1, but the report is read at version 0.";
    ThresholdOptionsMismatch = "threshold_options_mismatch", "There are more threshold options of one kind than thresholds to take them.";
    ParametersInvalid = "parameters_invalid", "The parameters filter is not valid JSON of parameters.";
    PlotFormulaInvalid = "plot_formula_invalid", "A formula of the plot could not be written for the API.";
    PlotMetricInvalid = "plot_metric_invalid", "`--metric _` draws every metric, so it takes no metric name beside it.";
    DimensionMissing = "dimension_missing", "The command names no dimension to archive.";
    DimensionInvalid = "dimension_invalid", "A dimension's UUID, slug, or name is not valid.";
    DimensionAmbiguous = "dimension_ambiguous", "More than one dimension has the name, so name it by its slug or UUID.";
    DimensionNotFound = "dimension_not_found", "No dimension of the project has the name.";
    MockParametersAtV0 = "mock_parameters_at_v0", "BMF version 0 results have no parameters.";
    MockFailure = "mock_failure", "`bencher mock --fail` failed, as it was asked to.";
    NoiseFailed = "noise_failed", "The noise benchmark could not run its I/O test.";
    DockerUnavailable = "docker_unavailable", "The CLI could not reach the Docker daemon.";
    DockerFailed = "docker_failed", "Docker could not pull, create, start, stop, or remove a container, an image, or a network.";
    DockerNetworkForeign = "docker_network_foreign", "A Docker network with the name already exists, and `bencher up` did not create it.";
    DockerLoginFailed = "docker_login_failed", "`docker` is missing, its config cannot be read, or `docker login` did not sign in to the project's registry.";
    GitHubEventInvalid = "github_event_invalid", "The GitHub Actions event, or a field of it, is missing or not valid.";
    GitHubPwnRequest = "github_pwn_request", "The workflow runs code from a fork with secrets in reach, so the CLI does not post to it.";
    GitHubApiFailed = "github_api_failed", "The GitHub API refused or failed a request to post the check or comment.";
    GitHubPermissionsMissing = "github_permissions_missing", "The workflow's token lacks the permissions to post the check or comment.";
    GitHubApiEnvInvalid = "github_api_env_invalid", "The GitHub API URL in `GITHUB_API_URL` is not valid.";
    GitHubOidcFailed = "github_oidc_failed", "GitHub gave the job no OIDC token, so the CLI could not get a CI token for the project.";
    BrowserSignInFailed = "browser_sign_in_failed", "The browser sign-in did not finish: the CLI could not listen for it, read it, or match it, or it timed out.";
    SignInDenied = "sign_in_denied", "The sign-in was denied in the browser.";
    SignInRefused = "sign_in_refused", "The server refused the CLI's sign-in.";
    CliSignInEnded = "cli_sign_in_ended", "The CLI's sign-in has ended.";
    SignInCodeInvalid = "sign_in_code_invalid", "The pasted sign-in code is not one the sign-in page shows.";
    SignInStoreFailed = "sign_in_store_failed", "The CLI could not read, write, or lock its stored sign-in.";
    ConfigDirMissing = "config_dir_missing", "The CLI found no config directory to keep its sign-in in.";
    KeychainFailed = "keychain_failed", "The OS keychain failed or did not answer.";
    ServerCannotSignInCli = "server_cannot_sign_in_cli", "The server has no sign-in for the CLI, or it is too old to say who signed in.";
    NotABencherServer = "not_a_bencher_server", "The host is not a Bencher API server.";
    ServerAnswerInvalid = "server_answer_invalid", "The server's answer to the sign-in is not valid, or a server that is not Bencher Cloud names the Bencher Console of Bencher Cloud as its own.";
    RepositoryMissing = "repository_missing", "`bencher init` ran outside of a git repository, or in one that it cannot read or that belongs to another user.";
    SetupNeedsNewerServer = "setup_needs_newer_server", "The server is too old to set up a repository with `bencher init`.";
    SetupRequestMissing = "setup_request_missing", "`bencher init --code` has a code, and this machine has no setup of the repository that waits for one.";
    SetupRequestEnded = "setup_request_ended", "The setup was not approved in time.";
    SetupCodeRefused = "setup_code_refused", "The code of the approval page is mistyped, expired, replaced by a newer one, or used. The setup is still open.";
    CredentialCannotRun = "credential_cannot_run", "The API key or the token of the environment, in `BENCHER_API_KEY` or `BENCHER_API_TOKEN`, cannot send runs to the project that `bencher init` sets up.";
}

impl CliErrorCode {
    /// The API codes whose cause and fix the CLI shares.
    pub const SHARED: &[Self] = &[
        Self::Api(ErrorCode::ThresholdModelInvalid),
        #[cfg(feature = "plus")]
        Self::Api(ErrorCode::NotFound(BencherResource::Artifact)),
        Self::Api(ErrorCode::SetupRefused),
    ];

    /// The line that ends the error's message with its page.
    pub fn docs_line(self) -> String {
        docs_line(&self.code())
    }
}

/// Where each code's page lives: its cause and its fix.
pub const ERROR_DOCS_URL: &str = "https://bencher.dev/docs/reference/errors/";

/// The line that ends an error's message with its code's page.
pub fn docs_line(code: &str) -> String {
    format!("Docs: {ERROR_DOCS_URL}{code}/")
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.code())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{BencherResource, ErrorCode};
    use crate::SignInRefusal;

    // Kills two codes that share a value, a code that is not snake_case, and a status that is
    // not an error.
    #[test]
    fn every_code_is_unique_snake_case_with_an_error_status() {
        let all = ErrorCode::all();
        let codes = all.iter().map(|code| code.code()).collect::<HashSet<_>>();
        assert_eq!(codes.len(), all.len());
        for code in all {
            let value = code.code();
            assert!(
                !value.is_empty()
                    && value
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    && !value.starts_with('_')
                    && !value.ends_with('_')
                    && !value.contains("__"),
                "{value}"
            );
            assert!((400..600).contains(&code.status()), "{value}");
            assert!(code.cause().ends_with('.'), "{value}");
        }
    }

    // Kills a CLI code that takes the value of an API code it does not share.
    #[test]
    fn cli_codes_are_unique_beside_the_api_codes() {
        let api = ErrorCode::all()
            .iter()
            .map(|code| code.code())
            .collect::<HashSet<_>>();
        let cli = super::CliErrorCode::CAUSES
            .iter()
            .map(|code| code.code())
            .collect::<HashSet<_>>();
        assert_eq!(cli.len(), super::CliErrorCode::CAUSES.len());
        assert!(
            api.is_disjoint(&cli),
            "{:?}",
            api.intersection(&cli).collect::<Vec<_>>()
        );
        for code in super::CliErrorCode::CAUSES {
            assert!(code.cause().ends_with('.'), "{code:?}");
        }
    }

    // Kills a sign-in code whose value changed: the console reads these values.
    #[test]
    fn sign_in_codes_keep_their_values() {
        for (refusal, value) in [
            (SignInRefusal::FreshSignIn, "fresh_sign_in"),
            (SignInRefusal::CrossOrigin, "cross_origin"),
            (SignInRefusal::TooManyAttempts, "too_many_attempts"),
            (SignInRefusal::TurnstileFailed, "turnstile_failed"),
        ] {
            assert_eq!(ErrorCode::SignIn(refusal).code(), value);
        }
        assert_eq!(ErrorCode::NotAServerAdmin.code(), "not_a_server_admin");
        assert_eq!(
            ErrorCode::from_code("fresh_sign_in"),
            Some(ErrorCode::SignIn(SignInRefusal::FreshSignIn))
        );
        assert_eq!(ErrorCode::from_code("Internal"), None);
    }

    // Kills a resource code that does not name its resource, and a resource left out of the list.
    #[test]
    fn resource_codes_name_their_resource() {
        assert_eq!(
            ErrorCode::NotFound(BencherResource::Project).code(),
            "project_not_found"
        );
        assert_eq!(
            ErrorCode::Conflict(BencherResource::OrganizationRole).code(),
            "organization_role_conflict"
        );
        assert_eq!(ErrorCode::NotFound(BencherResource::Branch).status(), 404);
        assert_eq!(ErrorCode::Conflict(BencherResource::Branch).status(), 409);
        let slugs = BencherResource::ALL
            .iter()
            .map(|resource| resource.slug())
            .collect::<HashSet<_>>();
        assert_eq!(slugs.len(), BencherResource::ALL.len());
    }
}
