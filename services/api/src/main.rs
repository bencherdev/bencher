#[cfg(feature = "sentry")]
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(feature = "plus")]
use std::{pin::pin, time::Duration};

use bencher_api::api::Api;
#[cfg(feature = "plus")]
use bencher_config::spawn_job_recovery;
use bencher_config::{Config, ConfigTx};
use bencher_json::BENCHER_API_VERSION;
#[cfg(feature = "plus")]
use bencher_json::system::config::JsonDisasterRecovery;
use bencher_schema::context::ApiContext;
#[cfg(feature = "plus")]
use bencher_schema::{
    context::SHUTDOWN_GRACE,
    model::{
        project::artifact::sweep_artifacts,
        runner::{RecoveryError, settle_until_shutdown},
    },
};
use dropshot::HttpServer;
use futures_concurrency::future::Race as _;
#[cfg(feature = "plus")]
use futures_concurrency::future::{Join as _, TryJoin as _};
use futures_util::FutureExt as _;
#[cfg(feature = "plus")]
use futures_util::future::{Either, select};
#[cfg(all(feature = "plus", unix))]
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use rustls::crypto::{CryptoProvider, aws_lc_rs};
#[cfg(feature = "sentry")]
use sentry::ClientInitGuard;
use slog::{Logger, error, info};
#[cfg(all(feature = "plus", unix))]
use tokio::process::Child;
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};
#[cfg(feature = "plus")]
use tokio::{
    process::Command,
    sync::oneshot,
    task::JoinSet,
    time::{Instant, timeout_at},
};

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Failed to build the async runtime: {0}")]
    Runtime(std::io::Error),
    #[error("Failed to install default TLS crypto provider: {0:?}")]
    Rustls(Arc<CryptoProvider>),
    #[error("{0}")]
    Config(bencher_config::ConfigError),
    #[cfg(all(feature = "plus", feature = "otel"))]
    #[error("Failed to initialize OpenTelemetry: {0}")]
    OpenTelemetry(bencher_otel_provider::OtelProviderError),
    #[cfg(feature = "plus")]
    #[error("{0}")]
    Litestream(#[from] LitestreamError),
    #[error("{0}")]
    ConfigTxError(bencher_config::ConfigTxError),
    #[error("Failed to listen for ctrl-c signal: {0}")]
    CtrlC(std::io::Error),
    #[cfg(unix)]
    #[error("Failed to listen for the SIGTERM signal: {0}")]
    Sigterm(std::io::Error),
    #[cfg(unix)]
    #[error("Failed to listen for the SIGHUP signal: {0}")]
    Sighup(std::io::Error),
    #[error("Shutting down server: {0}")]
    RunServer(String),
    #[cfg(feature = "plus")]
    #[error("Failed to recover or settle the server's jobs: {0}")]
    Recovery(#[from] RecoveryError),
    #[cfg(feature = "plus")]
    #[error("Failed to join the task that recovers and settles the server's jobs: {0}")]
    JoinJobs(tokio::task::JoinError),
}

fn main() -> Result<(), ApiError> {
    bencher_api::block_on(serve()).map_err(ApiError::Runtime)?
}

async fn serve() -> Result<(), ApiError> {
    let log = bencher_logger::bootstrap_logger();
    #[cfg(feature = "sentry")]
    let guard = sentry::init(sentry_options());
    info!(&log, "🐰 Bencher API Server v{BENCHER_API_VERSION}");

    let crypto_provider = aws_lc_rs::default_provider();
    crypto_provider
        .install_default()
        .map_err(ApiError::Rustls)
        .inspect_err(|e| error!(&log, "{e}"))?;

    if let Err(e) = run(
        &log,
        #[cfg(feature = "sentry")]
        guard,
    )
    .await
    {
        error!(&log, "Server failed to run: {e}");
        if let Some(hint) = e.hint() {
            error!(&log, "{hint}");
        }
        return Err(e);
    }
    Ok(())
}

async fn run(
    log: &Logger,
    #[cfg(feature = "sentry")] mut _guard: ClientInitGuard,
) -> Result<(), ApiError> {
    let config = Config::load_or_default(log)
        .await
        .map_err(ApiError::Config)?;
    // Before a restore opens the database.
    let config_tx = ConfigTx::new(config).map_err(ApiError::ConfigTxError)?;
    #[cfg(feature = "plus")]
    let config = config_tx.config();

    #[cfg(all(feature = "plus", feature = "sentry"))]
    let _guard = init_sentry(log, config);

    #[cfg(all(feature = "plus", feature = "otel"))]
    let _otel_guard = bencher_otel_provider::run_open_telemetry(log, config)
        .inspect_err(|e| {
            error!(log, "Failed to run OpenTelemetry: {e}");
            #[cfg(feature = "sentry")]
            sentry::capture_error(&e);
        })
        .map_err(ApiError::OpenTelemetry)?;

    #[cfg(feature = "plus")]
    if let Some(disaster_recovery) = config
        .plus
        .as_ref()
        .and_then(|plus| plus.disaster_recovery.clone())
    {
        #[cfg(debug_assertions)]
        let config_path = PathBuf::from("etc/litestream.yml");
        #[cfg(not(debug_assertions))]
        let config_path = PathBuf::from("/etc/litestream.yml");
        let litestream = Litestream::new(log, config, disaster_recovery, config_path)?;
        litestream.restore(log).await?;
        // The server replicates once its checks pass, a license among them on Bencher
        // Self-Hosted, and before it serves.
        let (server, mut replicator) =
            Box::pin(create_api_server_with(config_tx, || litestream.replicate())).await?;
        let result = serve_until_stopped(log, server, async {
            replicator.stopped().await.map_err(Into::into)
        })
        .await;
        // After the server closes, so Litestream replicates its last writes.
        replicator.stop(log).await;

        return result;
    }

    let server = create_api_server(config_tx).await?;
    serve_until_stopped(log, server, std::future::pending()).await
}

/// How long a stop waits for the work in hand: the grace that a job or an email has, and 1 second
/// to take back the tries that the stop cut short. Only work that a long write holds up takes
/// longer, and it ends with the process.
///
/// The save of the rate limits and Litestream's last sync come after this wait, so it has to leave them
/// enough of the `kill_timeout` in `fly.toml`.
#[cfg(feature = "plus")]
const STOP_TIMEOUT: Duration = SHUTDOWN_GRACE.saturating_add(Duration::from_secs(1));

/// Serve until the stop signal, the server stopping, or `until`, then shut the server down.
///
/// Recovers what the last process left while it serves, and then settles the jobs that wait on the
/// clock alone. A task of its own does both, so the stop is heard whatever the work on a job does.
async fn serve_until_stopped<F>(
    log: &Logger,
    server: HttpServer<ApiContext>,
    until: F,
) -> Result<(), ApiError>
where
    F: Future<Output = Result<(), ApiError>>,
{
    let shutdown_wait = server.wait_for_shutdown();
    let stopped = (
        stop_signal(),
        until,
        shutdown_wait.map(|r| r.map_err(ApiError::RunServer)),
    )
        .race();
    #[cfg(feature = "plus")]
    {
        let server = Arc::new(server);
        let mut jobs = JoinSet::new();
        jobs.spawn({
            let log = log.clone();
            let server = Arc::clone(&server);
            async move { keep_jobs(&log, server.app_private()).await }
        });
        let result = match select(pin!(stopped), pin!(jobs_ended(&mut jobs))).await {
            Either::Left((result, _jobs)) => result,
            Either::Right((Ok(()), stopped)) => stopped.await,
            Either::Right((Err(e), _stopped)) => Err(e),
        };
        result.and(shutdown(log, server, jobs).await)
    }
    #[cfg(not(feature = "plus"))]
    {
        let result = stopped.await;
        close(log, server).await;
        result
    }
}

/// Recover the jobs that the last process left, then settle the jobs that wait on the clock alone
/// until the shutdown, and beside that delete the artifact bytes that a restart between an artifact
/// row's delete and theirs leaks.
#[cfg(feature = "plus")]
async fn keep_jobs(log: &Logger, context: &ApiContext) -> Result<(), RecoveryError> {
    spawn_job_recovery(log, context).await?;
    let sweep = context
        .shutdown
        .run_until_cancelled(sweep_artifacts(log, context))
        .map(|_swept| Ok(()));
    (sweep, settle_until_shutdown(log, context))
        .try_join()
        .await?;
    Ok(())
}

/// The signal that stops the server: ctrl-c, the SIGTERM with which a host stops a service, or the
/// SIGHUP of a terminal that hangs up.
async fn stop_signal() -> Result<(), ApiError> {
    (
        tokio::signal::ctrl_c().map(|r| r.map_err(ApiError::CtrlC)),
        terminated(),
    )
        .race()
        .await
}

/// The first SIGTERM, or the first SIGHUP of a terminal that hangs up. Litestream runs in its
/// own process group, so a hangup reaches the API alone, and the API stops Litestream.
#[cfg(unix)]
async fn terminated() -> Result<(), ApiError> {
    let mut terminate = signal(SignalKind::terminate()).map_err(ApiError::Sigterm)?;
    let mut hangup = signal(SignalKind::hangup()).map_err(ApiError::Sighup)?;
    (terminate.recv(), hangup.recv()).race().await;
    Ok(())
}

/// Only Unix has SIGTERM and SIGHUP.
#[cfg(not(unix))]
async fn terminated() -> Result<(), ApiError> {
    std::future::pending().await
}

/// Wait for the task that [`keep_jobs`] runs on.
#[cfg(feature = "plus")]
async fn jobs_ended(jobs: &mut JoinSet<Result<(), RecoveryError>>) -> Result<(), ApiError> {
    while let Some(joined) = jobs.join_next().await {
        joined.map_err(ApiError::JoinJobs)??;
    }
    Ok(())
}

/// Stop the server and its tasks, and give the error with which the work on `jobs` ended at the stop.
///
/// The tasks share [`STOP_TIMEOUT`]. A long write holds up more of them than its own: those that wait
/// for the writer, and one that was about to run on the same thread.
#[cfg(feature = "plus")]
async fn shutdown(
    log: &Logger,
    server: Arc<HttpServer<ApiContext>>,
    mut jobs: JoinSet<Result<(), RecoveryError>>,
) -> Result<(), ApiError> {
    // Everything that the end of shutdown needs out of the context, which the server ends with.
    let ctx = server.app_private();
    let rate_limiting = Arc::clone(&ctx.rate_limiting);
    let database_path = ctx.database.path.clone();
    let callbacks = ctx.callbacks.clone();
    let upload_sweep = ctx.oci_storage.close_upload_sweep();
    let changepoints = ctx.changepoints.clone();
    let alert_digests = ctx.alert_digests.clone();
    let usage_alerts = ctx.usage_alerts.clone();
    // Signal the work on jobs, long-lived handlers (the runner WebSocket channel), the periodic rate
    // limiting prune, and callback deliveries to wind down, so the in-flight connection drain in
    // `server.close()` can complete instead of hanging until the platform escalates to SIGKILL
    // (which would skip the rate limiting save below entirely).
    ctx.shutdown.cancel();
    let deadline = Instant::now() + STOP_TIMEOUT;
    let work = async move {
        let ctx = server.app_private();
        // Let the periodic task finish any save already in flight, so it does not race the final one
        // over the shared partial file unless it outlasts the deadline. It stops promptly: the
        // shutdown signal above ends its wait for the next tick, and a save in progress is a few
        // milliseconds of synchronous work.
        let prune = async {
            if let Some(prune_task) = ctx.rate_limiting_prune.take()
                && let Err(e) = prune_task.await
            {
                error!(log, "Rate limiting prune task failed to join: {e}");
            }
        };
        // The commit title task stops at the shutdown signal above, at its next wait.
        let commit_titles = ctx.commit_titles.drain(log);
        let (ended, (), ()) = (jobs_ended(&mut jobs), prune, commit_titles).join().await;
        (ended, Arc::into_inner(server))
    };
    let ended = match timeout_at(deadline, work).await {
        Ok((ended, server)) => {
            if let Some(server) = server {
                close(log, server).await;
            }
            ended
        },
        // The requests may wait for the writer too, so they end with the process.
        Err(_elapsed) => {
            error!(
                log,
                "The work in hand did not end within {STOP_TIMEOUT:?} of the stop, leaving it and the requests"
            );
            Ok(())
        },
    };
    rate_limiting.prune_and_save(&database_path, log);
    let drains = async {
        upload_sweep.stop(log).await;
        // The changepoint task stops at the shutdown signal above, at its next wait or in the scan
        // of a line; a scan cut short before its write writes nothing, and its report's row
        // keeps the line for the next start.
        changepoints.drain(log).await;
        // The alert digest and usage alert tasks stop at the shutdown signal above, but a send in
        // progress has a few seconds from that signal to finish and be recorded, so they drain
        // after the save.
        alert_digests.drain(log).await;
        usage_alerts.drain(log).await;
        // Last, so a delivery slow to stop never delays the save. No handler is left to fire a
        // callback, and a detached heartbeat timeout that fires one after the drain begins finds
        // the owner closed and leaves it pending for the next start.
        callbacks.drain(log).await;
    };
    if timeout_at(deadline, drains).await.is_err() {
        error!(
            log,
            "The background tasks did not end within {STOP_TIMEOUT:?} of the stop, leaving their work to the next start"
        );
    }
    ended
}

/// Stop accepting requests, and wait for those in flight.
async fn close(log: &Logger, server: HttpServer<ApiContext>) {
    if let Err(e) = server.close().await {
        error!(log, "Server close error: {e}");
    }
}

#[cfg(all(feature = "plus", feature = "sentry"))]
fn init_sentry(log: &Logger, config: &Config) -> Option<ClientInitGuard> {
    config
        .plus
        .as_ref()
        .and_then(|plus| plus.cloud.as_ref())
        .and_then(|cloud| cloud.sentry.as_ref())
        .map(|sentry_dsn| {
            info!(log, "Initializing Sentry for error tracking");
            sentry::init((sentry_dsn.as_ref(), sentry_options()))
        })
}

#[cfg(feature = "sentry")]
fn sentry_options() -> sentry::ClientOptions {
    let mut options = sentry::ClientOptions::new();
    options.release = sentry::release_name!();
    options
}

#[cfg(feature = "plus")]
#[derive(Debug, thiserror::Error)]
pub enum LitestreamError {
    #[error("Failed to absolutize the database path: {0}")]
    Database(std::io::Error),
    #[error(
        "Failed to convert Bencher config to Litestream config. This is likely a bug. Please report this: {0}"
    )]
    Serialize(serde_json::Error),
    #[error("Failed to write Litestream config ({0}): {1}")]
    WriteConfig(PathBuf, std::io::Error),
    #[error("Failed to run `litestream restore`: {0}")]
    Restore(std::io::Error),
    #[error("Failed to run `litestream replicate`: {0}")]
    Replicate(std::io::Error),
    #[error("Failed to restore (exit status {status})\nstdout: {stdout}\nstderr: {stderr}")]
    RestoreExit {
        status: std::process::ExitStatus,
        stdout: String,
        stderr: String,
    },
    #[error("Failed to replicate: {0}")]
    ReplicateExit(std::process::ExitStatus),
    #[error("Failed to join Litestream handle: {0}")]
    JoinHandle(tokio::task::JoinError),
    #[cfg(unix)]
    #[error("Litestream's process ID ({0}) does not fit a signal")]
    ProcessId(u32),
    #[cfg(unix)]
    #[error("Failed to send Litestream SIGTERM: {0}")]
    Terminate(nix::errno::Errno),
}

