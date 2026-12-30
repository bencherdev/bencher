use std::{path::PathBuf, sync::Arc};

use rustls::crypto::aws_lc_rs;

use bencher_config::DEFAULT_MAX_BODY_SIZE;
use bencher_endpoint::Registrar as _;
use bencher_json::{Email, EmailHash, SessionToken, SessionTokenHash};
use bencher_rbac::init_rbac;
use bencher_schema::{
    ApiContext,
    context::{Database, DbConnection, Messenger, Relay, RequestBodies},
    model::{
        organization::OrganizationId,
        user::{
            QueryUser,
            sign_in::{CODE_BUDGET, CodeKey},
        },
    },
    run_migrations_with_token_key, schema, test_db,
};
use bencher_token::{DEFAULT_SECRET_KEY, TokenKey};
use diesel::{
    Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    connection::SimpleConnection as _,
    r2d2::{ConnectionManager, CustomizeConnection, Pool},
};
use dropshot::{ApiDescription, ConfigDropshot, ConfigLogging, ConfigLoggingLevel, HttpServer};
use tempfile::TempDir;
use tokio::sync::{Mutex, OwnedMutexGuard, watch};

const ISSUER: &str = "http://localhost:3000";
/// How long a connection waits out another's lock, as the server's own connections do.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// Far longer than a request takes to pass its reads and queue on the API's writer.
const QUEUE_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(1);
/// Well under production's, so a test of an upload in chunks moves little, and over the 2 MiB blobs
/// that the registry's tests send, so each of those still fits one part.
#[cfg(feature = "plus")]
const CHUNK_SIZE: usize = 3 * 1024 * 1024;
/// A second of a runner's poll timeout, so a poll that finds no job ends at once.
#[cfg(feature = "plus")]
const POLL_TICK: std::time::Duration = std::time::Duration::from_millis(10);
/// The production schedule in milliseconds, so a test of a retry or of pacing never waits it out.
#[cfg(feature = "plus")]
const CALLBACK_SCHEDULE: bencher_schema::context::CallbackSchedule =
    bencher_schema::context::CallbackSchedule {
        retries: [
            std::time::Duration::from_millis(4),
            std::time::Duration::from_millis(16),
        ],
        spacing: std::time::Duration::from_millis(1),
    };

/// A test server for running API integration tests.
#[expect(
    clippy::partial_pub_fields,
    reason = "intentional mix of pub and private fields with accessors"
)]
pub struct TestServer {
    /// The Dropshot HTTP server (private - use `close()` to shut down)
    server: HttpServer<ApiContext>,
    /// HTTP client for making requests
    pub client: reqwest::Client,
    /// Base URL of the server
    pub url: String,
    /// Token key for generating test tokens (private - use `token_key()` accessor)
    token_key: TokenKey,
    /// Database path for test setup (private - use `db_conn()` accessor)
    db_path: String,
    /// Holds the database and, beside it, the registry: dropping it removes both
    _db_dir: TempDir,
    /// Receives every callback the server sends
    #[cfg(feature = "plus")]
    callback_sender: Arc<crate::RecordingSender>,
    /// The server's logger (private - use `log()` accessor)
    #[cfg(feature = "plus")]
    log: slog::Logger,
}

impl TestServer {
    /// Create a new test server with default settings.
    pub async fn new() -> Self {
        Self::build(None, None, None, None, None, None, false).await
    }

    /// Create a new test server that logs to `log` instead of stderr.
    pub async fn new_with_log(log: slog::Logger) -> Self {
        Self::build(None, None, None, None, None, Some(log), false).await
    }

    /// Create a new test server with custom upload timeout and max body size.
    #[cfg(feature = "plus")]
    pub async fn new_with_limits(upload_timeout: u64, max_body_size: u64) -> Self {
        Self::build(
            Some(upload_timeout),
            Some(max_body_size),
            None,
            None,
            None,
            None,
            false,
        )
        .await
    }

    /// Create a new test server with custom upload timeout, max body size, and injectable clock.
    #[cfg(feature = "plus")]
    pub async fn new_with_clock(
        upload_timeout: u64,
        max_body_size: u64,
        clock: bencher_json::Clock,
    ) -> Self {
        Self::build(
            Some(upload_timeout),
            Some(max_body_size),
            Some(clock),
            None,
            None,
            None,
            false,
        )
        .await
    }

    /// Create a new test server with an injectable clock that logs to `log` instead of stderr.
    #[cfg(feature = "plus")]
    pub async fn new_with_clock_and_log(clock: bencher_json::Clock, log: slog::Logger) -> Self {
        Self::build(None, None, Some(clock), None, None, Some(log), false).await
    }

    /// Create a new test server whose clock is frozen at the given time.
    #[cfg(feature = "plus")]
    pub async fn new_at(now: bencher_json::DateTime) -> Self {
        let clock = bencher_json::Clock::Custom(Arc::new(move || now));
        Self::build(None, None, Some(clock), None, None, None, false).await
    }

    /// Create a new test server with a custom runner self-update base URL.
    #[cfg(feature = "plus")]
    pub async fn new_with_runner_update_base_url(base_url: url::Url) -> Self {
        Self::build(None, None, None, Some(base_url), None, None, false).await
    }

    /// Create a new test server that also registers the Bencher Cloud only endpoints,
    /// with no biller and `is_bencher_cloud` still false.
    #[cfg(feature = "plus")]
    pub async fn new_with_cloud_routes() -> Self {
        Self::build(None, None, None, None, None, None, true).await
    }

    /// Create a new test server with custom creation rate limits.
    ///
    /// Only the database-backed creation ceilings move: the in-memory request
    /// limiters stay wide open, so a test reaches the ceiling it is testing rather
    /// than a throttle on the requests that get it there.
    #[cfg(feature = "plus")]
    pub async fn new_with_creation_limits(unclaimed_limit: u32, claimed_limit: u32) -> Self {
        Self::new_with_creation_and_plus_limits(unclaimed_limit, claimed_limit, u32::MAX).await
    }

