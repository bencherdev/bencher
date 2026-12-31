#[cfg(feature = "plus")]
use bencher_billing::Biller;
#[cfg(feature = "plus")]
use bencher_callback::CallbackKey;
#[cfg(feature = "plus")]
use bencher_github_client::{GitHubActions, GitHubApp, GitHubClient};
#[cfg(feature = "plus")]
use bencher_google_client::GoogleClient;
#[cfg(feature = "plus")]
use bencher_license::Licensor;
#[cfg(feature = "plus")]
use bencher_oci_storage::OciStorage;
use std::sync::Arc;

use bencher_token::TokenKey;
use dropshot::HttpError;
use url::Url;

use crate::model::project::github_link::GitHubLinking;
use crate::model::user::sign_in::CodeKey;
#[cfg(feature = "plus")]
use crate::model::{organization::license::any_valid_license, project::QueryProject};

#[cfg(feature = "plus")]
mod alert_digests;
#[cfg(feature = "plus")]
mod callbacks;
#[cfg(feature = "plus")]
mod changepoints;
mod claims;
#[cfg(feature = "plus")]
mod commit_titles;
mod database;
#[cfg(feature = "plus")]
mod email_task;
#[cfg(feature = "plus")]
mod grace;
#[cfg(feature = "plus")]
mod handouts;
#[cfg(feature = "plus")]
mod heartbeat_tasks;
#[cfg(feature = "plus")]
mod indexer;
mod ip_key;
mod messenger;
#[cfg(feature = "plus")]
mod oauth;
#[cfg(feature = "plus")]
mod rate_limiting;
mod rbac;
mod relay;
mod remote_ip;
mod request_bodies;
#[cfg(feature = "plus")]
mod runner_update;
#[cfg(feature = "plus")]
mod stats;
#[cfg(feature = "plus")]
mod usage_alerts;

#[cfg(feature = "plus")]
pub use crate::model::project::artifact::{ArtifactLimit, ArtifactLimits};
#[cfg(feature = "plus")]
pub use alert_digests::AlertDigests;
#[cfg(feature = "plus")]
pub use bencher_turnstile::Turnstile;
#[cfg(feature = "plus")]
pub use callbacks::{CallbackSchedule, CallbackSettings, Callbacks, GitHubPosts};
#[cfg(feature = "plus")]
pub use changepoints::Changepoints;
#[cfg(feature = "plus")]
pub use claims::{ProcessingClaim, ProcessingJobs};
pub use claims::{ProcessingRuns, RunClaim};
#[cfg(feature = "plus")]
pub use commit_titles::CommitTitles;
pub use database::{Database, DbConnection, immediate_transaction};
#[cfg(feature = "plus")]
pub use grace::SHUTDOWN_GRACE;
#[cfg(feature = "plus")]
pub(crate) use grace::with_grace;
#[cfg(feature = "plus")]
pub use handouts::{Handouts, RunnerChannel};
#[cfg(feature = "plus")]
pub use heartbeat_tasks::HeartbeatTasks;
#[cfg(feature = "plus")]
pub use indexer::{IndexError, Indexer};
#[cfg(all(test, feature = "plus"))]
pub(crate) use messenger::FmtBody;
#[cfg(feature = "plus")]
pub use messenger::{
    AlertDigestBody, RunnerStatusBody, ServerStatsBody, UsageAlertBody, list_unsubscribe_url,
};
pub use messenger::{
    Body, Button, ButtonBody, Clipboard, Email, Message, Messenger, NewUserBody, SignInBody,
};
#[cfg(feature = "plus")]
pub use oauth::{OAuthServer, request_issuer};
#[cfg(feature = "plus")]
pub use rate_limiting::{
    HeaderMap, OAuthCredential, RateLimiting, RateLimitingError, RateLimitingPruneTask,
    SignInEmailCeiling, SignInEmailHold,
};
pub use rbac::{Rbac, RbacError};
pub use relay::Relay;
pub use request_bodies::{BodyEnd, RequestBodies};
#[cfg(feature = "plus")]
pub use runner_update::RunnerUpdate;
#[cfg(feature = "plus")]
pub use stats::StatsSettings;
#[cfg(feature = "plus")]
pub use tokio_util::sync::CancellationToken;
#[cfg(feature = "plus")]
pub use usage_alerts::UsageAlerts;