/// Litestream, configured to restore and replicate the server's database.
#[cfg(feature = "plus")]
struct Litestream {
    config_path: PathBuf,
    db_path: PathBuf,
}

#[cfg(feature = "plus")]
impl Litestream {
    /// Write the Litestream config for the server's database to `config_path`.
    fn new(
        log: &Logger,
        config: &Config,
        disaster_recovery: JsonDisasterRecovery,
        config_path: PathBuf,
    ) -> Result<Self, LitestreamError> {
        // Get the absolute database path from the config
        let db_path = if config.database.file.is_absolute() {
            config.database.file.clone()
        } else {
            std::env::current_dir()
                .map_err(LitestreamError::Database)?
                .join(&config.database.file)
        };
        let litestream_config = disaster_recovery
            .into_litestream_config(db_path.clone(), config.logging.log.level())
            .map_err(LitestreamError::Serialize)?;
        bencher_config::write_owner_only(log, &config_path, litestream_config.as_bytes())
            .map_err(|e| LitestreamError::WriteConfig(config_path.clone(), e))?;
        Ok(Self {
            config_path,
            db_path,
        })
    }

    /// Restore the database from its replica, when the replica exists and the database does not.
    async fn restore(&self, log: &Logger) -> Result<(), LitestreamError> {
        // https://litestream.io/reference/restore/
        let restore = Command::new("litestream")
            .arg("restore")
            .arg("-if-replica-exists")
            .arg("-if-db-not-exists")
            .arg("-config")
            .arg(&self.config_path)
            .arg("-no-expand-env")
            .arg(&self.db_path)
            .output()
            .await
            .map_err(LitestreamError::Restore)?;
        slog::info!(log, "Litestream restore: {restore:?}");
        if restore.status.success() {
            Ok(())
        } else {
            Err(LitestreamError::RestoreExit {
                status: restore.status,
                stdout: String::from_utf8_lossy(&restore.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&restore.stderr).into_owned(),
            })
        }
    }