    /// [`Self::new_with_creation_limits`] with the daily metrics limit of a paid
    /// organization set too.
    #[cfg(feature = "plus")]
    pub async fn new_with_creation_and_plus_limits(
        unclaimed_limit: u32,
        claimed_limit: u32,
        plus_limit: u32,
    ) -> Self {
        let rate_limiting =
            bencher_schema::context::RateLimiting::max_with_creation_and_plus_limits(
                unclaimed_limit,
                claimed_limit,
                plus_limit,
            );
        Self::build(None, None, None, None, Some(rate_limiting), None, false).await
    }

    /// Create a new test server with the default rate limits of Bencher Cloud.
    #[cfg(feature = "plus")]
    pub async fn new_with_default_rate_limits() -> Self {
        Self::new_with_rate_limiting(bencher_schema::context::RateLimiting::default()).await
    }

    /// Create a new test server with the given rate limits, in-memory request
    /// limiters included, for tests of the request throttle itself.
    #[cfg(feature = "plus")]
    pub async fn new_with_rate_limiting(
        rate_limiting: bencher_schema::context::RateLimiting,
    ) -> Self {
        Self::build(None, None, None, None, Some(rate_limiting), None, false).await
    }

    /// Create a new test server whose connections wait out another's lock for only
    /// `busy_timeout`, so a write behind [`Self::hold_the_write_lock`] fails soon.
    #[cfg(feature = "plus")]
    pub async fn new_with_busy_timeout(busy_timeout: std::time::Duration) -> Self {
        Self::new_with_options(TestServerOptions {
            busy_timeout: Some(busy_timeout),
            ..TestServerOptions::default()
        })
        .await
    }

    /// Create a new test server that serves `challenge` at `/.well-known/openai-apps-challenge`.
    #[cfg(feature = "plus")]
    pub async fn new_with_openai_apps_challenge(challenge: bencher_json::NonEmpty) -> Self {
        Self::new_with_options(TestServerOptions {
            openai_apps_challenge: Some(challenge),
            ..TestServerOptions::default()
        })
        .await
    }

    /// Create a new test server for Bencher Cloud, with its plan routes, whose every Stripe
    /// request goes to `stub`, and which signs licenses with the key that debug builds trust.
    #[cfg(feature = "plus")]
    pub async fn new_with_stripe(stub: &bencher_billing::stripe_stub::StripeStub) -> Self {
        Self::new_with_options(TestServerOptions {
            cloud_routes: true,
            cloud: Some(crate::license::stripe_cloud(stub)),
            ..TestServerOptions::default()
        })
        .await
    }

    /// Create a new test server with the GitHub App, whose every GitHub request goes to `base`,
    /// with an injectable clock that logs to `log`.
    #[cfg(feature = "plus")]
    pub async fn new_with_github(
        base: url::Url,
        clock: bencher_json::Clock,
        log: slog::Logger,
    ) -> Self {
        Self::new_with_options(TestServerOptions {
            clock: Some(clock),
            log: Some(log),
            github_client: Some(crate::helpers::github_client().with_base_url(base.clone())),
            github_app: Some(Arc::new(crate::github::app(base.clone()))),
            github_actions: Some(Arc::new(crate::github::actions(base))),
            ..TestServerOptions::default()
        })
        .await
    }

    /// Create a new test server whose GitHub App is on a GitHub Enterprise Server with its root at
    /// `root`, with an injectable clock that logs to `log`.
    #[cfg(feature = "plus")]
    pub async fn new_with_github_enterprise(
        root: url::Url,
        clock: bencher_json::Clock,
        log: slog::Logger,
    ) -> Self {
        Self::new_with_options(TestServerOptions {
            clock: Some(clock),
            log: Some(log),
            ..TestServerOptions::github_enterprise(root)
        })
        .await
    }

    #[cfg(feature = "plus")]
    async fn build(
        upload_timeout: Option<u64>,
        max_body_size: Option<u64>,
        clock: Option<bencher_json::Clock>,
        runner_update_base_url: Option<url::Url>,
        rate_limiting: Option<bencher_schema::context::RateLimiting>,
        log: Option<slog::Logger>,
        cloud_routes: bool,
    ) -> Self {
        Self::new_with_options(TestServerOptions {
            upload_timeout,
            max_body_size,
            clock,
            runner_update_base_url,
            heartbeat_timeout: None,
            grace_period: None,
            rate_limiting,
            log,
            cloud_routes,
            openai_apps_challenge: None,
            oauth: None,
            github_client: None,
            github_app: None,
            github_actions: None,
            google_client: None,
            relay_secret: None,
            turnstile: None,
            messenger: None,
            http_options: false,
            changepoints_held: false,
            cloud: None,
            artifact_limits: None,
            poll_tick: None,
            callback_schedule: None,
            busy_timeout: None,
            console_url: None,
            internal_console_url: None,
            rbac: None,
        })
        .await
    }

    /// Create a new test server with any of its settings changed from the defaults.
    /// The server is built at the call, so a caller's future never holds the options.
    #[cfg(feature = "plus")]
    pub fn new_with_options(options: TestServerOptions) -> std::future::Ready<Self> {
        let (db_path, db_dir) = temp_database();
        std::future::ready(Self::with_database(options, db_path, db_dir))
    }

    /// Stop this server and start another on the same database file, with these settings and
    /// nothing else carried over, as the API's own restart does.
    #[cfg(feature = "plus")]
    pub async fn restart(self, options: TestServerOptions) -> Self {
        let Self {
            server,
            db_path,
            _db_dir: db_dir,
            ..
        } = self;
        Self::shut_down(server).await;
        Self::with_database(options, db_path, db_dir)
    }