pub struct ApiContext {
    pub console_url: Url,
    /// Where the server itself reaches its console, when that is not `console_url`. It names a
    /// private network, so no answer holds it.
    #[cfg(feature = "plus")]
    pub internal_console_url: Option<Url>,
    pub request_body_max_bytes: usize,
    pub token_key: TokenKey,
    pub rbac: Rbac,
    pub messenger: Messenger,
    pub database: Database,
    pub relay: Relay,
    pub request_bodies: RequestBodies,
    /// The key sign-in codes are hashed under.
    pub code_key: CodeKey,
    #[cfg(feature = "plus")]
    pub rate_limiting: Arc<RateLimiting>,
    /// Join handle for the periodic rate limiting prune, so shutdown can wait for an in-flight save
    /// to finish before writing the final snapshot.
    #[cfg(feature = "plus")]
    pub rate_limiting_prune: RateLimitingPruneTask,
    #[cfg(feature = "plus")]
    pub github_client: Option<GitHubClient>,
    #[cfg(feature = "plus")]
    pub github_app: Option<Arc<GitHubApp>>,
    /// Checks the tokens of GitHub Actions jobs, on github.com or on the server's own GitHub.
    #[cfg(feature = "plus")]
    pub github_actions: Arc<GitHubActions>,
    #[cfg(feature = "plus")]
    pub google_client: Option<GoogleClient>,
    #[cfg(feature = "plus")]
    pub indexer: Option<Indexer>,
    #[cfg(feature = "plus")]
    pub stats: StatsSettings,
    #[cfg(feature = "plus")]
    pub biller: Option<Biller>,
    #[cfg(feature = "plus")]
    pub licensor: Licensor,
    /// Cloudflare Turnstile, which guards starting a sign-in by email where it is configured.
    #[cfg(feature = "plus")]
    pub turnstile: Option<Turnstile>,
    #[cfg(feature = "plus")]
    pub is_bencher_cloud: bool,
    #[cfg(feature = "plus")]
    pub registry_url: Url,
    #[cfg(feature = "plus")]
    pub oci_storage: OciStorage,
    /// The bytes of artifacts that each plan level may store.
    #[cfg(feature = "plus")]
    pub artifact_limits: ArtifactLimits,
    pub clock: bencher_json::Clock,
    #[cfg(feature = "plus")]
    pub heartbeat_timeout: std::time::Duration,
    /// How long one second of a runner's poll timeout lasts, and how often a held poll tries
    /// again to claim a job; a test server shortens it.
    #[cfg(feature = "plus")]
    pub poll_tick: std::time::Duration,
    #[cfg(feature = "plus")]
    pub job_timeout_grace_period: std::time::Duration,
    #[cfg(feature = "plus")]
    pub heartbeat_tasks: HeartbeatTasks,
    #[cfg(feature = "plus")]
    pub handouts: Handouts,
    #[cfg(feature = "plus")]
    pub processing_jobs: ProcessingJobs,
    pub processing_runs: ProcessingRuns,
    #[cfg(feature = "plus")]
    pub callback_key: CallbackKey,
    #[cfg(feature = "plus")]
    pub callbacks: Callbacks,
    /// Fetches each commit's title from GitHub, for a server with the GitHub App.
    #[cfg(feature = "plus")]
    pub commit_titles: CommitTitles,
    /// Scans each line a changepoint model watches after a report touches it.
    #[cfg(feature = "plus")]
    pub changepoints: Changepoints,
    /// Sends each user their daily alert digest, for a server with SMTP.
    #[cfg(feature = "plus")]
    pub alert_digests: AlertDigests,
    /// Sends each usage alert to the Leaders of its organization, for a server with SMTP.
    #[cfg(feature = "plus")]
    pub usage_alerts: UsageAlerts,
    /// Runner self-update URL construction and cloud channel checksum cache.
    #[cfg(feature = "plus")]
    pub runner_update: RunnerUpdate,
    /// Domain verification token served at `/.well-known/openai-apps-challenge`.
    #[cfg(feature = "plus")]
    pub openai_apps_challenge: Option<bencher_json::NonEmpty>,
    /// The OAuth authorization server, only when `plus.oauth` is configured.
    #[cfg(feature = "plus")]
    pub oauth: Option<OAuthServer>,
    /// Cancellation signal tripped on graceful shutdown so long-lived handlers (the runner WebSocket
    /// channel) can wind down and let `server.close()` complete. It also stops the periodic rate
    /// limiting prune.
    #[cfg(feature = "plus")]
    pub shutdown: CancellationToken,
}