    /// Replicate the database, which runs until the server stops.
    fn replicate(&self) -> Replicator {
        // https://litestream.io/reference/replicate/
        let mut replicate = Command::new("litestream");
        replicate
            .arg("replicate")
            .arg("-config")
            .arg(&self.config_path)
            .arg("-no-expand-env");
        Replicator::start(replicate)
    }
}

/// How long a normal stop waits for Litestream to exit after SIGTERM, its last sync included,
/// before the drop kills it.
#[cfg(feature = "plus")]
const LITESTREAM_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// A running replicator. A normal stop sends it SIGTERM and waits for it to exit, so Litestream
/// finishes its last sync. A drop, as on a start that fails after replication began, or a stop
/// past [`LITESTREAM_STOP_TIMEOUT`], aborts the task, and the process, killed on drop, ends with
/// it, so none is left behind.
#[cfg(feature = "plus")]
struct Replicator {
    // Before `stop`, so a drop aborts the task before the task can see its channel close.
    tasks: JoinSet<Result<(), LitestreamError>>,
    stop: oneshot::Sender<()>,
}

#[cfg(feature = "plus")]
impl Replicator {
    /// Start `command` now, as the replicator.
    fn start(mut command: Command) -> Self {
        // Its own process group, so a terminal's ctrl-c reaches the API alone, and the only stop
        // signal Litestream gets is the one that `terminate` sends.
        #[cfg(unix)]
        command.process_group(0);
        let child = command.kill_on_drop(true).spawn();
        let (stop, stopping) = oneshot::channel();
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let mut child = child.map_err(LitestreamError::Replicate)?;
            // Litestream runs until the server stops it, so any exit before that is an error.
            if let Some(exited) = (child.wait().map(Some), stopping.map(|_stop| None))
                .race()
                .await
            {
                return Err(LitestreamError::ReplicateExit(
                    exited.map_err(LitestreamError::Replicate)?,
                ));
            }
            // Without SIGTERM, the stop's bound passes and the drop kills Litestream.
            #[cfg(unix)]
            terminate(&child)?;
            child.wait().await.map_err(LitestreamError::Replicate)?;
            Ok(())
        });
        Self { tasks, stop }
    }

    /// Wait for the replicator to stop, which it does on its own only on an error.
    async fn stopped(&mut self) -> Result<(), LitestreamError> {
        Self::joined(&mut self.tasks).await
    }

    /// Stop the replicator once the server closes: SIGTERM, then a wait of up to
    /// [`LITESTREAM_STOP_TIMEOUT`] for Litestream to finish its last sync and exit. Past that
    /// bound, the drop kills it.
    async fn stop(self, log: &Logger) {
        let Self { mut tasks, stop } = self;
        // A replicator that no longer listens has already stopped.
        if stop.send(()).is_err() {
            return;
        }
        match tokio::time::timeout(LITESTREAM_STOP_TIMEOUT, Self::joined(&mut tasks)).await {
            Ok(Ok(())) => info!(log, "Litestream stopped"),
            Ok(Err(e)) => error!(log, "Litestream failed to stop: {e}"),
            Err(_elapsed) => error!(
                log,
                "Litestream did not stop within {LITESTREAM_STOP_TIMEOUT:?} of SIGTERM, so it is killed"
            ),
        }
    }

    async fn joined(
        tasks: &mut JoinSet<Result<(), LitestreamError>>,
    ) -> Result<(), LitestreamError> {
        while let Some(joined) = tasks.join_next().await {
            joined.map_err(LitestreamError::JoinHandle)??;
        }
        Ok(())
    }
}