    #[cfg(feature = "plus")]
    fn with_database(options: TestServerOptions, db_path: String, db_dir: TempDir) -> Self {
        let TestServerOptions {
            upload_timeout,
            max_body_size,
            clock,
            runner_update_base_url,
            heartbeat_timeout,
            grace_period,
            rate_limiting,
            log,
            cloud_routes,
            openai_apps_challenge,
            oauth,
            github_client,
            github_app,
            github_actions,
            google_client,
            relay_secret,
            turnstile,
            messenger,
            http_options,
            changepoints_held,
            cloud,
            artifact_limits,
            poll_tick,
            callback_schedule,
            busy_timeout,
            console_url,
            internal_console_url,
            rbac,
        } = options;
        // Create logger early so it can be used for OCI storage
        let log = log.unwrap_or_else(stderr_logger);

        // Build minimal ApiContext
        let database = database_at(&db_path, busy_timeout.unwrap_or(BUSY_TIMEOUT));
        let clock = clock.unwrap_or(bencher_json::Clock::System);
        let callback_key = callback_key();
        let tasks = BackgroundTasks::spawn(
            &log,
            &database,
            &callback_key,
            &clock,
            github_app.as_ref(),
            callback_schedule.unwrap_or(CALLBACK_SCHEDULE),
            changepoints_held,
        );
        let console_url = console_url.unwrap_or_else(default_console_url);
        let messenger = messenger.unwrap_or_default();
        let context = ApiContext {
            // First, since it needs some of what the fields below take.
            usage_alerts: usage_alerts(&log, &database, &tasks, &clock, &messenger, &console_url),
            console_url,
            internal_console_url,
            request_body_max_bytes: request_body_max_bytes(max_body_size),
            token_key: issuer_token_key(),
            rbac: policy(rbac),
            messenger,
            database,
            relay: Relay::new(relay_secret.as_ref()),
            request_bodies: RequestBodies::default(),
            code_key: code_key(),
            rate_limiting: rate_limits(rate_limiting),
            // The test server never spawns the periodic prune, so the slot stays empty.
            rate_limiting_prune: bencher_schema::context::RateLimitingPruneTask::default(),
            github_client,
            github_app,
            github_actions: github_actions.unwrap_or_else(crate::github::unreachable_actions),
            google_client,
            indexer: None,
            stats: bencher_schema::context::StatsSettings::default(),
            is_bencher_cloud: cloud.is_some(),
            biller: cloud.as_ref().map(|cloud| cloud.biller.clone()),
            licensor: cloud.map_or_else(self_hosted_licensor, |cloud| cloud.licensor),
            turnstile,
            clock: clock.clone(),
            registry_url: bencher_json::LOCALHOST_BENCHER_REGISTRY_URL.clone(),
            oci_storage: oci_storage(&log, &db_path, upload_timeout, max_body_size, clock),
            artifact_limits: artifact_limits.unwrap_or_default(),
            heartbeat_timeout: heartbeat_timeout.unwrap_or(std::time::Duration::from_secs(5)),
            poll_tick: poll_tick.unwrap_or(POLL_TICK),
            job_timeout_grace_period: grace_period.unwrap_or(std::time::Duration::from_mins(1)),
            heartbeat_tasks: bencher_schema::context::HeartbeatTasks::new(),
            handouts: bencher_schema::context::Handouts::new(),
            processing_jobs: bencher_schema::context::ProcessingJobs::default(),
            processing_runs: bencher_schema::context::ProcessingRuns::default(),
            callback_key,
            callbacks: tasks.callbacks,
            commit_titles: tasks.commit_titles,
            changepoints: tasks.changepoints,
            // The digest task has its own tests, so a test server sends no digest.
            alert_digests: bencher_schema::context::AlertDigests::none(),
            runner_update: bencher_schema::context::RunnerUpdate::new(runner_update_base_url),
            openai_apps_challenge,
            oauth,
            shutdown: tasks.shutdown,
        };

        Self::start_server(
            context,
            &log,
            issuer_token_key(),
            db_path,
            db_dir,
            tasks.callback_sender,
            Routes::new(cloud_routes, http_options),
        )
    }