#[macro_export]
macro_rules! public_conn {
    ($context:expr) => {
        &mut *$context.database.get_public_conn().await?
    };
    ($context:expr, $pub_user:expr) => {
        &mut *match $pub_user {
            $crate::model::user::public::PublicUser::Public(_) => {
                $context.database.get_public_conn().await?
            },
            $crate::model::user::public::PublicUser::Auth(_) => {
                $context.database.get_auth_conn().await?
            },
        }
    };
    ($context:expr, $pub_user:expr, |$conn:ident| $multi:expr) => {{
        let $conn = $crate::public_conn!($context, $pub_user);
        $multi
    }};
}

#[macro_export]
macro_rules! auth_conn {
    ($context:expr) => {
        &mut *$context.database.get_auth_conn().await?
    };
    ($context:expr, |$conn:ident| $multi:expr) => {{
        let $conn = $crate::auth_conn!($context);
        $multi
    }};
}

#[macro_export]
macro_rules! actor_conn {
    ($context:expr, $actor:expr) => {
        &mut *if $crate::model::user::actor::ApiActor::is_auth($actor) {
            $context.database.get_auth_conn().await?
        } else {
            $context.database.get_public_conn().await?
        }
    };
    ($context:expr, $actor:expr, |$conn:ident| $multi:expr) => {{
        let $conn = $crate::actor_conn!($context, $actor);
        $multi
    }};
}

#[macro_export]
macro_rules! write_conn {
    ($context:expr) => {
        &mut *$context.database.writer().await
    };
}

// `BEGIN IMMEDIATE` (not the diesel default `BEGIN` deferred): take the writer lock at
// transaction start. Deferred begins as a reader and fails the read→write upgrade with
// `SQLITE_BUSY_SNAPSHOT` (which bypasses `busy_timeout`) when the WAL has advanced since
// `BEGIN` — e.g. between a Litestream PASSIVE checkpoint and the first `INSERT`.
// `BEGIN IMMEDIATE` has no read-snapshot to invalidate, so contention waits via `busy_timeout`.
//
// Does NOT compose: nested calls fail with "cannot start a transaction within a transaction"
// (unlike `transaction()`, which auto-savepoints when nested). Helper functions called from
// inside an outer transaction must keep `transaction()`.
#[macro_export]
macro_rules! write_transaction {
    ($context:expr, |$conn:ident| $body:expr) => {{
        let mut __guard = $context.database.writer().await;
        $crate::context::immediate_transaction(&mut __guard, |$conn| $body)
    }};
}