/// Ask Litestream to stop with SIGTERM, so it finishes its last sync.
///
/// This is Litestream's only stop signal. Litestream skips or cancels its shutdown sync on a
/// second SIGINT or SIGTERM, so the API is the only process that stops it: Litestream runs in
/// its own process group, and a host must send its stop signal to the API alone.
#[cfg(all(feature = "plus", unix))]
fn terminate(child: &Child) -> Result<(), LitestreamError> {
    // A child without an ID has already exited.
    let Some(id) = child.id() else {
        return Ok(());
    };
    let pid = i32::try_from(id).map_err(|_overflow| LitestreamError::ProcessId(id))?;
    kill(Pid::from_raw(pid), Signal::SIGTERM).map_err(LitestreamError::Terminate)
}

async fn create_api_server(config_tx: ConfigTx) -> Result<HttpServer<ApiContext>, ApiError> {
    create_api_server_with(config_tx, || ())
        .await
        .map(|(server, ())| server)
}

/// The API server, with `before_serve` run once its checks pass and before it serves.
async fn create_api_server_with<B, T>(
    config_tx: ConfigTx,
    before_serve: B,
) -> Result<(HttpServer<ApiContext>, T), ApiError>
where
    B: FnOnce() -> T,
{
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::ServerStartup);

    config_tx
        .into_server_with::<Api, _, _>(before_serve)
        .await
        .map_err(ApiError::ConfigTxError)
}

impl ApiError {
    /// What to try when the server fails to start for this error.
    fn hint(&self) -> Option<&'static str> {
        if let Self::ConfigTxError(error) = self
            && error.is_bind_error()
        {
            Some("Is another instance running on the same port?")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    #[cfg(all(feature = "plus", unix))]
    use std::path::Path;
    #[cfg(feature = "plus")]
    use std::sync::mpsc;

    #[cfg(feature = "plus")]
    use bencher_config::ConfigTx;
    #[cfg(feature = "plus")]
    use bencher_json::{JsonConfig, system::config::JsonSmtp};
    #[cfg(feature = "plus")]
    use bencher_schema::model::runner::JobId;
    #[cfg(all(feature = "plus", unix))]
    use nix::sys::signal::Signal;
    #[cfg(all(feature = "plus", unix))]
    use tokio::{
        io::AsyncReadExt as _,
        net::unix::pipe::Receiver,
        signal::unix::{SignalKind, signal},
    };

    use super::ApiError;
    #[cfg(all(feature = "plus", unix))]
    use super::{LITESTREAM_STOP_TIMEOUT, Replicator};

    /// A stand-in replica that runs `script` in `sh` with `marker` as `$1`, and the read end of
    /// its output. The replica holds the only write end, so a read ends once the replica does.
    #[cfg(all(feature = "plus", unix))]
    fn stand_in(script: &str, marker: &Path) -> (Replicator, Receiver) {
        let (out, replica_out) = std::io::pipe().unwrap();
        let mut replica = tokio::process::Command::new("sh");
        replica
            .arg("-c")
            .arg(script)
            .arg("sh")
            .arg(marker)
            .stdout(replica_out);
        (
            Replicator::start(replica),
            Receiver::from_owned_fd(out.into()).unwrap(),
        )
    }

    /// Wait for the stand-in replica to say that its signal handling is in place.
    #[cfg(all(feature = "plus", unix))]
    async fn ready(out: &mut Receiver) {
        let mut line = [0; 6];
        out.read_exact(&mut line).await.unwrap();
        assert_eq!(&line, b"ready\n");
    }

    /// Wait for the stand-in replica's process to end, bounded so a replica that outlives its
    /// owner fails rather than hangs.
    #[cfg(all(feature = "plus", unix))]
    async fn ended(out: &mut Receiver) {
        let mut rest = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            out.read_to_end(&mut rest),
        )
        .await
        .expect("the replica outlived its owner")
        .unwrap();
    }

    #[cfg(all(feature = "plus", unix))]
    fn discard() -> slog::Logger {
        slog::Logger::root(slog::Discard, slog::o!())
    }

    /// A server without disaster recovery, on a free port, with its database in `dir`.
    #[cfg(feature = "plus")]
    fn config_in(dir: &Path) -> ConfigTx {
        ConfigTx::new(json_in(dir).into()).unwrap()
    }

    #[cfg(feature = "plus")]
    fn json_in(dir: &Path) -> JsonConfig {
        let mut json = bencher_config::Config::default().into_inner();
        json.server.bind_address = "127.0.0.1:0".parse().unwrap();
        json.database.file = dir.join("bencher.db");
        json
    }

    /// Start a server without disaster recovery, send this process `sent`, which the stop signal
    /// listens for as `kind`, and check that the server shuts down through `shutdown`.
    #[cfg(all(feature = "plus", unix))]
    async fn shuts_down_on(kind: SignalKind, sent: Signal) {
        use std::io::{ErrorKind, Read as _};

        use futures_util::FutureExt as _;
        use nix::{sys::signal::kill, unistd::Pid};

        let dir = tempfile::tempdir().unwrap();
        let server = super::create_api_server(config_in(dir.path()))
            .await
            .unwrap();
        let mut connection = std::net::TcpStream::connect(server.local_addr()).unwrap();
        connection
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let log = discard();
        // The test listens too, so a signal that the server misses fails the test rather than
        // ending its process.
        let _listening = signal(kind).unwrap();
        let mut serving = std::pin::pin!(super::serve_until_stopped(
            &log,
            server,
            std::future::pending()
        ));
        // The first poll puts the server's signal handlers in place.
        assert!(serving.as_mut().now_or_never().is_none());

        kill(Pid::this(), sent).unwrap();

        // A bound on the wait, so a server that misses the signal fails rather than hangs.
        tokio::time::timeout(std::time::Duration::from_secs(10), serving)
            .await
            .unwrap_or_else(|_elapsed| panic!("{sent} did not shut the server down"))
            .unwrap();
        // `shutdown` closed the server, so its connection is closed. Its port may be another
        // test's now.
        let read = connection.read(&mut [0]);
        assert!(
            matches!(&read, Ok(0))
                || matches!(&read, Err(e) if e.kind() == ErrorKind::ConnectionReset),
            "{read:?}"
        );
    }

    // Kills a Litestream config that other users of the machine can read, new or left by an earlier
    // start, or that still holds a part of the earlier one.
    #[cfg(all(feature = "plus", unix))]
    #[test]
    fn the_litestream_config_is_for_its_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let disaster_recovery: super::JsonDisasterRecovery =
            serde_json::from_value(serde_json::json!({ "replica": {
                "scheme": "s3",
                "bucket": "backup",
                "access_key_id": "backup",
                "secret_access_key": "secret-marker",
            } }))
            .unwrap();
        let new = dir.path().join("new.yml");
        let old = dir.path().join("old.yml");
        std::fs::write(&old, "earlier ".repeat(1024)).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();