    #[cfg(not(feature = "plus"))]
    #[expect(
        clippy::expect_used,
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        reason = "test server setup with fallible init; async for API parity"
    )]
    async fn build(
        upload_timeout: Option<u64>,
        max_body_size: Option<u64>,
        _clock: Option<()>,
        _runner_update_base_url: Option<url::Url>,
        _rate_limiting: Option<()>,
        log: Option<slog::Logger>,
        _cloud_routes: bool,
    ) -> Self {
        let log = log.unwrap_or_else(stderr_logger);

        let (db_path, db_dir) = temp_database();
        let database = database_at(&db_path, BUSY_TIMEOUT);

        // Build minimal ApiContext
        let token_key = issuer_token_key();
        let rbac = init_rbac().expect("Failed to init RBAC").into();

        let _ = (upload_timeout, max_body_size);
        let context = ApiContext {
            console_url: default_console_url(),
            request_body_max_bytes: DEFAULT_MAX_BODY_SIZE,
            token_key: issuer_token_key(),
            rbac,
            messenger: Messenger::default(),
            database,
            relay: Relay::new(None),
            request_bodies: RequestBodies::default(),
            code_key: code_key(),
            clock: bencher_json::Clock::System,
            processing_runs: bencher_schema::context::ProcessingRuns::default(),
        };

        Self::start_server(context, &log, token_key, db_path, db_dir)
    }

    #[expect(clippy::expect_used, reason = "test server startup with fallible init")]
    fn start_server(
        context: ApiContext,
        log: &slog::Logger,
        token_key: TokenKey,
        db_path: String,
        db_dir: TempDir,
        #[cfg(feature = "plus")] callback_sender: Arc<crate::RecordingSender>,
        #[cfg(feature = "plus")] routes: Routes,
    ) -> Self {
        // Create API description and register endpoints
        let mut api_description = ApiDescription::new();
        #[cfg(feature = "plus")]
        bencher_api::api::Api::register(&mut api_description, routes.http_options, routes.cloud)
            .expect("Failed to register endpoints");
        #[cfg(not(feature = "plus"))]
        bencher_api::api::Api::register(
            &mut api_description,
            false, // http_options
        )
        .expect("Failed to register endpoints");

        // Configure server to bind to random port
        let config = ConfigDropshot {
            bind_address: "127.0.0.1:0".parse().expect("Invalid bind address"),
            default_request_body_max_bytes: DEFAULT_MAX_BODY_SIZE,
            default_handler_task_mode: dropshot::HandlerTaskMode::Detached,
            log_headers: Vec::new(),
            compression: dropshot::CompressionConfig::default(),
        };

        // Start the server
        let server = dropshot::HttpServerStarter::new(&config, api_description, context, log)
            .expect("Failed to create server")
            .start();

        let url = format!("http://{}", server.local_addr());

        let _provider = aws_lc_rs::default_provider().install_default();

        // The server speaks plain HTTP on this machine, so the client loads no root certificates and
        // uses no proxy.
        let client = reqwest::Client::builder()
            .no_proxy()
            .tls_certs_only([])
            .build()
            .expect("Failed to create HTTP client");

        Self {
            server,
            client,
            url,
            token_key,
            db_path,
            _db_dir: db_dir,
            #[cfg(feature = "plus")]
            callback_sender,
            #[cfg(feature = "plus")]
            log: log.clone(),
        }
    }

    /// Get the shared API context for direct access (e.g. OCI storage, clock).
    pub fn context(&self) -> &ApiContext {
        self.server.app_private()
    }

    /// Hold the API's writer, so every request that writes queues on it until the hold drops.
    pub async fn hold_the_writer(&self) -> WriterHold {
        let database = &self.context().database;
        let writer = Arc::clone(&database.connection).lock_owned().await;
        let waits = database.writer_waits.subscribe();
        let queued = *waits.borrow();
        WriterHold {
            writer,
            waits,
            queued,
        }
    }

    /// Send each request while holding the API's writer, each batch once the batch before it has
    /// queued on the writer, then let the writer go, and return each status and body in order.
    /// The writer is a FIFO lock, so the requests write in the order of their batches.
    #[expect(clippy::expect_used, reason = "test helper sending requests")]
    pub async fn send_behind_the_writer(
        &self,
        batches: Vec<Vec<reqwest::RequestBuilder>>,
    ) -> Vec<(reqwest::StatusCode, String)> {
        let mut writer = self.hold_the_writer().await;
        let mut sends = tokio::task::JoinSet::new();
        let mut i = 0;
        for batch in batches {
            let requests = batch.len();
            for request in batch {
                sends.spawn(async move {
                    let resp = request.send().await.expect("Request failed");
                    let status = resp.status();
                    let body = resp.text().await.expect("Failed to read response");
                    (i, status, body)
                });
                i += 1;
            }
            writer.until_queued(requests).await;
        }
        drop(writer);
        let mut responses = sends.join_all().await;
        responses.sort_by_key(|(i, _, _)| *i);
        responses
            .into_iter()
            .map(|(_, status, body)| (status, body))
            .collect()
    }

    /// Get a database connection for test setup.
    /// Use this to insert test data directly into the database, or to run its migrations.
    #[expect(clippy::expect_used, reason = "test helper establishing DB connection")]
    pub fn db_conn(&self) -> DbConnection {
        let mut conn = DbConnection::establish(&self.db_path)
            .expect("Failed to establish database connection");
        configure(&mut conn, BUSY_TIMEOUT).expect("Failed to configure the connection");
        bencher_schema::register_migration_functions(&mut conn, Some(&self.token_key))
            .expect("Failed to register the migration functions");
        conn
    }

    /// Take the database's write lock on a connection outside the API, as a long writer beside it
    /// does, once any write of the server's own is done, and hold it until the returned
    /// connection drops.
    #[expect(clippy::expect_used, reason = "test helper taking the write lock")]
    pub fn hold_the_write_lock(&self) -> DbConnection {
        let mut conn = self.db_conn();
        conn.batch_execute("BEGIN IMMEDIATE")
            .expect("Failed to take the write lock");
        conn
    }

    /// Revert the migrations, newest first, through the one of `version`, so the database is in
    /// the shape that migration found it in, and a [`Self::restart`] runs them again.
    #[expect(clippy::expect_used, reason = "test helper reverting migrations")]
    pub fn revert_migrations_through(&self, version: &str) {
        let mut conn = self.db_conn();
        let mut migrations =
            diesel::migration::MigrationSource::<diesel::sqlite::Sqlite>::migrations(
                &bencher_schema::MIGRATIONS,
            )
            .expect("Failed to read the migrations");
        migrations.sort_by_cached_key(|migration| migration.name().version().to_string());
        // Off as in `run_migrations`, so a down migration that rebuilds a table does not cascade.
        conn.batch_execute("PRAGMA foreign_keys = OFF")
            .expect("Failed to turn foreign keys off");
        for migration in migrations.iter().rev() {
            let reverted = migration.name().version().to_string();
            conn.transaction::<_, Box<dyn std::error::Error + Send + Sync>, _>(|conn| {
                migration.revert(conn)?;
                diesel::RunQueryDsl::execute(
                    diesel::sql_query("DELETE FROM __diesel_schema_migrations WHERE version = ?")
                        .bind::<diesel::sql_types::Text, _>(&reverted),
                    conn,
                )?;
                Ok(())
            })
            .expect("Failed to revert a migration");
            if reverted == version {
                break;
            }
        }
        conn.batch_execute("PRAGMA foreign_keys = ON")
            .expect("Failed to turn foreign keys on");
    }

    /// Make every organization claimed in the eyes of the API's writer connection alone.
    /// A claim counts the organization's roles on the writer, after a check that read them on
    /// another connection, so this stands in for someone else's claim landing between the two.
    /// A role the writer still writes lands in the real table, so a caller asserts the claim's own
    /// refusal and, with [`Self::project_organization_roles`], that no role landed.
    #[expect(clippy::expect_used, reason = "test helper changing the writer's view")]
    pub async fn claim_after_the_check(&self) {
        self.context()
            .database
            .connection
            .lock()
            .await
            .batch_execute(
                "CREATE TEMP VIEW organization_role AS
                SELECT 0 AS id, 0 AS user_id, id AS organization_id, 'leader' AS role,
                    0 AS created, 0 AS modified
                FROM main.organization;
                CREATE TEMP TRIGGER organization_role_insert
                INSTEAD OF INSERT ON organization_role
                BEGIN
                    INSERT INTO main.organization_role
                        (user_id, organization_id, role, created, modified)
                    VALUES
                        (NEW.user_id, NEW.organization_id, NEW.role, NEW.created, NEW.modified);
                END;",
            )
            .expect("Failed to claim every organization for the writer");
    }

    /// The writer sees someone else lead every organization, as with
    /// [`Self::claim_after_the_check`], and sees `member` hold a `member` role in each, as if the
    /// claimer had made them a Member before their own claim. The view has no insert trigger, so a
    /// role write on the writer fails.
    #[expect(clippy::expect_used, reason = "test helper changing the writer's view")]
    pub async fn claim_after_the_check_with_member(&self, member: &crate::TestUser) {
        let user_id =
            QueryUser::get_id(&mut self.db_conn(), member.uuid).expect("Failed to get user ID");
        self.context()
            .database
            .connection
            .lock()
            .await
            .batch_execute(&format!(
                "CREATE TEMP VIEW organization_role AS
                SELECT 0 AS id, 0 AS user_id, id AS organization_id, 'leader' AS role,
                    0 AS created, 0 AS modified
                FROM main.organization
                UNION ALL
                SELECT 0 AS id, {user_id} AS user_id, id AS organization_id, 'member' AS role,
                    0 AS created, 0 AS modified
                FROM main.organization;"
            ))
            .expect("Failed to claim every organization for the writer");
    }

    /// Take every role of `user`'s away in the eyes of the API's writer connection alone.
    /// A removal counts an organization's Leaders on the writer, after a check that read them on
    /// another connection, so this stands in for the user's own removal landing between the two.
    /// A role the writer still deletes goes from the real table, so a caller asserts the removal's
    /// refusal and that no role went.
    #[expect(clippy::expect_used, reason = "test helper changing the writer's view")]
    pub async fn remove_after_the_check(&self, user: &crate::TestUser) {
        let user_id =
            QueryUser::get_id(&mut self.db_conn(), user.uuid).expect("Failed to get user ID");
        self.context()
            .database
            .connection
            .lock()
            .await
            .batch_execute(&format!(
                "CREATE TEMP VIEW organization_role AS
                SELECT * FROM main.organization_role WHERE user_id != {user_id};
                CREATE TEMP TRIGGER organization_role_delete
                INSTEAD OF DELETE ON organization_role
                BEGIN
                    DELETE FROM main.organization_role WHERE id = OLD.id;
                END;"
            ))
            .expect("Failed to remove the user for the writer");
    }

    /// Spend the whole budget of wrong codes for `email`, now, in the eyes of the API's writer
    /// connection alone. A proof checks the budget on the writer, inside its transaction, so this
    /// stands in for wrong codes that landed after any check another connection made. It also
    /// turns a wrong code's write of the budget on the writer into an error.
    #[expect(clippy::expect_used, reason = "test helper changing the writer's view")]
    pub async fn spend_code_budget_on_the_writer(&self, email: &str) {
        let email: Email = email.parse().expect("Invalid email");
        let email_hash = EmailHash::from(&email);
        let now = self.context().clock.now().timestamp();
        self.context()
            .database
            .connection
            .lock()
            .await
            .batch_execute(&format!(
                "CREATE TEMP VIEW wrong_code AS
                WITH RECURSIVE spent(id) AS (
                    SELECT 1 UNION ALL SELECT id + 1 FROM spent WHERE id < {CODE_BUDGET}
                )
                SELECT id, '{}' AS email_hash, {now} AS created FROM spent",
                email_hash.as_ref()
            ))
            .expect("Failed to spend the budget for the writer");
    }

    /// Keep `session` as it is now in the eyes of the API's reader connections, even once its row
    /// is gone, beside any row that then takes its ID. A request reads its session as it signs in,
    /// so this stands in for the session ending, and another session taking its row ID, after a
    /// request signed in with it.
    #[expect(clippy::expect_used, reason = "test helper changing the readers' view")]
    pub fn keep_session_for_the_readers(&self, session: &SessionToken) {
        let mut conn = self.db_conn();
        let id: i32 = schema::session::table
            .filter(schema::session::token_hash.eq(SessionTokenHash::from(session)))
            .select(schema::session::id)
            .first(&mut conn)
            .expect("Failed to find the session");
        conn.batch_execute(&format!(
            "CREATE TABLE session_as_read AS SELECT * FROM session WHERE id = {id}"
        ))
        .expect("Failed to keep the session");
        let database = &self.context().database;
        let readers = [
            &database.public_pool,
            &database.public_pool,
            &database.auth_pool,
            &database.auth_pool,
        ]
        .map(|pool| pool.get().expect("Failed to get a reader connection"));
        for mut reader in readers {
            reader
                .batch_execute(
                    "CREATE TEMP VIEW session AS
                    SELECT * FROM main.session UNION ALL SELECT * FROM main.session_as_read;",
                )
                .expect("Failed to keep the session for a reader");
        }
    }

    /// Move `session` onto the row ID `id`, which an ended session had. The table never gives an ID
    /// again on its own, so this checks what else holds a request to the session it signed in with.
    #[expect(clippy::expect_used, reason = "test helper moving a session")]
    pub fn move_session_onto(&self, session: &SessionToken, id: i32) {
        let moved = diesel::update(
            schema::session::table
                .filter(schema::session::token_hash.eq(SessionTokenHash::from(session))),
        )
        .set(schema::session::id.eq(id))
        .execute(&mut self.db_conn())
        .expect("Failed to move the session");
        assert_eq!(moved, 1, "the session moved");
    }

    /// How many roles the organization of the project `slug` holds, as the database has them.
    #[expect(clippy::expect_used, reason = "test helper reading roles")]
    pub fn project_organization_roles(&self, slug: &str) -> i64 {
        let mut conn = self.db_conn();
        let organization_id: OrganizationId = schema::project::table
            .filter(schema::project::slug.eq(slug))
            .select(schema::project::organization_id)
            .first(&mut conn)
            .expect("Failed to find the project");
        schema::organization_role::table
            .filter(schema::organization_role::organization_id.eq(organization_id))
            .count()
            .get_result(&mut conn)
            .expect("Failed to count the roles")
    }

    /// How many OAuth tokens the server has issued, of every kind.
    #[expect(clippy::expect_used, reason = "test helper counting tokens")]
    pub fn oauth_token_count(&self) -> i64 {
        schema::oauth_token::table
            .count()
            .get_result(&mut self.db_conn())
            .expect("Failed to count the OAuth tokens")
    }

    /// Get the token key for generating test tokens
    pub fn token_key(&self) -> &TokenKey {
        &self.token_key
    }

    /// Get the server's logger, for the helpers that act as the server does
    #[cfg(feature = "plus")]
    pub fn log(&self) -> &slog::Logger {
        &self.log
    }

    /// Get the path to the temporary database file
    pub fn db_path(&self) -> &std::path::Path {
        std::path::Path::new(&self.db_path)
    }

    /// Get the base URL for API requests
    pub fn api_url(&self, path: &str) -> String {
        format!("{}{}", self.url, path)
    }

    /// The callbacks the server has sent, in the order it sent them.
    #[cfg(feature = "plus")]
    pub fn callback_requests(&self) -> Vec<crate::CallbackRequest> {
        self.callback_sender.requests()
    }

    /// Answer the next callback the server sends with `status`, and those after it with 200.
    #[cfg(feature = "plus")]
    pub fn answer_next_callback(&self, status: http::StatusCode) {
        self.callback_sender.answer_next(status);
    }

    /// Wait for every callback delivery to settle; the server claims no callback afterwards.
    #[cfg(feature = "plus")]
    pub async fn drain_callbacks(&self) {
        let log = slog::Logger::root(slog::Discard, slog::o!());
        self.context().callbacks.drain(&log).await;
    }

    /// Shut down the server gracefully
    pub async fn close(self) {
        Self::shut_down(self.server).await;
    }

    async fn shut_down(server: HttpServer<ApiContext>) {
        #[cfg(feature = "plus")]
        let callbacks = server.app_private().callbacks.clone();
        #[cfg(feature = "plus")]
        server.app_private().shutdown.cancel();
        #[cfg(feature = "plus")]
        let log = slog::Logger::root(slog::Discard, slog::o!());
        #[cfg(feature = "plus")]
        server.app_private().commit_titles.drain(&log).await;
        #[cfg(feature = "plus")]
        server.app_private().changepoints.drain(&log).await;
        #[cfg(feature = "plus")]
        server.app_private().usage_alerts.drain(&log).await;
        drop(server.close().await);
        #[cfg(feature = "plus")]
        callbacks.drain(&log).await;
    }
}