impl ApiContext {
    /// The reader's IP address, for every per-IP limit: as the relay forwards it on a relayed
    /// request, and otherwise as the request's proxy headers name it.
    #[cfg(feature = "plus")]
    pub fn remote_ip(&self, log: &slog::Logger, headers: &HeaderMap) -> Option<std::net::IpAddr> {
        remote_ip::remote_ip(headers, &self.relay)
            .inspect(|remote_ip| {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserIp);
                slog::info!(log, "Remote IP"; "remote_ip" => %remote_ip);
            })
            .or_else(|| {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserIpNotFound);
                None
            })
    }

    #[cfg(feature = "plus")]
    pub fn github_linking(&self, conn: &mut DbConnection) -> Result<GitHubLinking, HttpError> {
        GitHubLinking::get(
            conn,
            self.github_app.as_deref(),
            &self.licensor,
            self.clock.now(),
        )
    }

    #[cfg(not(feature = "plus"))]
    pub fn github_linking(&self, _conn: &mut DbConnection) -> Result<GitHubLinking, HttpError> {
        Ok(GitHubLinking::Unavailable)
    }

    /// Whether the server may use its GitHub: github.com always, and a GitHub Enterprise Server
    /// while an organization on the server holds a valid license.
    #[cfg(feature = "plus")]
    pub async fn has_github_license(
        &self,
        host: &bencher_github_client::GitHubHost,
    ) -> Result<bool, HttpError> {
        Ok(host.is_github_com()
            || any_valid_license(public_conn!(self), &self.licensor, self.clock.now())?)
    }

    /// Refuse a GitHub feature on a GitHub Enterprise Server while no organization on the server
    /// holds a valid license (402).
    #[cfg(feature = "plus")]
    pub async fn check_github_license(
        &self,
        host: &bencher_github_client::GitHubHost,
    ) -> Result<(), HttpError> {
        if self.has_github_license(host).await? {
            Ok(())
        } else {
            Err(Self::github_license_missing(host))
        }
    }

    /// The refusal of a GitHub feature for want of a license.
    #[cfg(feature = "plus")]
    pub fn github_license_missing(host: &bencher_github_client::GitHubHost) -> HttpError {
        crate::error::api_error(
            crate::error::ErrorCode::EnterprisePlanRequired,
            format!(
                "This server's GitHub is the GitHub Enterprise Server at ({host}), which needs a valid Bencher Plus Enterprise license for at least one organization on the server."
            ),
        )
    }

    #[cfg(feature = "plus")]
    pub fn biller(&self) -> Result<&Biller, HttpError> {
        self.biller.as_ref().ok_or_else(|| {
            crate::error::api_error(
                crate::error::ErrorCode::BencherCloudOnly,
                "Tried to use a Bencher Cloud route when Self-Hosted",
            )
        })
    }

    #[cfg(feature = "plus")]
    pub fn registry_url(&self) -> &Url {
        &self.registry_url
    }

    /// The registry as Docker names it: its host, with its port if the URL has one.
    #[cfg(feature = "plus")]
    pub fn registry_host(&self) -> Result<bencher_json::NonEmpty, HttpError> {
        registry_host(&self.registry_url).parse().map_err(|e| {
            crate::error::issue_error(
                "The registry has no host",
                &format!(
                    "The configured registry URL ({}) has no host",
                    self.registry_url
                ),
                e,
            )
        })
    }

    #[cfg(feature = "plus")]
    pub fn oci_storage(&self) -> &OciStorage {
        &self.oci_storage
    }

    #[cfg(feature = "plus")]
    pub async fn update_index(&self, log: &slog::Logger, query_project: &QueryProject) {
        let Some(indexer) = &self.indexer else {
            return;
        };

        let url = match query_project.perf_url(&self.console_url) {
            Ok(Some(url)) => url,
            Ok(None) => return,
            Err(e) => {
                slog::error!(log, "{e}");
                #[cfg(feature = "sentry")]
                sentry::capture_error(&e);
                return;
            },
        };
        if let Err(e) = indexer.updated(url).await {
            slog::error!(log, "{e}");
            #[cfg(feature = "sentry")]
            sentry::capture_error(&e);
        }
    }

    #[cfg(feature = "plus")]
    pub async fn delete_index(&self, log: &slog::Logger, query_project: &QueryProject) {
        let Some(indexer) = &self.indexer else {
            return;
        };

        let url = match query_project.perf_url(&self.console_url) {
            Ok(Some(url)) => url,
            Ok(None) => return,
            Err(e) => {
                slog::error!(log, "{e}");
                #[cfg(feature = "sentry")]
                sentry::capture_error(&e);
                return;
            },
        };
        if let Err(e) = indexer.deleted(url).await {
            slog::error!(log, "{e}");
            #[cfg(feature = "sentry")]
            sentry::capture_error(&e);
        }
    }
}

#[cfg(feature = "plus")]
fn registry_host(registry_url: &Url) -> String {
    let host = registry_url.host_str().unwrap_or_default();
    if let Some(port) = registry_url.port() {
        format!("{host}:{port}")
    } else {
        host.to_owned()
    }
}

#[cfg(all(test, feature = "plus"))]
mod tests {
    use pretty_assertions::assert_eq;

    use super::registry_host;

    // Kills a registry with no port that Docker would look for at another one, and a scheme or a
    // path in its name.
    #[test]
    fn a_registry_is_named_by_its_host_and_its_own_port() {
        for (url, host) in [
            ("https://registry.example.com", "registry.example.com"),
            ("https://registry.example.com:443/", "registry.example.com"),
            ("http://localhost:6610/", "localhost:6610"),
            (
                "https://registry.example.com:8443",
                "registry.example.com:8443",
            ),
        ] {
            assert_eq!(registry_host(&url.parse().unwrap()), host, "{url}");
        }
    }
}