        for path in [new, old] {
            super::Litestream::new(
                &discard(),
                config_in(dir.path()).config(),
                disaster_recovery.clone(),
                path.clone(),
            )
            .unwrap();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", path.display());
            let config = std::fs::read_to_string(&path).unwrap();
            assert!(config.contains("secret-marker"), "{config}");
            assert!(!config.contains("earlier"), "{config}");
        }
    }

    // Fails if a server without disaster recovery does not shut down through `shutdown` on the
    // SIGTERM with which a host stops a service, as one that races only ctrl-c does not.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn sigterm_shuts_down_a_server_without_disaster_recovery() {
        shuts_down_on(SignalKind::terminate(), Signal::SIGTERM).await;
    }

    // Fails if a server does not shut down through `shutdown` on the SIGHUP of a terminal that
    // hangs up, which would end the API at once and leave Litestream, in its own process group,
    // running.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn sighup_shuts_down_a_server_without_disaster_recovery() {
        shuts_down_on(SignalKind::hangup(), Signal::SIGHUP).await;
    }

    // Fails if a server that serves does not settle the jobs that wait on the clock alone, or if
    // that work outlives the stop.
    #[cfg(feature = "plus")]
    #[tokio::test(start_paused = true)]
    async fn a_serving_server_settles_a_job_no_runner_asks_about() {
        use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

        use bencher_json::{JobStatus, JobUuid};
        use bencher_schema::schema;

        let dir = tempfile::tempdir().unwrap();
        let server = super::create_api_server(config_in(dir.path()))
            .await
            .unwrap();
        let connection = server.app_private().database.connection.clone();
        let job = JobUuid::new();
        let status = async || {
            schema::job::table
                .filter(schema::job::uuid.eq(job))
                .select(schema::job::status)
                .first::<JobStatus>(&mut *connection.lock().await)
                .unwrap()
        };
        let until = async {
            // The recovery, which settles a job too, is over before the paused clock moves.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            insert_job_past_its_wait(&mut *connection.lock().await, job, FAILED, 0);
            for _ in 0..60 {
                if status().await != JobStatus::Running {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            Ok(())
        };

        let log = slog::Logger::root(slog::Discard, slog::o!());
        tokio::time::timeout(
            std::time::Duration::from_mins(5),
            super::serve_until_stopped(&log, server, until),
        )
        .await
        .expect("the server did not stop")
        .unwrap();

        // Its iteration failed, which ends it with no report to process.
        assert_eq!(status().await, JobStatus::Failed);
    }

    // Fails if a server goes on once a panic in its own look at its jobs has left a transaction open
    // on the writer, which every later write joins and none commits.
    #[cfg(feature = "plus")]
    #[tokio::test(start_paused = true)]
    async fn a_transaction_that_a_look_leaves_open_stops_the_server() {
        use bencher_json::JobUuid;
        use bencher_schema::model::runner::RecoveryError;

        let dir = tempfile::tempdir().unwrap();
        let server = super::create_api_server(config_in(dir.path()))
            .await
            .unwrap();
        let connection = server.app_private().database.connection.clone();
        let until = async {
            // The recovery is over before the paused clock moves.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            {
                let mut conn = connection.lock().await;
                insert_job_past_its_wait(&mut conn, JobUuid::new(), FAILED, 0);
                panic_at_an_outcome(&mut conn);
            }
            tokio::time::sleep(std::time::Duration::from_mins(1)).await;
            Ok(())
        };

        let log = slog::Logger::root(slog::Discard, slog::o!());
        let result = tokio::time::timeout(
            std::time::Duration::from_mins(5),
            super::serve_until_stopped(&log, server, until),
        )
        .await
        .expect("the server did not stop");

        assert!(
            matches!(
                result,
                Err(ApiError::Recovery(RecoveryError::OpenTransaction))
            ),
            "{result:?}"
        );
    }

    // Fails if a server looks at its jobs before its recovery has given up those that ended the
    // processes before it, which the look would try once more.
    #[cfg(feature = "plus")]
    #[tokio::test(start_paused = true)]
    async fn a_server_looks_at_its_jobs_once_its_recovery_is_over() {
        use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

        use bencher_json::{JobStatus, JobUuid};
        use bencher_schema::schema;

        let dir = tempfile::tempdir().unwrap();
        let server = super::create_api_server(config_in(dir.path()))
            .await
            .unwrap();
        let connection = server.app_private().database.connection.clone();
        let job = JobUuid::new();
        // The recovery waits for the writer, which the test holds until a look would have come.
        let mut writer = connection.clone().lock_owned().await;
        insert_job_past_its_wait(&mut writer, job, COMPLETED, 3);
        let outcome = async || {
            schema::job::table
                .filter(schema::job::uuid.eq(job))
                .select((
                    schema::job::status,
                    schema::job::error,
                    schema::job::processing_tries,
                ))
                .first::<(JobStatus, Option<String>, i32)>(&mut *connection.lock().await)
                .unwrap()
        };
        let until = async {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            drop(writer);
            for _ in 0..60 {
                if outcome().await.0 != JobStatus::Running {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            Ok(())
        };

        let log = slog::Logger::root(slog::Discard, slog::o!());
        tokio::time::timeout(
            std::time::Duration::from_mins(5),
            super::serve_until_stopped(&log, server, until),
        )
        .await
        .expect("the server did not stop")
        .unwrap();

        let given_up = "None of 3 tries at processing the results of the job finished";
        assert_eq!(
            outcome().await,
            (JobStatus::Failed, Some(given_up.to_owned()), 3),
            "no look tried the job again"
        );
    }

    // Fails if a long write of the work on a job, which holds its thread and the writer, holds up a
    // request, the stop, or the end of the process: if that work has the only thread of a server with 1
    // CPU, or if the stop waits without a limit for it, or for what follows from the outcome of the job
    // before it.
    #[cfg(feature = "plus")]
    #[test]
    fn a_stop_does_not_wait_for_a_long_write() {
        set_cpus("1");
        let (release, released) = mpsc::sync_channel::<()>(0);

        bencher_api::block_on(stop_during_a_long_write(released)).unwrap();

        // Only a write that still goes on takes this.
        assert!(
            release.try_send(()).is_ok(),
            "the server waited for the write"
        );
    }

    // Fails if the least number of worker threads takes any from a server with more CPUs.
    #[test]
    fn a_server_with_more_cpus_has_a_worker_for_each() {
        set_cpus("5");

        let workers = bencher_api::block_on(async {
            tokio::runtime::Handle::current().metrics().num_workers()
        })
        .unwrap();

        assert_eq!(workers, 5);
    }

    /// Give the server that the test starts next this many CPUs.
    fn set_cpus(count: &str) {
        #[expect(
            unsafe_code,
            reason = "Tokio reads the CPUs of the server from the environment"
        )]
        // SAFETY: nextest runs every test in its own process, so no other thread reads the environment.
        unsafe {
            std::env::set_var("TOKIO_WORKER_THREADS", count);
        }
    }

    #[cfg(feature = "plus")]
    async fn stop_during_a_long_write(released: mpsc::Receiver<()>) {
        use diesel::{Connection as _, connection::InstrumentationEvent};
        use tokio::{
            io::{AsyncReadExt as _, AsyncWriteExt as _},
            sync::oneshot,
        };

        use bencher_json::JobUuid;

        let dir = tempfile::tempdir().unwrap();
        let server = super::create_api_server(config_in(dir.path()))
            .await
            .unwrap();
        let address = server.local_addr();
        let (writes, writing) = oneshot::channel();
        {
            let connection = server.app_private().database.connection.clone();
            let mut conn = connection.lock().await;
            for _ in 0..2 {
                insert_job_past_its_wait(&mut conn, JobUuid::new(), FAILED, 0);
            }
            let mut writes = Some(writes);
            let mut outcomes = 0;
            conn.set_instrumentation(move |event: InstrumentationEvent<'_>| {
                if !is_outcome(&event) {
                    return;
                }
                outcomes += 1;
                // The outcome of the first job is on its way to its callback and its post.
                if outcomes == 2 {
                    writes.take().unwrap().send(()).unwrap();
                    // Bounded, so a stop that waits for the write is late rather than hangs.
                    released
                        .recv_timeout(std::time::Duration::from_mins(1))
                        .unwrap_or_default();
                }
            });
        }
        let until = async {
            writing.await.unwrap();
            let mut request = tokio::net::TcpStream::connect(address).await.unwrap();
            request
                .write_all(
                    b"GET /v0/server/version HTTP/1.1\r\nHost: api\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let mut answer = String::new();
            request.read_to_string(&mut answer).await.unwrap();
            assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
            Ok(())
        };

        super::serve_until_stopped(&discard(), server, until)
            .await
            .unwrap();

        assert!(dir.path().join("rate_limiting.json").exists());
    }

    // Fails if a stop does not let the job in hand end within its grace, does not take back the try that
    // it cuts short after that, or waits longer than either takes, or than the 1 limit that the job
    // shares with a delivery beside it.
    #[cfg(feature = "plus")]
    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_only_so_long_for_the_job_in_hand() {
        use std::time::Duration;

        use diesel::{QueryDsl as _, RunQueryDsl as _};

        use bencher_json::JobStatus;
        use bencher_schema::schema;

        const ENDED: (JobStatus, i32) = (JobStatus::Failed, 0);
        const CUT_SHORT: (JobStatus, i32) = (JobStatus::Running, 1);
        const LEFT_BEHIND: (JobStatus, i32) = (JobStatus::Running, 2);

        for (held, outcome, expected) in [
            (Duration::from_secs(1), ENDED, Duration::from_secs(1)),
            (
                Duration::from_millis(3500),
                CUT_SHORT,
                Duration::from_millis(3500),
            ),
            (Duration::from_mins(1), LEFT_BEHIND, Duration::from_secs(4)),
        ] {
            let Stopped {
                result,
                waited,
                connection,
                ..
            } = stop_with_a_job_in_hand(held, |_conn| {}).await;

            result.unwrap();
            assert_eq!(
                schema::job::table
                    .select((schema::job::status, schema::job::processing_tries))
                    .first::<(JobStatus, i32)>(&mut *connection.lock().await)
                    .unwrap(),
                outcome,
                "{held:?}"
            );
            // A timer has steps of 1 ms.
            let late = waited.checked_sub(expected).unwrap_or(Duration::MAX);
            assert!(late < Duration::from_millis(10), "{held:?}: {waited:?}");
        }
    }

    // Fails if the server hides that the job in hand at its stop left a transaction open on the writer.
    #[cfg(feature = "plus")]
    #[tokio::test(start_paused = true)]
    async fn a_transaction_left_open_during_the_stop_fails_the_server() {
        use bencher_schema::model::runner::RecoveryError;

        let Stopped { result, .. } =
            stop_with_a_job_in_hand(std::time::Duration::from_secs(1), panic_at_an_outcome).await;

        assert!(
            matches!(
                result,
                Err(ApiError::Recovery(RecoveryError::OpenTransaction))
            ),
            "{result:?}"
        );
    }

    // Fails if a stop does not wait for the usage alert that is being sent, which the next start would
    // send again.
    #[cfg(feature = "plus")]
    #[tokio::test]
    async fn a_stop_waits_for_the_usage_alert_in_hand() {
        use diesel::{QueryDsl as _, RunQueryDsl as _};
        use tokio::{io::AsyncWriteExt as _, net::TcpListener, sync::oneshot};

        use bencher_schema::schema;

        let dir = tempfile::tempdir().unwrap();
        let smtp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut json = json_in(dir.path());
        json.smtp = Some(smtp_at(smtp.local_addr().unwrap()));
        let server = super::create_api_server(ConfigTx::new(json.into()).unwrap())
            .await
            .unwrap();
        let context = server.app_private();
        let connection = context.database.connection.clone();
        insert_usage_alert_to_send(&mut *connection.lock().await);
        context.usage_alerts.wake();
        let to_send = async || {
            schema::usage_alert_email::table
                .count()
                .get_result::<i64>(&mut *connection.lock().await)
                .unwrap()
        };

        let (sends, sending) = oneshot::channel();
        let smtp = tokio::spawn(async move {
            let (mut stream, _) = smtp.accept().await.unwrap();
            sends.send(()).unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            // A refusal for good, which settles the send as a delivery does.
            stream.write_all(b"554 5.7.1 Refused\r\n").await.unwrap();
        });
        let until = async {
            sending.await.unwrap();
            assert_eq!(to_send().await, 1);
            Ok(())
        };
        super::serve_until_stopped(&discard(), server, until)
            .await
            .unwrap();

        assert_eq!(to_send().await, 0);
        smtp.await.unwrap();
    }

    #[cfg(feature = "plus")]
    fn smtp_at(address: SocketAddr) -> JsonSmtp {
        serde_json::from_value(serde_json::json!({
            "hostname": address.ip(),
            "port": address.port(),
            "username": "bencher",
            "secret": "an-smtp-secret",
            "from_name": "Bencher",
            "from_email": "bencher@example.com",
        }))
        .unwrap()
    }

    /// A usage alert recorded now, with an email still to send to the 1 Leader of its organization.
    #[cfg(feature = "plus")]
    fn insert_usage_alert_to_send(conn: &mut bencher_schema::context::DbConnection) {
        use diesel::connection::SimpleConnection as _;

        conn.batch_execute(
            r#"INSERT INTO organization (id, uuid, name, slug, created, modified)
                VALUES (1, '00000000-0000-4000-8000-000000000001', 'Acme', 'acme', 0, 0);
            INSERT INTO user (id, uuid, name, slug, email, email_verified, time_zone, digest,
                    digest_hour, digest_through, usage_alert, admin, locked, created, modified)
                VALUES (1, '00000000-0000-4000-8000-000000000002', 'Ada', 'ada', 'ada@example.com', 1,
                    'UTC', 1, 0, 0, 0, 0, 0, 0, 0);
            INSERT INTO organization_role (user_id, organization_id, role, created, modified)
                VALUES (1, 1, 'leader', 0, 0);
            INSERT INTO usage_alert (id, organization_id, kind, period_start, period_end, mark, facts,
                    created)
                VALUES (1, 1, 1, 0, 1, 10000,
                    '{"level":"pro","trial":false,"cancel_at_period_end":false,"usage":{"kind":"bare_metal","used":10001,"amount":10000}}',
                    unixepoch());
            INSERT INTO usage_alert_email (usage_alert_id, user_id) VALUES (1, 1);"#,
        )
        .unwrap();
    }

    /// How a server stopped, and its database after that.
    #[cfg(feature = "plus")]
    struct Stopped {
        result: Result<(), ApiError>,
        waited: std::time::Duration,
        connection: std::sync::Arc<tokio::sync::Mutex<bencher_schema::context::DbConnection>>,
        _dir: tempfile::TempDir,
    }

    /// Stop a server while it works on a job that 1 earlier try left, and that waits for the writer to
    /// store its outcome, until `held` after the stop. A delivery waits for the writer beside it.
    #[cfg(feature = "plus")]
    async fn stop_with_a_job_in_hand(
        held: std::time::Duration,
        prepare: impl FnOnce(&mut bencher_schema::context::DbConnection),
    ) -> Stopped {
        use tokio::time::{Instant, sleep};

        use bencher_json::JobUuid;

        let dir = tempfile::tempdir().unwrap();
        let server = super::create_api_server(config_in(dir.path()))
            .await
            .unwrap();
        let connection = server.app_private().database.connection.clone();
        let callbacks = server.app_private().callbacks.clone();
        let stopped = std::cell::Cell::new(None);
        let until = async {
            // The recovery is over before the paused clock moves.
            sleep(std::time::Duration::from_secs(1)).await;
            let mut writer = connection.clone().lock_owned().await;
            let job_id = insert_job_past_its_wait(&mut writer, JobUuid::new(), COMPLETED, 1);
            prepare(&mut writer);
            // A look finds the job, whose try then waits for the writer to be counted.
            sleep(std::time::Duration::from_secs(10)).await;
            // The writer goes to the job for that, and then back to the test.
            let next = tokio::spawn(connection.clone().lock_owned());
            tokio::task::yield_now().await;
            drop(writer);
            let writer = next.await.unwrap();
            callbacks.fire(&discard(), job_id);
            tokio::spawn(async move {
                sleep(held).await;
                drop(writer);
            });
            stopped.set(Some(Instant::now()));
            Ok(())
        };

        let result = super::serve_until_stopped(&discard(), server, until).await;

        Stopped {
            result,
            waited: stopped.get().unwrap().elapsed(),
            connection,
            _dir: dir,
        }
    }

    /// Whether the event is the write that gives a job in progress its outcome.
    #[cfg(feature = "plus")]
    fn is_outcome(event: &diesel::connection::InstrumentationEvent<'_>) -> bool {
        matches!(
            event,
            diesel::connection::InstrumentationEvent::StartQuery { query, .. }
                if query.to_string().contains("UPDATE `job` SET `status` = ?")
        )
    }

    /// Make the write that gives a job its outcome panic, and its rollback too, which leaves its
    /// transaction open.
    #[cfg(feature = "plus")]
    fn panic_at_an_outcome(conn: &mut bencher_schema::context::DbConnection) {
        use diesel::{Connection as _, connection::InstrumentationEvent};

        conn.set_instrumentation(|event: InstrumentationEvent<'_>| {
            let panics = matches!(event, InstrumentationEvent::RollbackTransaction { .. })
                || is_outcome(&event);
            assert!(!panics, "injected panic");
        });
    }

    /// The stored statuses of an execution that gave its result.
    #[cfg(feature = "plus")]
    const COMPLETED: i32 = 2;
    #[cfg(feature = "plus")]
    const FAILED: i32 = 3;

    /// A job in progress whose 1 iteration ended with `status`, and which waits for no runner, with
    /// `tries` at its results that never returned. It stands alone, with none of the rows it refers to.
    #[cfg(feature = "plus")]
    fn insert_job_past_its_wait(
        conn: &mut bencher_schema::context::DbConnection,
        job: bencher_json::JobUuid,
        status: i32,
        tries: i32,
    ) -> JobId {
        use diesel::{ExpressionMethods as _, RunQueryDsl as _};

        use bencher_json::{JobStatus, JobUuid, Priority};
        use bencher_schema::{macros::sql::last_insert_rowid, schema};

        let config = serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": "00000000-0000-0000-0000-000000000001",
            "digest": format!("sha256:{}", "0".repeat(64)),
            "timeout": 3600,
        });
        diesel::sql_query("PRAGMA foreign_keys = OFF")
            .execute(conn)
            .unwrap();
        diesel::insert_into(schema::job::table)
            .values((
                schema::job::uuid.eq(job),
                schema::job::report_id.eq(1),
                schema::job::project_id.eq(1),
                schema::job::organization_id.eq(1),
                schema::job::source_ip.eq("127.0.0.1"),
                schema::job::spec_id.eq(1),
                schema::job::config.eq(config.to_string()),
                schema::job::timeout.eq(3600),
                schema::job::priority.eq(Priority::Plus),
                schema::job::status.eq(JobStatus::Running),
                schema::job::processing_tries.eq(tries),
                schema::job::created.eq(0),
                schema::job::modified.eq(0),
            ))
            .execute(conn)
            .unwrap();
        let job_id = diesel::select(last_insert_rowid())
            .get_result::<JobId>(conn)
            .unwrap();
        diesel::insert_into(schema::job_execution::table)
            .values((
                schema::job_execution::uuid.eq(JobUuid::new()),
                schema::job_execution::job_id.eq(job_id),
                schema::job_execution::report_id.eq(1),
                schema::job_execution::iteration.eq(0),
                schema::job_execution::runner_id.eq(1),
                schema::job_execution::timeout.eq(3600),
                schema::job_execution::status.eq(status),
                schema::job_execution::sent.eq(0),
                schema::job_execution::started.eq(Some(0)),
                schema::job_execution::ended.eq(Some(1)),
                schema::job_execution::last_heartbeat.eq(0),
            ))
            .execute(conn)
            .unwrap();
        job_id
    }

    // Fails if a server that is recovering the jobs of its last process hears the stop signal only
    // once the recovery ends.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn sigterm_shuts_down_a_server_during_its_recovery() {
        use futures_util::{FutureExt as _, future::join};
        use nix::{sys::signal::kill, unistd::Pid};

        let dir = tempfile::tempdir().unwrap();
        let server = super::create_api_server(config_in(dir.path()))
            .await
            .unwrap();
        let context = server.app_private();
        let shutdown = context.shutdown.clone();
        // The recovery waits for the writer, which the test holds until the stop is heard.
        let writer = context.database.connection.clone().lock_owned().await;
        let log = discard();
        let _listening = signal(SignalKind::terminate()).unwrap();
        let mut serving = std::pin::pin!(super::serve_until_stopped(
            &log,
            server,
            std::future::pending()
        ));
        assert!(serving.as_mut().now_or_never().is_none());

        kill(Pid::this(), Signal::SIGTERM).unwrap();
        let heard = async {
            shutdown.cancelled().await;
            drop(writer);
        };

        tokio::time::timeout(std::time::Duration::from_secs(10), join(serving, heard))
            .await
            .expect("SIGTERM was not heard during the recovery")
            .0
            .unwrap();
    }

    // Fails if a start leaves the artifact bytes that no row holds, or if the stop waits for the sweep
    // that deletes them.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn a_start_sweeps_the_artifacts_until_the_stop() {
        use futures_util::future::join;

        let dir = tempfile::tempdir().unwrap();
        let artifacts = dir
            .path()
            .join("registry")
            .join(bencher_json::ProjectUuid::new().to_string())
            .join("artifacts/sha256");
        std::fs::create_dir_all(&artifacts).unwrap();
        let leaked = artifacts.join("a".repeat(64));
        // Older than any upload that may still claim it.
        std::fs::File::create(&leaked)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();

        let log = discard();
        for held in [true, false] {
            let server = super::create_api_server(config_in(dir.path()))
                .await
                .unwrap();
            let context = server.app_private();
            // The sweep waits for this lock before it deletes anything.
            let holds = if held {
                Some(context.oci_storage().lock_artifact_holds().await)
            } else {
                None
            };
            let stop = async {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                context.shutdown.cancel();
            };

            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                join(super::keep_jobs(&log, context), stop),
            )
            .await
            .expect("the stop waited for the sweep")
            .0
            .unwrap();

            drop(holds);
            assert_eq!(leaked.exists(), held);
            super::shutdown(
                &log,
                std::sync::Arc::new(server),
                tokio::task::JoinSet::new(),
            )
            .await
            .unwrap();
        }
    }

    // Fails if a normal stop kills the replica, which cuts Litestream's last sync, rather than
    // sending it SIGTERM and waiting for it to exit.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn a_normal_stop_sends_sigterm_and_waits_for_the_replica() {
        let dir = tempfile::tempdir().unwrap();
        let synced = dir.path().join("synced");
        // On SIGTERM the replica takes a moment to write its marker, as Litestream's last sync
        // does, then exits.
        let (replicator, mut out) = stand_in(
            r#"trap 'sleep 0.2; touch "$1"; exit 0' TERM; echo ready; while :; do sleep 0.05; done"#,
            &synced,
        );
        ready(&mut out).await;

        replicator.stop(&discard()).await;

        assert!(synced.exists(), "the replica did not finish its last sync");
        ended(&mut out).await;
    }

    // Fails if the replica shares the API's process group, where a terminal's ctrl-c reaches it
    // too: the API's SIGTERM is then Litestream's second stop signal, which skips its last sync.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn the_replica_has_its_own_process_group() {
        use nix::unistd::{Pid, getpgid, getpgrp};
        use tokio::io::{AsyncBufReadExt as _, BufReader};

        let dir = tempfile::tempdir().unwrap();
        let (replicator, mut out) = stand_in("echo $$; exec sleep 600", &dir.path().join("unused"));
        let mut id = String::new();
        BufReader::new(&mut out).read_line(&mut id).await.unwrap();
        let replica = Pid::from_raw(id.trim().parse().unwrap());

        let group = getpgid(Some(replica)).unwrap();

        assert_eq!(
            group, replica,
            "the replica does not lead its own process group"
        );
        assert_ne!(
            group,
            getpgrp(),
            "the replica is in the API's process group"
        );
        drop(replicator);
        ended(&mut out).await;
    }

    // Fails if a replica that ignores SIGTERM holds a normal stop past its bound, the stop gives
    // up before the bound, or the replica outlives the stop.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn a_replica_that_ignores_sigterm_is_killed_past_the_bound() {
        let dir = tempfile::tempdir().unwrap();
        let (replicator, mut out) = stand_in(
            "trap '' TERM; echo ready; exec sleep 600",
            &dir.path().join("unused"),
        );
        ready(&mut out).await;

        tokio::time::pause();
        let started = tokio::time::Instant::now();
        replicator.stop(&discard()).await;
        let waited = started.elapsed();
        tokio::time::resume();

        // Time is paused, so the wait is exactly the bound, and a longer bound shows.
        assert!(
            (LITESTREAM_STOP_TIMEOUT..LITESTREAM_STOP_TIMEOUT * 2).contains(&waited),
            "the stop waited {waited:?}"
        );
        ended(&mut out).await;
    }

    // Fails if a start that fails after replication began leaves the replica running, as a
    // replicator that its owner detaches on drop does.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn a_failed_start_leaves_no_replica_running() {
        let dir = tempfile::tempdir().unwrap();
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut json = json_in(dir.path());
        json.server.bind_address = held.local_addr().unwrap();
        // The replica holds the only write end of the pipe, so the read ends once the replica
        // does.
        let (replica_out, replica_in) = std::io::pipe().unwrap();
        let mut replica_out = Receiver::from_owned_fd(replica_out.into()).unwrap();
        let mut replica = tokio::process::Command::new("sleep");
        replica.arg("600").stdout(replica_in);

        let started = super::create_api_server_with(ConfigTx::new(json.into()).unwrap(), || {
            Replicator::start(replica)
        })
        .await;

        assert!(
            matches!(&started, Err(ApiError::ConfigTxError(error)) if error.is_bind_error()),
            "the start did not fail to bind"
        );
        drop(started);
        ended(&mut replica_out).await;
    }

    // Fails if a server whose secret is an example of the documentation restores or opens its
    // database before it is refused, with its configuration in the environment or in a file.
    #[cfg(all(feature = "plus", unix))]
    #[tokio::test]
    async fn an_example_secret_stops_the_start_before_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bencher.json");
        let mut json = json_in(dir.path());
        json.security.secret_key = "UJu7Cpxb-zFaJYqXD-3mDDSDyj-ZvfxZFZs-X58xjxPy"
            .parse()
            .unwrap();
        let mut config = serde_json::to_value(json).unwrap();
        config["plus"] = serde_json::json!({
            "disaster_recovery": {
                "replica": { "scheme": "file", "path": dir.path().join("replica") },
            },
        });
        std::fs::write(&path, config.to_string()).unwrap();

        // The file alone, then the same configuration in the environment.
        for (name, value) in [
            (
                bencher_config::BENCHER_CONFIG_PATH,
                path.as_os_str().to_owned(),
            ),
            (bencher_config::BENCHER_CONFIG, config.to_string().into()),
        ] {
            #[expect(
                unsafe_code,
                reason = "the server reads its configuration from the environment"
            )]
            // SAFETY: nextest runs every test in its own process, so no other thread reads the
            // environment.
            unsafe {
                std::env::set_var(name, value);
            }
            let started = super::run(
                &discard(),
                #[cfg(feature = "sentry")]
                sentry::init(()),
            )
            .await;

            assert!(
                matches!(
                    &started,
                    Err(ApiError::ConfigTxError(
                        bencher_config::ConfigTxError::PublishedSecret(
                            bencher_config::PublishedSecretError::SecretKey
                        )
                    ))
                ),
                "{name}: {started:?}"
            );
            assert!(!dir.path().join("bencher.db").exists(), "{name}");
        }
    }

    // Fails if a server that could not bind its port does not ask whether another instance holds
    // it, or one refused for any other reason, such as the license that disaster recovery needs,
    // does.
    #[test]
    fn only_a_bind_failure_hints_at_another_instance() {
        let address: SocketAddr = "127.0.0.1:6610".parse().unwrap();
        let bind = ApiError::ConfigTxError(bencher_config::ConfigTxError::CreateServer(Box::new(
            dropshot::BuildError::BindError {
                address,
                error: std::io::Error::from(std::io::ErrorKind::AddrInUse),
            },
        )));
        assert!(bind.hint().is_some_and(|hint| hint.contains("same port")));

        #[cfg(feature = "plus")]
        assert_eq!(
            ApiError::ConfigTxError(bencher_config::ConfigTxError::DisasterRecoveryLicense).hint(),
            None
        );
        assert_eq!(
            ApiError::CtrlC(std::io::Error::from(std::io::ErrorKind::Interrupted)).hint(),
            None
        );
    }
}