/// The API's writer, held by a test while requests queue on it.
pub struct WriterHold {
    writer: OwnedMutexGuard<DbConnection>,
    waits: watch::Receiver<usize>,
    /// The count of `waits` once every request waited for so far has queued.
    queued: usize,
}

impl WriterHold {
    /// Wait until `requests` more requests have passed their reads and queued on the writer.
    #[expect(clippy::expect_used, reason = "test helper waiting on requests")]
    pub async fn until_queued(&mut self, requests: usize) {
        self.queued += requests;
        let queued = self.queued;
        tokio::time::timeout(QUEUE_TIMEOUT, self.waits.wait_for(|waits| *waits >= queued))
            .await
            .expect("The requests did not queue on the writer")
            .expect("The server is gone");
    }

    /// The writer's connection, to change what the queued requests then find.
    pub fn conn(&mut self) -> &mut DbConnection {
        &mut self.writer
    }
}

/// The tasks a test server runs, the shutdown that ends them, and the recording sender that its
/// callbacks go to in place of the real client.
#[cfg(feature = "plus")]
struct BackgroundTasks {
    shutdown: bencher_schema::context::CancellationToken,
    callback_sender: Arc<crate::RecordingSender>,
    callbacks: bencher_schema::context::Callbacks,
    commit_titles: bencher_schema::context::CommitTitles,
    changepoints: bencher_schema::context::Changepoints,
}

#[cfg(feature = "plus")]
impl BackgroundTasks {
    /// Callbacks on `schedule`; the posts and the commit title task of the server's GitHub App, if
    /// it has one; and the changepoint task, unless it is held.
    fn spawn(
        log: &slog::Logger,
        database: &Database,
        callback_key: &bencher_callback::CallbackKey,
        clock: &bencher_json::Clock,
        github_app: Option<&Arc<bencher_github_client::GitHubApp>>,
        schedule: bencher_schema::context::CallbackSchedule,
        changepoints_held: bool,
    ) -> Self {
        let shutdown = bencher_schema::context::CancellationToken::new();
        let callback_sender = Arc::new(crate::RecordingSender::default());
        let github = github_app.zip(bencher_license::Licensor::self_hosted().ok());
        let callbacks = callbacks(
            database,
            callback_key,
            &callback_sender,
            &shutdown,
            clock,
            github.clone(),
            schedule,
        );
        let commit_titles = commit_titles(log, database, &shutdown, clock, github);
        let changepoints = changepoint_task(log, database, &shutdown, clock, changepoints_held);
        Self {
            shutdown,
            callback_sender,
            callbacks,
            commit_titles,
            changepoints,
        }
    }
}

/// The server's GitHub App if it has one, and the licensor that reads whether a GitHub Enterprise
/// Server may be used. Test builds trust the test license key, which always loads.
#[cfg(feature = "plus")]
type TestGitHub<'a> = Option<(
    &'a Arc<bencher_github_client::GitHubApp>,
    bencher_license::Licensor,
)>;

/// Callbacks to the recording sender, and GitHub posts if the server has the app, on `schedule`.
#[cfg(feature = "plus")]
fn callbacks(
    database: &Database,
    callback_key: &bencher_callback::CallbackKey,
    callback_sender: &Arc<crate::RecordingSender>,
    shutdown: &bencher_schema::context::CancellationToken,
    clock: &bencher_json::Clock,
    github: TestGitHub<'_>,
    schedule: bencher_schema::context::CallbackSchedule,
) -> bencher_schema::context::Callbacks {
    bencher_schema::context::Callbacks::new_with_settings(
        Arc::clone(&database.connection),
        database.auth_pool.clone(),
        callback_key.clone(),
        callback_sender.clone(),
        shutdown.clone(),
        clock.clone(),
        bencher_schema::context::CallbackSettings {
            github: github.map(|(app, licensor)| bencher_schema::context::GitHubPosts {
                app: Arc::clone(app),
                console_url: bencher_json::BENCHER_URL.clone(),
                licensor,
            }),
            schedule,
        },
    )
}

/// The commit title task, if the server has the GitHub App.
#[cfg(feature = "plus")]
fn commit_titles(
    log: &slog::Logger,
    database: &Database,
    shutdown: &bencher_schema::context::CancellationToken,
    clock: &bencher_json::Clock,
    github: TestGitHub<'_>,
) -> bencher_schema::context::CommitTitles {
    github.map_or_else(
        bencher_schema::context::CommitTitles::none,
        |(app, licensor)| {
            bencher_schema::context::CommitTitles::spawn(
                log.clone(),
                Arc::clone(&database.connection),
                database.auth_pool.clone(),
                shutdown.clone(),
                clock.clone(),
                Some(Arc::clone(app)),
                licensor,
            )
        },
    )
}

/// The changepoint task of a test server, or none when it is held.
#[cfg(feature = "plus")]
fn changepoint_task(
    log: &slog::Logger,
    database: &Database,
    shutdown: &bencher_schema::context::CancellationToken,
    clock: &bencher_json::Clock,
    held: bool,
) -> bencher_schema::context::Changepoints {
    if held {
        bencher_schema::context::Changepoints::none()
    } else {
        bencher_schema::context::Changepoints::spawn(
            log.clone(),
            database,
            shutdown.clone(),
            clock.clone(),
        )
    }
}

/// The usage alert task of a test server that sends email, until its other tasks shut down.
#[cfg(feature = "plus")]
fn usage_alerts(
    log: &slog::Logger,
    database: &Database,
    tasks: &BackgroundTasks,
    clock: &bencher_json::Clock,
    messenger: &Messenger,
    console_url: &url::Url,
) -> bencher_schema::context::UsageAlerts {
    bencher_schema::context::UsageAlerts::spawn(
        log.clone(),
        database,
        tasks.shutdown.clone(),
        clock.clone(),
        messenger,
        console_url.clone(),
        issuer_token_key(),
    )
}

/// The rate limits of a test server: the ones it is given, or none that a test reaches.
#[cfg(feature = "plus")]
fn rate_limits(
    rate_limiting: Option<bencher_schema::context::RateLimiting>,
) -> Arc<bencher_schema::context::RateLimiting> {
    Arc::new(rate_limiting.unwrap_or_else(bencher_schema::context::RateLimiting::max))
}

/// The OCI storage of a test server, in files beside its database.
#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn oci_storage(
    log: &slog::Logger,
    db_path: &str,
    upload_timeout: Option<u64>,
    max_body_size: Option<u64>,
    clock: bencher_json::Clock,
) -> bencher_oci_storage::OciStorage {
    bencher_oci_storage::OciStorage::try_from_config(
        log.clone(),
        None,
        std::path::Path::new(db_path),
        upload_timeout,
        max_body_size,
        Some(clock),
    )
    .expect("Failed to create OCI storage")
    .with_chunk_size(CHUNK_SIZE)
}

/// The settings of a test server, each left at the plain test server's default when unset.
#[cfg(feature = "plus")]
#[derive(Default)]
pub struct TestServerOptions {
    pub upload_timeout: Option<u64>,
    pub max_body_size: Option<u64>,
    pub clock: Option<bencher_json::Clock>,
    pub runner_update_base_url: Option<url::Url>,
    pub heartbeat_timeout: Option<std::time::Duration>,
    /// How long past its budget an execution's result is taken. Unset, 1 minute.
    pub grace_period: Option<std::time::Duration>,
    pub rate_limiting: Option<bencher_schema::context::RateLimiting>,
    pub log: Option<slog::Logger>,
    pub cloud_routes: bool,
    pub openai_apps_challenge: Option<bencher_json::NonEmpty>,
    pub oauth: Option<bencher_schema::context::OAuthServer>,
    pub github_client: Option<bencher_github_client::GitHubClient>,
    pub github_app: Option<Arc<bencher_github_client::GitHubApp>>,
    /// Unset, every request to GitHub is refused.
    pub github_actions: Option<Arc<bencher_github_client::GitHubActions>>,
    pub google_client: Option<bencher_google_client::GoogleClient>,
    pub relay_secret: Option<bencher_json::Secret>,
    pub turnstile: Option<bencher_schema::context::Turnstile>,
    pub messenger: Option<Messenger>,
    /// Whether every route's `OPTIONS` preflight is registered, as the API server registers it.
    pub http_options: bool,
    /// Whether the server runs no changepoint task, so each report's row in its queue stays.
    pub changepoints_held: bool,
    /// With which the server is Bencher Cloud.
    pub cloud: Option<TestCloud>,
    /// The bytes of artifacts that each plan level may store, in place of the plans' own.
    pub artifact_limits: Option<bencher_schema::context::ArtifactLimits>,
    /// How long one second of a runner's poll timeout lasts. Unset, 10 milliseconds.
    pub poll_tick: Option<std::time::Duration>,
    /// How callbacks and GitHub posts wait between attempts and between sends. Unset, the
    /// production schedule in milliseconds.
    pub callback_schedule: Option<bencher_schema::context::CallbackSchedule>,
    /// How long each of the server's connections waits out another's lock before it fails with
    /// "database is locked". Unset, 5 seconds.
    pub busy_timeout: Option<std::time::Duration>,
    /// Where the server's console is. Unset, an address where nothing answers.
    pub console_url: Option<url::Url>,
    /// Where the server itself reaches its console, when that is not `console_url`.
    pub internal_console_url: Option<url::Url>,
    /// Unset, the policy of the API server. Boxed, since the futures of the tests hold the options.
    pub rbac: Option<Box<bencher_schema::context::Rbac>>,
}

#[cfg(feature = "plus")]
impl TestServerOptions {
    /// The GitHub App on a GitHub Enterprise Server with its root at `root`.
    pub fn github_enterprise(root: url::Url) -> Self {
        let host = bencher_github_client::GitHubHost::new(root);
        Self {
            github_client: Some(crate::helpers::github_client_on(&host)),
            github_app: Some(Arc::new(crate::github::app_on(host.clone()))),
            github_actions: Some(Arc::new(crate::github::actions_on(host))),
            ..Self::default()
        }
    }
}

/// Bencher Cloud's biller, and the licensor that signs its licenses.
#[cfg(feature = "plus")]
pub struct TestCloud {
    pub biller: bencher_billing::Biller,
    pub licensor: bencher_license::Licensor,
}

#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn self_hosted_licensor() -> bencher_license::Licensor {
    bencher_license::Licensor::self_hosted().expect("Failed to create licensor")
}

/// The routes a test server registers beyond the plain set.
#[cfg(feature = "plus")]
#[derive(Clone, Copy)]
struct Routes {
    /// The Bencher Cloud only endpoints.
    cloud: bool,
    /// Every route's `OPTIONS` preflight.
    http_options: bool,
}

#[cfg(feature = "plus")]
impl Routes {
    fn new(cloud: bool, http_options: bool) -> Self {
        Self {
            cloud,
            http_options,
        }
    }
}

/// The path of a copy of the template database in a temporary directory of a test server's own, and
/// the directory that keeps it.
///
/// The file registry sits beside the database, so no two test servers share one.
#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn temp_database() -> (String, TempDir) {
    let db_dir = tempfile::tempdir().expect("Failed to create temp db dir");
    let db_path = db_dir
        .path()
        .join("bencher.db")
        .to_str()
        .expect("Invalid db path")
        .to_owned();
    test_db::copy_template_to(&db_path).expect("Failed to copy the template database");
    (db_path, db_dir)
}

/// The database in the file at `db_path`, migrated, on new connections that each wait out another's
/// lock for `busy_timeout`.
#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn database_at(db_path: &str, busy_timeout: std::time::Duration) -> Database {
    let mut conn =
        DbConnection::establish(db_path).expect("Failed to establish database connection");
    configure(&mut conn, busy_timeout).expect("Failed to configure the connection");
    // With the server's key, as the API's startup runs them.
    let token_key =
        TokenKey::new(ISSUER.to_owned(), &DEFAULT_SECRET_KEY).expect("Invalid secret key");
    run_migrations_with_token_key(&mut conn, Some(&token_key)).expect("Failed to run migrations");

    Database::new(
        PathBuf::from(db_path),
        u32::try_from(busy_timeout.as_millis()).expect("Invalid busy timeout"),
        connection_pool(db_path, busy_timeout),
        connection_pool(db_path, busy_timeout),
        Arc::new(Mutex::new(conn)),
    )
}

/// The key that signs the test server's tokens.
#[expect(clippy::expect_used, reason = "test helper with a fixed key")]
fn issuer_token_key() -> TokenKey {
    TokenKey::new(ISSUER.to_owned(), &DEFAULT_SECRET_KEY).expect("Invalid secret key")
}

#[expect(clippy::expect_used, reason = "test helper parsing a fixed URL")]
fn default_console_url() -> url::Url {
    ISSUER.parse().expect("Invalid console URL")
}

#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn code_key() -> CodeKey {
    CodeKey::new(&DEFAULT_SECRET_KEY).expect("Failed to derive the sign-in code key")
}

#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn callback_key() -> bencher_callback::CallbackKey {
    bencher_callback::CallbackKey::new(&DEFAULT_SECRET_KEY).expect("Failed to derive callback key")
}

/// The policy of the API server, unless a test has its own.
#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn policy(rbac: Option<Box<bencher_schema::context::Rbac>>) -> bencher_schema::context::Rbac {
    rbac.map_or_else(
        || init_rbac().expect("Failed to init RBAC").into(),
        |rbac| *rbac,
    )
}

#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn request_body_max_bytes(max_body_size: Option<u64>) -> usize {
    max_body_size.map_or(DEFAULT_MAX_BODY_SIZE, |size| {
        usize::try_from(size).expect("max_body_size exceeds usize")
    })
}

/// Configures each pool connection with [`wait_out_locks`] for its busy timeout. The pools only
/// read, so they never call `fsync`, and to turn it off would read the whole schema.
#[derive(Debug)]
struct Configure(std::time::Duration);

impl CustomizeConnection<DbConnection, diesel::r2d2::Error> for Configure {
    fn on_acquire(&self, conn: &mut DbConnection) -> Result<(), diesel::r2d2::Error> {
        wait_out_locks(conn, self.0).map_err(diesel::r2d2::Error::QueryError)
    }
}

/// Waits out a lock for `busy_timeout` instead of failing at once, as the server's own connections
/// do, and skips fsync, since a test database never outlives a crash.
fn configure(
    conn: &mut DbConnection,
    busy_timeout: std::time::Duration,
) -> diesel::QueryResult<()> {
    wait_out_locks(conn, busy_timeout)?;
    test_db::no_sync(conn)
}

fn wait_out_locks(
    conn: &mut DbConnection,
    busy_timeout: std::time::Duration,
) -> diesel::QueryResult<()> {
    conn.batch_execute(&format!(
        "PRAGMA busy_timeout = {}",
        busy_timeout.as_millis()
    ))
}

#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn connection_pool(
    db_path: &str,
    busy_timeout: std::time::Duration,
) -> Pool<ConnectionManager<DbConnection>> {
    Pool::builder()
        .max_size(2)
        .connection_customizer(Box::new(Configure(busy_timeout)))
        .build(ConnectionManager::<DbConnection>::new(db_path))
        .expect("Failed to create a connection pool")
}

#[expect(clippy::expect_used, reason = "test server setup with fallible init")]
fn stderr_logger() -> slog::Logger {
    ConfigLogging::StderrTerminal {
        level: ConfigLoggingLevel::Warn,
    }
    .to_logger("bencher_api_tests")
    .expect("Failed to create logger")
}
