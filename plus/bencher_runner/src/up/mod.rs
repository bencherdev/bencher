use bencher_json::RunnerResourceId;
use bencher_json::runner::PauseReason;
use bencher_oci::Eviction;
use camino::Utf8Path;
use slog::{Logger, error, info, warn};
use url::Url;

use crate::checksum::self_checksum;
#[cfg(target_os = "linux")]
use crate::counter::{
    Lack,
    baseline::{BaselineStore, VmShape},
    perf::host_can_count,
};
use crate::cpu::CpuLayout;
use crate::host::{health::Health, md};
use crate::log_level::SandboxLogLevel;
use crate::maintenance::RUN_DIR;
#[cfg(target_os = "linux")]
use crate::maintenance::marker_present;
use crate::tuning::{TuningConfig, preflight};

mod api_client;
mod artifact;
mod error;
mod job;
mod keep_alive;
mod state_machine;
mod websocket;

pub use error::UpError;

use api_client::RunnerApiClient;
use bencher_json::runner::{RunnerMessage, ServerMessage};
use error::{SelfUpdateError, WebSocketError};
use job::execute_job;
use state_machine::{ChannelStateMachine, Effect, Input, LogLevel, Probe};

use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use websocket::JobChannel;

const TRANSIENT_RETRY_BASE: Duration = Duration::from_secs(5);
const TRANSIENT_RETRY_JITTER: u64 = 5;

fn transient_retry_delay() -> Duration {
    use rand::RngExt as _;
    let jitter = rand::rng().random_range(0..=TRANSIENT_RETRY_JITTER);
    TRANSIENT_RETRY_BASE + Duration::from_secs(jitter)
}

#[derive(Debug)]
pub struct UpConfig {
    pub host: Url,
    pub key: bencher_valid::RunnerKey,
    pub runner: RunnerResourceId,
    pub poll_timeout_secs: u32,
    pub tuning: TuningConfig,
    /// CPU layout for isolating benchmark cores from housekeeping tasks.
    /// `None` until tuning is applied at runtime (so SMT state is reflected).
    pub cpu_layout: Option<CpuLayout>,
    /// Maximum size in bytes for collected stdout/stderr.
    pub max_output_size: Option<usize>,
    /// Maximum number of output files to decode.
    pub max_file_count: Option<u32>,
    /// Maximum number of symlinks to follow during path resolution.
    pub max_symlinks: Option<u32>,
    /// Sandbox process log level.
    pub sandbox_log_level: SandboxLogLevel,
    /// Whether to allow non-sandboxed execution.
    pub allow_no_sandbox: bool,
    /// Take no Job while an md array syncs, rebuilds, or scrubs.
    pub raid_pause: bool,
    /// Disable auto-update: do not send runner metadata to the server.
    pub no_auto_update: bool,
    /// Update channel for automatic updates.
    pub update_channel: bencher_valid::UpdateChannel,
    /// Maximum download size in bytes for self-update binaries.
    pub max_download_size: Option<u64>,
    /// The bytes of image blobs kept across Jobs in the state directory, or
    /// none to keep no store.
    pub image_cache_size: Option<NonZeroU64>,
    pub state_dir: camino::Utf8PathBuf,
    pub jail_user: crate::jail::JailUser,
}

pub struct Up {
    config: UpConfig,
}

impl Up {
    pub fn new(config: UpConfig) -> Self {
        Self { config }
    }

    #[cfg_attr(
        not(target_os = "linux"),
        expect(unused_mut, reason = "mut needed on Linux for CPU layout detection")
    )]
    pub fn run(mut self, log: &Logger) -> Result<(), UpError> {
        crate::signal::install_handlers();

        // The host is prepared on demand, not here, because a runner serving
        // only non-sandboxed specs must come up without root.
        info!(log, "Runner starting";
            "version" => bencher_json::BENCHER_API_VERSION,
            "host" => self.config.host.as_str(),
            "runner" => %self.config.runner,
            "poll_timeout_secs" => self.config.poll_timeout_secs,
            "state_dir" => self.config.state_dir.as_str(),
            "allow_no_sandbox" => self.config.allow_no_sandbox,
            "raid_pause" => self.config.raid_pause,
        );

        #[cfg(target_os = "linux")]
        let runner_lock =
            crate::runner_lock::RunnerLock::acquire(log).map_err(crate::RunnerError::from)?;
        #[cfg(target_os = "linux")]
        // A runner that may run Jobs with no sandbox still serves those on a
        // kernel without `cgroup.kill`.
        crate::jail::prepare_at_startup(log, &runner_lock, !self.config.allow_no_sandbox)
            .map_err(crate::RunnerError::from)?;
        #[cfg(target_os = "linux")]
        if crate::jail::current_euid() != 0 {
            warn!(log, "Job lock not taken, so host maintenance may run during a Job";
                "path" => RUN_DIR,
            );
        }

        // With a cap, a store the runner cannot take stops it here, rather than
        // failing every Job it claims.
        #[cfg(unix)]
        if self.config.image_cache_size.is_some() {
            crate::jail::StateDir::new(self.config.state_dir.clone())
                .and_then(|state_dir| state_dir.create())
                .map_err(crate::RunnerError::from)?;
        }

        // Warn about host conditions that limit benchmark accuracy (Linux only)
        preflight::log_host_warnings(log);

        // Apply host tuning, which persists until the host reboots (no-op on
        // non-Linux). This must happen before CPU layout detection so that SMT
        // changes are reflected in the core count.
        let _tuning_guard = crate::tuning::apply(log, &self.config.tuning);

        // Re-detect CPU layout after tuning (SMT may have changed core count).
        // Linux-only: CpuLayout::detect() reads /sys/devices which only exists on Linux.
        #[cfg(target_os = "linux")]
        {
            let cpu_layout = CpuLayout::detect(log);
            crate::tuning::apply_cpu_scoped(log, &self.config.tuning, &cpu_layout);
            cpu_layout.log_isolation(log);
            self.config.cpu_layout = Some(cpu_layout);
        }

        let client = RunnerApiClient::new(
            self.config.host.clone(),
            self.config.key.clone(),
            self.config.runner.clone(),
        );

        let channel_url = client.channel_url()?;

        info!(log, "Connecting to channel");

        run_driver(log, &self.config, &channel_url, client.key())
    }
}

/// Effect-driven protocol loop. The state machine decides what to do; this
/// function executes effects and feeds I/O results back.
fn run_driver(
    log: &Logger,
    config: &UpConfig,
    channel_url: &Url,
    key: &str,
) -> Result<(), UpError> {
    // Only the canary channel converges by checksum, so stable runners keep
    // their wire format checksum-free.
    let checksum =
        if config.no_auto_update || config.update_channel != bencher_valid::UpdateChannel::Canary {
            None
        } else {
            match self_checksum() {
                Ok(checksum) => Some(checksum),
                Err(e) => {
                    warn!(log, "Runner checksum failed"; "error" => %e);
                    None
                },
            }
        };
    let runner_metadata =
        build_runner_metadata(config.no_auto_update, config.update_channel, checksum);
    if let Some(channel) = runner_metadata
        .as_ref()
        .and_then(|metadata| metadata.channel)
    {
        info!(log, "Update channel"; "channel" => %channel);
    }
    let mut host = Host {
        preparation: crate::jail::HostPreparation::new(),
        turn: Turn::default(),
        health: Health::default(),
    };
    #[cfg(target_os = "linux")]
    note_stale_shapes(log, config, &mut host.preparation);
    let mut sm = ChannelStateMachine::new(config.poll_timeout_secs, runner_metadata);
    let mut ws: Option<Arc<Mutex<JobChannel>>> = None;

    drive(log, &mut sm, crate::signal::stop_requested, |effect| {
        execute_effect(
            log,
            effect,
            config,
            channel_url,
            key,
            &mut ws,
            &mut host,
            crate::signal::stop_requested,
        )
    })
}

/// Executes the machine's effects and feeds their inputs back until it exits.
///
/// A stop reaches the machine once, ahead of the next effect, which still runs
/// unless the machine exits first, so a running Job's result can go out.
fn drive<S, F>(
    log: &Logger,
    sm: &mut ChannelStateMachine,
    stopped: S,
    mut execute: F,
) -> Result<(), UpError>
where
    S: Fn() -> bool,
    F: FnMut(Effect) -> EffectResult,
{
    let mut effects: VecDeque<Effect> =
        ChannelStateMachine::initial_effects().into_iter().collect();
    let mut stop_fed = false;
    while let Some(effect) = effects.pop_front() {
        if !stop_fed && stopped() {
            stop_fed = true;
            info!(log, "Shutdown signal received");
            effects.push_front(effect);
            for shutdown in sm.step(Input::Shutdown).into_iter().rev() {
                effects.push_front(shutdown);
            }
            continue;
        }

        match execute(effect) {
            EffectResult::Continue => {},
            EffectResult::Input(input) => {
                effects.clear();
                effects.extend(sm.step(input));
            },
            EffectResult::Exit => {
                return if stopped() {
                    Err(UpError::Shutdown)
                } else {
                    Ok(())
                };
            },
        }
    }

    Ok(())
}

enum EffectResult {
    /// Effect produced no input; continue to next effect.
    Continue,
    /// Effect produced an input; feed it to the state machine.
    Input(Input),
    /// Exit the protocol loop.
    Exit,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the driver's state, borrowed for one effect"
)]
fn execute_effect(
    log: &Logger,
    effect: Effect,
    config: &UpConfig,
    channel_url: &Url,
    key: &str,
    ws: &mut Option<Arc<Mutex<JobChannel>>>,
    host: &mut Host,
    stopped: impl Fn() -> bool,
) -> EffectResult {
    match effect {
        Effect::Connect => {
            // The channel can stay down for long after the last Job's files are gone.
            host.release_job_lock();
            match JobChannel::connect(channel_url, key) {
                Ok(new_ws) => {
                    *ws = Some(Arc::new(Mutex::new(new_ws)));
                    EffectResult::Input(Input::Connected)
                },
                Err(e) => {
                    warn!(log, "Channel connection failed"; "error" => bencher_logger::capped(&e));
                    EffectResult::Input(Input::ConnectionFailed)
                },
            }
        },
        Effect::Send(msg) => match try_send(ws.as_ref(), &msg) {
            Ok(()) => EffectResult::Continue,
            Err(e) => {
                warn!(log, "Channel send failed"; "error" => bencher_logger::capped(&e));
                EffectResult::Input(Input::ConnectionFailed)
            },
        },
        Effect::Probe => EffectResult::Input(Input::Probed(probe_host(
            log,
            Utf8Path::new(RUN_DIR),
            config,
            host,
            ws.as_deref(),
            stopped,
        ))),
        Effect::ReleaseJobLock => {
            host.release_job_lock();
            EffectResult::Continue
        },
        Effect::PauseBegan(reasons) => {
            log_pause_began(log, &reasons);
            EffectResult::Continue
        },
        Effect::PauseEnded => {
            info!(log, "Pause ended");
            EffectResult::Continue
        },
        Effect::HoldOff(hold) => {
            info!(log, "Holding off the reconnect"; "hold_secs" => hold.as_secs());
            sleep_unless_stopped(hold, stopped);
            EffectResult::Continue
        },
        Effect::Receive(timeout) => EffectResult::Input(receive_input(log, ws.as_ref(), timeout)),
        Effect::WaitForJob(timeout) => {
            EffectResult::Input(wait_for_job_input(log, ws.as_ref(), timeout, stopped))
        },
        Effect::ExecuteJob(job) => {
            let Some(ws_ref) = ws.as_ref() else {
                error!(log, "Channel not connected for the Job"; "job" => %job.uuid);
                return EffectResult::Input(Input::ConnectionFailed);
            };
            let result = execute_job(log, config, &job, ws_ref, &mut host.preparation);
            EffectResult::Input(Input::JobFinished(result))
        },
        Effect::SleepBeforeReconnect(reason) => {
            let delay = transient_retry_delay();
            info!(log, "Reconnecting"; "delay_secs" => delay.as_secs(), "reason" => %reason);
            std::thread::sleep(delay);
            EffectResult::Continue
        },
        Effect::Close => {
            if let Some(ws_ref) = ws.as_ref()
                && let Ok(mut ws_guard) = ws_ref.lock()
            {
                ws_guard.close();
            }
            *ws = None;
            EffectResult::Continue
        },
        Effect::ReportOutcome(outcome) => {
            report_outcome(log, &outcome);
            EffectResult::Continue
        },
        Effect::Log(level, msg) => {
            log_message(log, level, &msg);
            EffectResult::Continue
        },
        Effect::SelfUpdate {
            version,
            url,
            checksum,
        } => {
            // The update replaces this process, and with it every thread.
            if !host.preparation.leftovers().settle(stopped) {
                return EffectResult::Input(Input::SelfUpdateFailed);
            }
            match self_update(log, &version, &url, &checksum, config.max_download_size) {
                Ok(()) => EffectResult::Exit,
                Err(e) => {
                    warn!(log, "Self-update failed"; "error" => bencher_logger::capped(&e));
                    EffectResult::Input(Input::SelfUpdateFailed)
                },
            }
        },
        Effect::Exit => EffectResult::Exit,
    }
}

/// Note each shape the runner has a baseline of from another host identity, as an older runner's,
/// and none of from this one.
#[cfg(target_os = "linux")]
fn note_stale_shapes(
    log: &Logger,
    config: &UpConfig,
    preparation: &mut crate::jail::HostPreparation,
) {
    let host = match crate::vm::host_identity(preparation) {
        Ok(host) => host,
        Err(e) => {
            warn!(log, "Stale counter baselines not found"; "error" => bencher_logger::capped(&e));
            return;
        },
    };
    let store = BaselineStore::new(&config.state_dir);
    for shape in store.stale_shapes(log, &host) {
        preparation
            .counting()
            .note_uncalibrated(shape, Lack::Baseline);
    }
}

/// Probes the host once what the last Job left on the disk is gone, and calibrates behind a clear
/// probe.
///
/// The probe lets go of the job lock and takes it again, so host maintenance that is due has its turn
/// then, and never beside a Job's files that still go.
fn probe_host<S>(
    log: &Logger,
    run_dir: &Utf8Path,
    config: &UpConfig,
    host: &mut Host,
    ws: Option<&Mutex<JobChannel>>,
    stopped: S,
) -> Probe
where
    S: Fn() -> bool,
{
    probe_host_then(log, run_dir, config, host, ws, stopped, |preparation| {
        calibrate_uncalibrated(log, run_dir, config, preparation, ws, host_can_count)
    })
}

/// [`probe_host`] with the runner's own `work` behind a clear probe as a parameter, so a test can
/// stand in for it.
fn probe_host_then<S, W>(
    log: &Logger,
    run_dir: &Utf8Path,
    config: &UpConfig,
    host: &mut Host,
    ws: Option<&Mutex<JobChannel>>,
    stopped: S,
    mut work: W,
) -> Probe
where
    S: Fn() -> bool,
    W: FnMut(&mut crate::jail::HostPreparation) -> bool,
{
    let Host {
        preparation,
        turn,
        health,
    } = host;
    if !settle_leftovers(log, config, preparation, ws, &stopped) {
        // The runner is about to exit, with its turn.
        return Probe {
            reasons: Vec::new(),
            health: None,
            now: bencher_json::DateTime::now(),
        };
    }
    probe_then_work(
        || {
            probe(
                log,
                Utf8Path::new(crate::host::SYSFS),
                run_dir,
                config,
                turn,
                health,
            )
        },
        || {
            // A calibration that is cut leaves files too.
            work(preparation) && settle_leftovers(log, config, preparation, ws, &stopped)
        },
    )
}

/// Probe, and do the runner's own `work` behind a clear probe, with the job lock held and before
/// `Ready`, so no job waits for it. Maintenance or a RAID sync can begin meanwhile, so the answer is
/// always a probe that no work followed.
fn probe_then_work<P, W>(mut probe: P, mut work: W) -> Probe
where
    P: FnMut() -> Probe,
    W: FnMut() -> bool,
{
    loop {
        let probed = probe();
        if !probed.reasons.is_empty() || !work() {
            return probed;
        }
    }
}

/// Waits for what the last Job left on the disk, however long that takes, unless the runner is
/// `stopped`, and returns whether all of it is gone.
fn settle_leftovers<S>(
    log: &Logger,
    config: &UpConfig,
    preparation: &mut crate::jail::HostPreparation,
    ws: Option<&Mutex<JobChannel>>,
    stopped: S,
) -> bool
where
    S: Fn() -> bool,
{
    let leftovers = preparation.leftovers();
    if leftovers.are_gone() {
        return true;
    }
    info!(log, "Waiting for the last Job's files to be gone");
    keep_channel(log, config, ws, || leftovers.settle(stopped))
}

/// Runs `work` with a sign of life to the server, where there is a channel to it.
fn keep_channel<W, T>(log: &Logger, config: &UpConfig, ws: Option<&Mutex<JobChannel>>, work: W) -> T
where
    W: FnOnce() -> T,
{
    let Some(ws) = ws else {
        return work();
    };
    let cores = job::housekeeping_cores(config);
    keep_alive::keep_alive(log, ws, &cores, keep_alive::PING_INTERVAL, work)
}

/// Take a baseline of each shape an execution or the runner's start noted, unless `run_dir` holds a
/// maintenance marker, and return whether any was tried.
#[cfg(target_os = "linux")]
fn calibrate_uncalibrated(
    log: &Logger,
    run_dir: &Utf8Path,
    config: &UpConfig,
    preparation: &mut crate::jail::HostPreparation,
    ws: Option<&Mutex<JobChannel>>,
    can_count: impl Fn() -> bool,
) -> bool {
    calibrate_each(
        log,
        preparation,
        crate::signal::stop_requested,
        || marker_present(run_dir.as_std_path()),
        can_count,
        |preparation, shape| {
            keep_channel(log, config, ws, || {
                let Some(calibration) = job::calibration_config(config, shape) else {
                    return Ok(());
                };
                crate::vm::calibrate(
                    log,
                    &calibration,
                    preparation,
                    Some(crate::signal::stop_flag()),
                )
            })
        },
    )
}

/// Only Linux hosts have VMs to calibrate.
#[cfg(not(target_os = "linux"))]
fn calibrate_uncalibrated(
    _log: &Logger,
    _run_dir: &Utf8Path,
    _config: &UpConfig,
    _preparation: &mut crate::jail::HostPreparation,
    _ws: Option<&Mutex<JobChannel>>,
    _can_count: impl Fn() -> bool,
) -> bool {
    false
}

/// Only Linux hosts count their guests.
#[cfg(not(target_os = "linux"))]
fn host_can_count() -> bool {
    false
}

/// Calibrate each shape noted in `preparation` with `calibrate`, and return whether any was tried.
/// The shapes that are left once the runner is `stopped`, or once host `maintenance` is due, stay
/// noted.
///
/// A job that asks for no counters notes its shape too, so `can_count` asks the host here, between
/// 2 jobs, and nothing is logged for a host that cannot: a run that asks for its counters says why
/// it has none. The shape is forgotten and keeps its try, so the next job of its shape has the host
/// asked again.
#[cfg(target_os = "linux")]
fn calibrate_each<S, M, H, C>(
    log: &Logger,
    preparation: &mut crate::jail::HostPreparation,
    stopped: S,
    maintenance: M,
    can_count: H,
    mut calibrate: C,
) -> bool
where
    S: Fn() -> bool,
    M: Fn() -> bool,
    H: Fn() -> bool,
    C: FnMut(&mut crate::jail::HostPreparation, &VmShape) -> Result<(), crate::RunnerError>,
{
    let mut tried = false;
    while !stopped()
        && !maintenance()
        && let Some((shape, lack)) = preparation.counting().next_uncalibrated()
    {
        if !can_count() {
            preparation.counting().give_back(&shape, lack);
            continue;
        }
        tried = true;
        info!(log, "Calibrating the empty VM's counters";
            "reason" => %lack,
            "vcpus" => %shape.vcpus,
            "memory_mib" => shape.memory.to_mib(),
            "runs" => crate::counter::CALIBRATION_RUNS,
        );
        if let Err(e) = calibrate(preparation, &shape) {
            if stopped() {
                info!(log, "Calibration stopped");
            } else {
                warn!(log, "Counters not calibrated"; "error" => bencher_logger::capped(&e));
            }
        }
    }
    tried
}

/// What the driver keeps of the host between effects, dropped in this order, so the runner's turn
/// outlasts the files that its exit waits for.
#[derive(Default)]
struct Host {
    preparation: crate::jail::HostPreparation,
    turn: Turn,
    health: Health,
}

impl Host {
    /// Ends the runner's turn, unless what its last Job left is still on the disk, beside which host
    /// maintenance would run.
    fn release_job_lock(&mut self) {
        if !self.preparation.leftovers().are_gone() {
            return;
        }
        self.turn.release();
    }
}

/// The runner's turn at the job lock, held from a clear probe until the
/// state machine releases it.
#[derive(Default)]
struct Turn {
    lock: Option<TurnLock>,
}

#[cfg(target_os = "linux")]
type TurnLock = crate::job_lock::JobLock;
/// Only Linux hosts have a job lock.
#[cfg(not(target_os = "linux"))]
type TurnLock = !;

impl Turn {
    fn release(&mut self) {
        self.lock = None;
    }
}

/// What the host says about taking a Job, read at the idle decision point;
/// the job lock is kept, and the blob store evicted, only when there is no
/// reason to pause.
#[cfg_attr(
    not(target_os = "linux"),
    expect(unused_variables, unused_mut, reason = "the job lock is Linux only")
)]
fn probe(
    log: &Logger,
    sysfs: &Utf8Path,
    run_dir: &Utf8Path,
    config: &UpConfig,
    turn: &mut Turn,
    health: &mut Health,
) -> Probe {
    turn.release();
    let arrays = md::arrays(sysfs);
    let mut reasons = if config.raid_pause {
        md::raid_reasons(&arrays)
    } else {
        Vec::new()
    };
    #[cfg(target_os = "linux")]
    match crate::job_lock::JobLock::take_at(log, run_dir, crate::jail::current_euid()) {
        Ok(lock) => {
            if reasons.is_empty() {
                turn.lock = Some(lock);
            }
        },
        Err(reason) => reasons.push(reason),
    }
    if reasons.is_empty() {
        evict_blob_store(log, config);
    }
    Probe {
        reasons,
        health: Some(health.read(log, sysfs, &arrays)),
        now: bencher_json::DateTime::now(),
    }
}

/// No Job runs at a clear probe, so nothing writes to the store, and a pass
/// that fails leaves the next clear probe to try again.
fn evict_blob_store(log: &Logger, config: &UpConfig) {
    let cap = config.image_cache_size.map_or(0, NonZeroU64::get);
    match evict_blobs(&config.state_dir, cap) {
        Ok(Eviction {
            temporary,
            blobs,
            bytes,
            total,
            failed,
        }) => {
            if failed > 0 {
                warn!(log, "Blob store entries not evicted";
                    "failed_entries" => failed,
                    "temporary_files" => temporary,
                    "blobs" => blobs,
                    "bytes" => bytes,
                    "total_bytes" => total,
                    "cap_bytes" => cap,
                );
            } else if temporary > 0 || blobs > 0 {
                info!(log, "Blob store evicted";
                    "temporary_files" => temporary,
                    "blobs" => blobs,
                    "bytes" => bytes,
                    "total_bytes" => total,
                    "cap_bytes" => cap,
                );
            }
        },
        Err(e) => {
            warn!(log, "Blob store not evicted";
                "state_dir" => config.state_dir.as_str(),
                "error" => bencher_logger::capped(&e),
            );
        },
    }
}

/// Only from a state directory proven the runner's, since the pass deletes.
fn evict_blobs(state_dir: &Utf8Path, cap: u64) -> Result<Eviction, crate::RunnerError> {
    let store = crate::jail::blob_store(state_dir);
    if let Err(e) = store.dir().symlink_metadata() {
        // A runner with no cap keeps no store, so one it cannot reach is not
        // its own to empty.
        if e.kind() == std::io::ErrorKind::NotFound
            || (cap == 0 && e.kind() == std::io::ErrorKind::PermissionDenied)
        {
            return Ok(Eviction::default());
        }
        return Err(e.into());
    }
    #[cfg(unix)]
    crate::jail::StateDir::new(state_dir.to_owned())?.check_root_is_ours()?;
    Ok(store.evict(cap)?)
}

fn log_pause_began(log: &Logger, reasons: &[PauseReason]) {
    for reason in reasons {
        match reason {
            PauseReason::Raid {
                array,
                action,
                done,
                total,
                speed,
            } => {
                let percent = done
                    .zip(*total)
                    .and_then(|(done, total)| done.saturating_mul(100).checked_div(total));
                info!(log, "Paused for a RAID sync";
                    "array" => array,
                    "action" => ?action,
                    "percent" => percent,
                    "speed_kib" => speed,
                );
            },
            PauseReason::Maintenance { marker, lock } => {
                info!(log, "Paused for host maintenance"; "marker" => marker, "lock" => lock);
            },
            PauseReason::Other => {},
        }
    }
}

/// A stop ends the wait within a second, since a paused hold lasts a whole poll.
fn sleep_unless_stopped(duration: Duration, stopped: impl Fn() -> bool) {
    let deadline = Instant::now() + duration;
    while !stopped() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(Duration::from_secs(1)));
    }
}

fn try_send(
    ws: Option<&Arc<Mutex<JobChannel>>>,
    msg: &RunnerMessage,
) -> Result<(), WebSocketError> {
    let ws_ref = ws.ok_or(WebSocketError::NotConnected)?;
    let mut ws_guard = ws_ref
        .lock()
        .map_err(|_poison| WebSocketError::LockPoisoned)?;
    ws_guard.send_message(msg)
}

fn receive_input(log: &Logger, ws: Option<&Arc<Mutex<JobChannel>>>, timeout: Duration) -> Input {
    let Some(ws_ref) = ws else {
        return Input::ConnectionFailed;
    };
    let Ok(mut ws_guard) = ws_ref.lock() else {
        return Input::ConnectionFailed;
    };
    match ws_guard.read_message_timeout(timeout) {
        Ok(Some(msg)) => Input::Message(msg),
        Ok(None) => Input::ReceiveTimeout,
        Err(e) => {
            warn!(log, "Channel connection lost"; "error" => bencher_logger::capped(&e));
            Input::ConnectionFailed
        },
    }
}

fn wait_for_job_input(
    log: &Logger,
    ws: Option<&Arc<Mutex<JobChannel>>>,
    timeout: Duration,
    stopped: impl Fn() -> bool,
) -> Input {
    let Some(ws_ref) = ws else {
        return Input::ConnectionFailed;
    };
    let Ok(mut ws_guard) = ws_ref.lock() else {
        return Input::ConnectionFailed;
    };
    match ws_guard.wait_for_job(timeout, stopped) {
        Ok(websocket::WaitResult::Job(job)) => Input::Message(ServerMessage::Job(job)),
        Ok(websocket::WaitResult::NoJob) => Input::Message(ServerMessage::NoJob),
        Ok(websocket::WaitResult::Update(msg)) => Input::Message(msg),
        // wait_for_job conflates timeout and connection errors in Err;
        // ConnectionFailed is the safer default — the state machine will
        // reconnect either way, and Close on a dead connection is a no-op.
        Err(e) => {
            warn!(log, "Channel connection lost"; "error" => bencher_logger::capped(&e));
            Input::ConnectionFailed
        },
    }
}

fn report_outcome(log: &Logger, outcome: &state_machine::JobOutcome) {
    let state_machine::JobOutcome { job, kind, acked } = outcome;
    match kind {
        state_machine::TerminalKind::Completed {
            exit_code,
            stdout_bytes,
            stderr_bytes,
        } => {
            info!(log, "Job completed";
                "job" => %job,
                "exit_code" => *exit_code,
                "stdout_bytes" => *stdout_bytes,
                "stderr_bytes" => *stderr_bytes,
            );
        },
        state_machine::TerminalKind::Failed { error } => {
            info!(log, "Job failed"; "job" => %job, "error" => bencher_logger::capped(error));
        },
        state_machine::TerminalKind::Canceled => {
            info!(log, "Job canceled"; "job" => %job);
        },
    }
    if !acked {
        warn!(log, "No server ACK for the Job"; "job" => %job);
    }
    info!(log, "Polling for jobs");
}

/// The state machine's text, which can quote a server message, goes in a
/// capped field under one fixed `msg`.
fn log_message(log: &Logger, level: LogLevel, msg: &str) {
    let detail = bencher_logger::capped(msg);
    match level {
        LogLevel::Info => info!(log, "Channel"; "detail" => detail),
        LogLevel::Warn => warn!(log, "Channel"; "detail" => detail),
        LogLevel::Error => error!(log, "Channel"; "detail" => detail),
    }
}

const DEFAULT_MAX_DOWNLOAD_SIZE: u64 = 500 * 1024 * 1024;

struct CleanupGuard {
    path: std::path::PathBuf,
    armed: bool,
}

impl CleanupGuard {
    fn new(path: std::path::PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn defuse(&mut self) {
        self.armed = false;
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _remove = std::fs::remove_file(&self.path);
        }
    }
}

fn self_update(
    log: &Logger,
    version: &str,
    url: &Url,
    checksum: &bencher_valid::Sha256,
    max_download_size: Option<u64>,
) -> Result<(), SelfUpdateError> {
    #[cfg(not(unix))]
    {
        return Err(SelfUpdateError::UnsupportedPlatform);
    }

    #[cfg(unix)]
    {
        use sha2::Digest as _;
        use std::io::{BufWriter, Read as _, Write as _};
        use std::os::unix::fs::PermissionsExt as _;
        use std::os::unix::process::CommandExt as _;

        info!(log, "Updating";
            "version" => bencher_logger::capped(version),
            "url" => bencher_logger::capped(url),
        );

        let current_exe = std::env::current_exe().map_err(SelfUpdateError::CurrentExe)?;
        let new_path = current_exe.with_extension("new");
        let old_path = current_exe.with_extension("old");

        let response = ureq::get(url.as_str())
            .call()
            .map_err(SelfUpdateError::Http)?;

        let limit = max_download_size.unwrap_or(DEFAULT_MAX_DOWNLOAD_SIZE);
        let mut reader = response.into_body().into_reader();
        let mut file =
            BufWriter::new(std::fs::File::create(&new_path).map_err(SelfUpdateError::FileOp)?);
        let mut cleanup = CleanupGuard::new(new_path.clone());
        let mut hasher = sha2::Sha256::new();
        let mut downloaded: u64 = 0;
        let mut buf = [0u8; 8192];
        loop {
            let n = reader.read(&mut buf).map_err(SelfUpdateError::Download)?;
            if n == 0 {
                break;
            }
            downloaded += n as u64;
            if downloaded > limit {
                drop(file);
                return Err(SelfUpdateError::DownloadTooLarge { limit, downloaded });
            }
            let chunk = buf.get(..n).ok_or_else(|| {
                SelfUpdateError::Download(std::io::Error::other(
                    "read returned byte count exceeding buffer",
                ))
            })?;
            hasher.update(chunk);
            file.write_all(chunk).map_err(SelfUpdateError::FileOp)?;
        }
        file.flush().map_err(SelfUpdateError::FileOp)?;
        drop(file);

        let digest = hasher.finalize();
        let actual_hex = hex::encode(digest);
        let actual: bencher_valid::Sha256 =
            actual_hex.parse().map_err(SelfUpdateError::ChecksumParse)?;
        if actual != *checksum {
            return Err(SelfUpdateError::Checksum {
                expected: checksum.clone(),
                actual,
            });
        }
        info!(log, "Update checksum verified"; "checksum" => %checksum);

        std::fs::set_permissions(&new_path, std::fs::Permissions::from_mode(0o755))
            .map_err(SelfUpdateError::FileOp)?;

        cleanup.defuse();

        if old_path.exists() {
            let _remove_old = std::fs::remove_file(&old_path);
        }
        std::fs::rename(&current_exe, &old_path).map_err(|e| {
            let _remove_new = std::fs::remove_file(&new_path);
            SelfUpdateError::FileOp(e)
        })?;
        std::fs::rename(&new_path, &current_exe).map_err(|e| {
            let _restore_current = std::fs::rename(&old_path, &current_exe);
            SelfUpdateError::FileOp(e)
        })?;

        info!(log, "Update installed, restarting");

        let args: Vec<String> = std::env::args().skip(1).collect();
        let err = std::process::Command::new(&current_exe).args(&args).exec();
        let _restore_current = std::fs::rename(&old_path, &current_exe);
        Err(SelfUpdateError::Exec(err))
    }
}

/// Build the runner metadata sent with `Ready` messages, or `None` when
/// auto-update is disabled. The stable channel is sent as absent, with no
/// checksum, so the wire format matches pre-channel runners; only the canary
/// channel reports a checksum, since only it converges by content.
fn build_runner_metadata(
    no_auto_update: bool,
    update_channel: bencher_valid::UpdateChannel,
    checksum: Option<bencher_valid::Sha256>,
) -> Option<bencher_json::runner::JsonRunnerMetadata> {
    if no_auto_update {
        return None;
    }
    let (channel, checksum) = match update_channel {
        bencher_valid::UpdateChannel::Stable => (None, None),
        channel @ bencher_valid::UpdateChannel::Canary => (Some(channel), checksum),
    };
    bencher_valid::OperatingSystem::from_host()
        .ok()
        .zip(bencher_valid::Architecture::from_host().ok())
        .map(|(os, arch)| bencher_json::runner::JsonRunnerMetadata {
            os,
            arch,
            version: bencher_json::BENCHER_API_VERSION.to_owned(),
            channel,
            checksum,
        })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    // Kills a runner that calibrates its next shape once it is stopped or maintenance waits, one
    // that forgets the shapes it left, and one that logs the stop as a failure to calibrate.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_or_maintenance_leaves_the_shapes_not_yet_calibrated() {
        for (stops, drains, calibrated, warned) in [
            (true, false, 1, 0),
            (false, true, 1, 1),
            (false, false, 2, 2),
        ] {
            let messages = crate::log::Messages::default();
            let [stopped, maintenance] = [AtomicBool::new(false), AtomicBool::new(false)];
            let mut preparation = crate::jail::HostPreparation::new();
            let shapes = [shape(1), shape(2)];
            for shape in &shapes {
                preparation
                    .counting()
                    .note_uncalibrated(shape.clone(), Lack::Baseline);
            }
            let mut calls = Vec::new();

            let tried = calibrate_each(
                &messages.logger(),
                &mut preparation,
                || stopped.load(Ordering::SeqCst),
                || maintenance.load(Ordering::SeqCst),
                || true,
                |_preparation, shape| {
                    calls.push(shape.clone());
                    stopped.store(stops, Ordering::SeqCst);
                    maintenance.store(drains, Ordering::SeqCst);
                    Err(crate::firecracker::FirecrackerError::Cancelled.into())
                },
            );

            let case = format!("stops: {stops}, drains: {drains}");
            assert!(tried, "{case}");
            assert_eq!(calls, shapes[..calibrated], "{case}");
            assert_eq!(
                preparation.counting().next_uncalibrated(),
                shapes
                    .get(calibrated)
                    .map(|shape| (shape.clone(), Lack::Baseline)),
                "{case}"
            );
            assert_eq!(messages.count("Counters not calibrated"), warned, "{case}");
        }
    }

    // Kills a runner that boots empty VMs for the shapes of jobs that asked for no counters on a host
    // that cannot count, one that logs a word of it, and one that asks again for every probe.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_host_that_cannot_count_forgets_its_shapes_in_silence() {
        let messages = crate::log::Messages::default();
        let mut preparation = crate::jail::HostPreparation::new();
        for vcpus in [1, 2] {
            preparation
                .counting()
                .note_uncalibrated(shape(vcpus), Lack::Baseline);
        }

        let tried = calibrate_each(
            &messages.logger(),
            &mut preparation,
            || false,
            || false,
            || false,
            |_preparation, shape| panic!("an empty VM of {shape:?} boots"),
        );

        assert!(!tried);
        assert_eq!(preparation.counting().next_uncalibrated(), None);
        assert_eq!(messages.count("Calibrating the empty VM's counters"), 0);
        assert_eq!(messages.count("Counters not calibrated"), 0);
    }

    // Kills a runner that spends a shape's tries on a host that could not open its events, which
    // then takes no baseline once it can, one that gives back a try that booted empty VMs too, and
    // one that gives back the try of another shape or of another lack.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_shape_forgotten_by_a_host_that_cannot_count_keeps_its_try() {
        let count = Lack::Count {
            event: bencher_json::runner::CounterEvent::Branches,
            ring: bencher_json::runner::CounterRing::User,
        };
        let mut preparation = crate::jail::HostPreparation::new();

        // Each job's shape and what it lacks, whether the host can count, and whether it calibrates.
        for (job, (vcpus, lack, can_count, calibrated)) in [
            (1, Lack::Baseline, false, false),
            (1, Lack::Baseline, false, false),
            (1, Lack::Baseline, false, false),
            (1, Lack::Baseline, true, true),
            (1, Lack::Baseline, false, false),
            (1, Lack::Baseline, true, true),
            (1, Lack::Baseline, true, false),
            // Shape 2 is forgotten, which gives shape 1 no try.
            (2, Lack::Baseline, false, false),
            (1, Lack::Baseline, true, false),
            // The missing count is forgotten, which gives the missing baseline no try.
            (1, count, false, false),
            (1, Lack::Baseline, true, false),
            (1, count, true, true),
            (1, count, true, false),
        ]
        .into_iter()
        .enumerate()
        {
            preparation.counting().note_uncalibrated(shape(vcpus), lack);
            let tried = calibrate_each(
                &crate::log::discard(),
                &mut preparation,
                || false,
                || false,
                || can_count,
                |_preparation, _shape| Ok(()),
            );
            assert_eq!(tried, calibrated, "job {job}: {vcpus} vCPUs, {lack}");
        }
    }

    // Kills a runner that never looks for the maintenance marker, or looks in another directory,
    // before it calibrates.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_maintenance_marker_in_the_run_directory_leaves_the_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let run_dir = Utf8Path::from_path(dir.path()).unwrap();
        let mut preparation = crate::jail::HostPreparation::new();
        preparation
            .counting()
            .note_uncalibrated(own_kernel(), Lack::Baseline);
        let mut calibrate = || {
            calibrate_uncalibrated(
                &crate::log::discard(),
                run_dir,
                &job::tests::test_up_config(),
                &mut preparation,
                None,
                || true,
            )
        };

        let marker = run_dir.join(format!("{}.reboot", crate::maintenance::MARKER));
        std::fs::write(&marker, "").unwrap();
        assert!(!calibrate(), "the marker is there");
        std::fs::remove_file(&marker).unwrap();
        assert!(calibrate(), "the shape was left for later");
    }

    // Kills a runner that calibrates without a sign of life to the server.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_calibration_pings_the_server() {
        use keep_alive::tests::{Heard, with_server};

        let dir = tempfile::tempdir().unwrap();
        let mut preparation = crate::jail::HostPreparation::new();
        preparation
            .counting()
            .note_uncalibrated(own_kernel(), Lack::Baseline);
        with_server(|channel, heard| {
            assert!(calibrate_uncalibrated(
                &crate::log::discard(),
                Utf8Path::from_path(dir.path()).unwrap(),
                &job::tests::test_up_config(),
                &mut preparation,
                Some(channel),
                || true,
            ));
            assert_eq!(heard.recv(), Ok(Heard::Ping));
        });
    }

    // Kills a runner that is ready while the files of its last Job still go, which the next Job then
    // waits for in its own time, one that says nothing to the server meanwhile, and one whose stop
    // waits for them.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_runner_is_ready_once_the_last_jobs_files_are_gone() {
        use crate::leftovers::tests::leave_files;
        use keep_alive::tests::{Heard, with_server};

        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let config = probe_config(dir, false, None);
        with_server(|channel, heard| {
            let mut host = host();
            let (release, gone) = leave_files(host.preparation.leftovers());
            let mut probe = |stopped: bool| {
                probe_host(
                    &crate::log::discard(),
                    dir,
                    &config,
                    &mut host,
                    Some(channel),
                    || stopped,
                )
            };

            probe(true);
            assert!(!gone.load(Ordering::SeqCst), "a stop ends the wait");
            assert_eq!(heard.recv(), Ok(Heard::Ping));
            std::thread::scope(|scope| {
                let gone_when_probed = scope.spawn(|| {
                    assert_eq!(probe(false).reasons, []);
                    gone.load(Ordering::SeqCst)
                });
                let pinged = heard.recv();
                drop(release);
                assert_eq!(pinged, Ok(Heard::Ping));
                assert!(gone_when_probed.join().unwrap(), "ready beside the files");
            });
        });
    }

    // Kills a runner that ends its turn as its Job ends, or as it stops, while the Job's files still go,
    // so host maintenance runs beside that, and one that keeps its turn for as long as it cannot reach
    // the server, though the files are gone.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_job_lock_is_held_until_the_last_jobs_files_are_gone() {
        use crate::leftovers::tests::leave_files;

        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let config = probe_config(dir, false, None);
        let log = crate::log::discard();
        let is_held =
            || crate::job_lock::JobLock::take_at(&log, dir, crate::jail::current_euid()).is_err();
        let mut host = host();
        assert_eq!(
            probe_host(&log, dir, &config, &mut host, None, || false).reasons,
            []
        );
        let (release, _gone) = leave_files(host.preparation.leftovers());

        execute(Effect::ReleaseJobLock, &mut host, || false);
        assert!(is_held(), "released beside the files");
        probe_host(&log, dir, &config, &mut host, None, || true);
        assert!(is_held(), "a stop of the runner released it beside them");

        drop(release);
        assert!(host.preparation.leftovers().settle(|| false));
        execute(Effect::Connect, &mut host, || false);
        // Another test's child has a copy of the lock until its exec.
        let started = Instant::now();
        while is_held() {
            assert!(started.elapsed() < Duration::from_secs(30), "kept for good");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // Kills a runner that is ready by a probe from before its wait for the last Job's files, which
    // misses maintenance that is due since.
    #[cfg(target_os = "linux")]
    #[test]
    fn maintenance_that_is_due_during_the_wait_for_files_is_in_the_answer() {
        use crate::leftovers::tests::leave_files;

        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let config = probe_config(dir, false, None);
        let mut host = host();
        let (release, _gone) = leave_files(host.preparation.leftovers());

        let probed = std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                std::fs::write(dir.join(crate::maintenance::MARKER), "").unwrap();
                drop(release);
            });
            probe_host(
                &crate::log::discard(),
                dir,
                &config,
                &mut host,
                None,
                || false,
            )
        });

        assert_eq!(
            probed.reasons,
            [PauseReason::Maintenance {
                marker: true,
                lock: false
            }]
        );
    }

    // Kills a runner that is ready while the files of a calibration that was cut still go, and one that
    // probes again once it is stopped as it waits for them, or for those of its last Job. The marker is
    // there only for a second probe.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_files_of_a_cut_calibration_are_waited_for_unless_the_runner_stops() {
        use std::cell::RefCell;

        use crate::leftovers::tests::leave_files;

        for (is_stopped, is_probed_again) in [(false, true), (true, false)] {
            let dir = tempfile::tempdir().unwrap();
            let dir = Utf8Path::from_path(dir.path()).unwrap();
            let config = probe_config(dir, false, None);
            let mut host = host();
            let release = RefCell::new(None);
            let gone = RefCell::new(Arc::new(AtomicBool::new(false)));
            // Only a wait for files asks, and the first look of a runner that goes on lets them go.
            let stopped = || {
                if is_stopped {
                    release.borrow().is_some()
                } else {
                    release.take();
                    false
                }
            };
            let probe = |host: &mut Host| {
                let log = crate::log::discard();
                probe_host_then(&log, dir, &config, host, None, stopped, |preparation| {
                    let (sender, files_gone) = leave_files(preparation.leftovers());
                    release.replace(Some(sender));
                    gone.replace(files_gone);
                    std::fs::write(dir.join(crate::maintenance::MARKER), "").unwrap();
                    true
                })
            };

            let first = probe(&mut host);
            let again = is_stopped.then(|| probe(&mut host));

            assert_eq!(gone.borrow().load(Ordering::SeqCst), is_probed_again);
            assert_eq!(!first.reasons.is_empty(), is_probed_again);
            assert!(again.is_none_or(|again| again.reasons.is_empty()));
        }
    }

    // Kills a runner that ends its turn as it exits and only then waits for its last Job's files, so
    // host maintenance runs beside that.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_exit_holds_the_job_lock_until_the_last_jobs_files_are_gone() {
        use crate::leftovers::tests::leave_files;

        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let config = probe_config(dir, false, None);
        let log = crate::log::discard();
        let is_held =
            || crate::job_lock::JobLock::take_at(&log, dir, crate::jail::current_euid()).is_err();
        let mut host = host();
        assert_eq!(
            probe_host(&log, dir, &config, &mut host, None, || false).reasons,
            []
        );
        let (release, gone) = leave_files(host.preparation.leftovers());

        std::thread::scope(|scope| {
            let exit = scope.spawn(move || drop(host));
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(10));
                assert!(is_held(), "released beside the files");
            }
            assert!(!exit.is_finished());
            drop(release);
        });

        assert!(gone.load(Ordering::SeqCst));
    }

    // Kills an update that replaces the runner while the files of its last Job still go, which then
    // stay for good, and one that a stop of the runner has to wait for.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_update_waits_until_the_last_jobs_files_are_gone() {
        use crate::leftovers::tests::leave_files;

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", server.local_addr().unwrap())).unwrap();
        let mut host = host();
        let (release, gone) = leave_files(host.preparation.leftovers());
        let mut update = |stopped: bool| {
            let update = Effect::SelfUpdate {
                version: "0.0.0".to_owned(),
                url: url.clone(),
                checksum: bencher_valid::Sha256::compute(b""),
            };
            let result = execute(update, &mut host, || stopped);
            assert!(matches!(
                result,
                EffectResult::Input(Input::SelfUpdateFailed)
            ));
        };

        update(true);
        assert!(!gone.load(Ordering::SeqCst), "a stop ends the wait");
        std::thread::scope(|scope| {
            // Closes the connection of the download, which fails the update.
            let was_gone = scope.spawn(|| {
                drop(server.accept().unwrap());
                gone.load(Ordering::SeqCst)
            });
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(release);
            });
            update(false);
            assert!(was_gone.join().unwrap(), "updated beside the files");
        });
    }

    /// A shape with a kernel of its own, which is taken off the list and boots no VM.
    #[cfg(target_os = "linux")]
    fn own_kernel() -> VmShape {
        VmShape {
            kernel: Some(bencher_json::Sha256::compute(b"kernel")),
            ..shape(1)
        }
    }

    #[cfg(target_os = "linux")]
    fn shape(vcpus: u32) -> VmShape {
        VmShape::of(&crate::Config::new("").with_vcpus(vcpus.try_into().unwrap())).unwrap()
    }

    // Kills a runner that calibrates while a probe says to wait, one that answers with the probe
    // from before its empty VMs, which misses maintenance that began behind it, and one that
    // probes again though nothing was calibrated.
    #[test]
    fn work_waits_for_a_clear_probe_and_is_followed_by_another() {
        let maintenance = PauseReason::Maintenance {
            marker: true,
            lock: false,
        };
        // Each probe's reasons, how many passes try a shape, and the steps that follow.
        for (reasons, tries, steps, answer) in [
            (
                vec![vec![maintenance.clone()]],
                1,
                "p",
                vec![maintenance.clone()],
            ),
            (vec![Vec::new()], 0, "pc", Vec::new()),
            (
                vec![Vec::new(), vec![maintenance.clone()]],
                1,
                "pcp",
                vec![maintenance],
            ),
            (vec![Vec::new(), Vec::new()], 1, "pcpc", Vec::new()),
        ] {
            let taken = std::cell::RefCell::new(String::new());
            let mut reasons = reasons.into_iter();
            let mut left = tries;

            let probed = probe_then_work(
                || {
                    taken.borrow_mut().push('p');
                    Probe {
                        reasons: reasons.next().unwrap(),
                        health: None,
                        now: bencher_json::DateTime::now(),
                    }
                },
                || {
                    taken.borrow_mut().push('c');
                    left -= 1;
                    left >= 0
                },
            );

            assert_eq!(taken.into_inner(), steps);
            assert_eq!(probed.reasons, answer, "{steps}");
        }
    }

    // Kills a runner that starts on a cache of another runner's baselines and notes none of its
    // shapes, whose first executions then report no counters.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_start_notes_each_shape_another_runner_calibrated() {
        use crate::counter::baseline::CacheKey;
        use crate::counter::tests::{digested, empty_vm};

        let dir = tempfile::tempdir().unwrap();
        let config = UpConfig {
            state_dir: camino::Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap(),
            ..job::tests::test_up_config()
        };
        let log = crate::log::discard();
        let mut preparation = crate::jail::HostPreparation::new();
        let host = digested(preparation.counting());
        let mut other = host.clone();
        other.runner = bencher_json::Sha256::compute(b"another runner");
        let store = BaselineStore::new(&config.state_dir);
        for (host, vcpus) in [(other, 1), (host, 2)] {
            let key = CacheKey {
                host,
                shape: shape(vcpus),
            };
            store.calibrate(&log, key, || Ok(empty_vm())).unwrap();
        }

        note_stale_shapes(&log, &config, &mut preparation);

        assert_eq!(
            preparation.counting().next_uncalibrated(),
            Some((shape(1), Lack::Baseline))
        );
        assert_eq!(preparation.counting().next_uncalibrated(), None);
    }

    #[test]
    fn metadata_none_when_no_auto_update() {
        assert!(build_runner_metadata(true, bencher_valid::UpdateChannel::Canary, None).is_none());
    }

    #[test]
    fn only_a_runner_with_auto_update_updates_itself() {
        // Kills a `--no-auto-update` that the state machine does not see, as
        // when the runner tells the server its version all the same.
        for no_auto_update in [false, true] {
            let metadata =
                build_runner_metadata(no_auto_update, bencher_valid::UpdateChannel::Stable, None);
            let mut sm = ChannelStateMachine::new(30, metadata);
            sm.step(Input::Connected);
            sm.step(Input::Probed(Probe {
                reasons: Vec::new(),
                health: None,
                now: bencher_json::DateTime::now(),
            }));
            let effects = sm.step(Input::Message(ServerMessage::Update {
                version: "99.0.0".to_owned(),
                url: Url::parse("https://example.com/runner").unwrap(),
                checksum: "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3"
                    .parse()
                    .unwrap(),
            }));
            assert_eq!(
                effects
                    .iter()
                    .any(|e| matches!(e, Effect::SelfUpdate { .. })),
                !no_auto_update,
                "{effects:?}"
            );
        }
    }

    #[test]
    fn metadata_stable_channel_is_absent() {
        let metadata =
            build_runner_metadata(false, bencher_valid::UpdateChannel::Stable, None).unwrap();
        assert!(metadata.channel.is_none());
        assert!(metadata.checksum.is_none());
        assert_eq!(metadata.version, bencher_json::BENCHER_API_VERSION);
    }

    #[test]
    fn metadata_stable_channel_drops_checksum() {
        // Stable runners must stay checksum-free on the wire, even if a
        // checksum was computed.
        let checksum: bencher_valid::Sha256 =
            "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3"
                .parse()
                .unwrap();
        let metadata =
            build_runner_metadata(false, bencher_valid::UpdateChannel::Stable, Some(checksum))
                .unwrap();
        assert!(metadata.channel.is_none());
        assert!(metadata.checksum.is_none());
    }

    #[test]
    fn metadata_canary_channel_with_checksum() {
        let checksum: bencher_valid::Sha256 =
            "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3"
                .parse()
                .unwrap();
        let metadata = build_runner_metadata(
            false,
            bencher_valid::UpdateChannel::Canary,
            Some(checksum.clone()),
        )
        .unwrap();
        assert_eq!(metadata.channel, Some(bencher_valid::UpdateChannel::Canary));
        assert_eq!(metadata.checksum, Some(checksum));
    }

    #[test]
    fn no_raid_pause_takes_jobs_through_a_sync() {
        // Kills a probe that pauses for a sync despite `--no-raid-pause`, or
        // never pauses for one.
        let (dir, sysfs) = md::tests::sysfs(&[("md0", "check", "1 / 2", "100")]);
        let run_dir = sysfs.join("run");
        let probe = |raid_pause| {
            probe(
                &crate::log::discard(),
                &sysfs,
                &run_dir,
                &probe_config(&sysfs, raid_pause, None),
                &mut Turn::default(),
                &mut Health::default(),
            )
        };
        assert_eq!(probe(true).reasons.len(), 1);
        assert_eq!(probe(false).reasons, []);
        drop(dir);
    }

    #[cfg(unix)]
    #[test]
    fn only_a_clear_probe_evicts_the_blob_store() {
        // Kills evicting through a pause, evicting while host maintenance may
        // hold the host, evicting past the cap, and a clear probe that keeps a
        // store the runner has no cap for.
        use std::os::unix::fs::DirBuilderExt as _;

        let (_dir, sysfs) = md::tests::sysfs(&[("md0", "check", "1 / 2", "100")]);
        let run_dir = sysfs.join("run");
        let blob = sysfs.join("state/blobs/sha256/aa");
        // Private at every level, as the runner keeps its store.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(blob.parent().unwrap())
            .unwrap();
        std::fs::write(&blob, b"blob").unwrap();
        let probe = |raid_pause, cap| {
            probe(
                &crate::log::discard(),
                &sysfs,
                &run_dir,
                &probe_config(&sysfs, raid_pause, NonZeroU64::new(cap)),
                &mut Turn::default(),
                &mut Health::default(),
            )
        };

        assert_eq!(probe(true, 0).reasons.len(), 1);
        assert!(blob.exists(), "a paused probe evicted");
        #[cfg(target_os = "linux")]
        {
            std::fs::create_dir_all(&run_dir).unwrap();
            std::fs::write(run_dir.join("maintenance"), b"").unwrap();
            assert_eq!(probe(false, 0).reasons.len(), 1);
            assert!(blob.exists(), "a probe evicted while maintenance was due");
            std::fs::remove_file(run_dir.join("maintenance")).unwrap();
        }
        assert_eq!(probe(false, 4).reasons, []);
        assert!(blob.exists(), "a clear probe evicted down past its cap");
        assert_eq!(probe(false, 0).reasons, []);
        assert!(!blob.exists(), "a clear probe with no cap kept the store");
    }

    #[cfg(unix)]
    #[test]
    fn eviction_leaves_a_store_it_cannot_prove_the_runners() {
        // Kills a pass without the state root's guard, one that takes a store
        // in a root anybody could have written before the runner took it, and
        // one that follows a link where the store or an algorithm directory
        // belongs, each of which deletes files the runner never wrote.
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _, symlink};

        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let open = root.join("open");
        let planted = open.join("blobs/sha256");
        std::fs::create_dir_all(&planted).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o1777)).unwrap();
        let linked = root.join("linked");
        std::fs::create_dir(&linked).unwrap();
        std::fs::set_permissions(&linked, std::fs::Permissions::from_mode(0o700)).unwrap();
        let victim = root.join("victim/sha256");
        // Link targets are private, so only the links themselves can refuse them.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&victim)
            .unwrap();
        symlink(root.join("victim"), linked.join("blobs")).unwrap();
        let walled = root.join("walled");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(walled.join("blobs"))
            .unwrap();
        let algorithm_victim = root.join("algorithm-victim");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&algorithm_victim)
            .unwrap();
        symlink(&algorithm_victim, walled.join("blobs/sha256")).unwrap();
        let files: Vec<_> = [&planted, &victim, &algorithm_victim]
            .into_iter()
            .flat_map(|dir| [dir.join("aa"), dir.join("some_config")])
            .collect();
        for file in &files {
            std::fs::write(file, b"theirs").unwrap();
        }

        for state_dir in [&open, &linked, &walled] {
            let result = evict_blobs(state_dir, 0);
            assert!(result.is_err(), "{state_dir}: {result:?}");
        }

        for file in &files {
            assert!(file.exists(), "{file} was deleted");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_runner_with_no_cap_is_silent_about_a_store_it_cannot_reach() {
        // Kills warning at every clear probe, about once a minute, of a store a
        // runner with no cap never kept, in a state directory only root may
        // enter. Root enters any directory, so only an unprivileged run tells.
        use std::os::unix::fs::PermissionsExt as _;

        let (_dir, sysfs) = md::tests::sysfs(&[]);
        let shut = sysfs.join("shut");
        std::fs::create_dir(&shut).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        let messages = crate::log::Messages::default();
        let config = UpConfig {
            state_dir: shut.join("state"),
            ..probe_config(&sysfs, false, None)
        };

        let clear = probe(
            &messages.logger(),
            &sysfs,
            &sysfs.join("run"),
            &config,
            &mut Turn::default(),
            &mut Health::default(),
        );

        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(clear.reasons, []);
        assert!(!messages.contains("Blob store not evicted"));
    }

    #[test]
    fn every_probe_reports_md_health() {
        // Kills a probe that sends no health, or reads none with the RAID
        // pause off.
        let (_dir, sysfs) = md::tests::sysfs(&[("md0", "idle", "none", "none")]);
        std::fs::write(sysfs.join("block/md0/md/degraded"), "1\n").unwrap();
        let probe = probe(
            &crate::log::discard(),
            &sysfs,
            &sysfs.join("run"),
            &probe_config(&sysfs, false, None),
            &mut Turn::default(),
            &mut Health::default(),
        );
        assert_eq!(
            probe.health.map(|health| health.state),
            Some(bencher_json::runner::HealthState::Failing)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_job_lock_is_kept_only_by_a_clear_probe() {
        // Kills a runner that keeps the job lock through a pause, which holds
        // maintenance off while no Job runs, and one that drops it when clear.
        let (_dir, sysfs) = md::tests::sysfs(&[("md0", "check", "1 / 2", "100")]);
        let run_dir = sysfs.join("run");
        let log = crate::log::discard();
        let mut turn = Turn::default();
        let mut health = Health::default();

        let paused = probe(
            &log,
            &sysfs,
            &run_dir,
            &probe_config(&sysfs, true, None),
            &mut turn,
            &mut health,
        );
        assert_eq!(paused.reasons.len(), 1, "{:?}", paused.reasons);
        assert!(turn.lock.is_none());

        let clear_config = probe_config(&sysfs, false, None);
        let clear = probe(
            &log,
            &sysfs,
            &run_dir,
            &clear_config,
            &mut turn,
            &mut health,
        );
        assert_eq!(clear.reasons, []);
        assert!(turn.lock.is_some());

        std::fs::write(run_dir.join("maintenance"), b"").unwrap();
        let maintenance = probe(
            &log,
            &sysfs,
            &run_dir,
            &clear_config,
            &mut turn,
            &mut health,
        );
        assert_eq!(
            maintenance.reasons,
            [PauseReason::Maintenance {
                marker: true,
                lock: false,
            }]
        );
        assert!(turn.lock.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_driver_releases_the_job_lock_when_told() {
        // Kills a driver that ignores `ReleaseJobLock`, so a runner that loses
        // its server mid-poll holds maintenance off until a connect succeeds.
        let (_dir, sysfs) = md::tests::sysfs(&[]);
        let run_dir = sysfs.join("run");
        let mut host = host();
        let clear = probe(
            &crate::log::discard(),
            &sysfs,
            &run_dir,
            &probe_config(&sysfs, false, None),
            &mut host.turn,
            &mut host.health,
        );
        assert_eq!(clear.reasons, []);
        assert!(host.turn.lock.is_some());

        execute(Effect::ReleaseJobLock, &mut host, || false);
        // A child another test forks keeps a copy of the lock until its exec.
        let lock = std::fs::File::open(run_dir.join(crate::maintenance::JOB_LOCK)).unwrap();
        let started = Instant::now();
        while lock.try_lock().is_err() {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the driver kept the job lock"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_paused_reconnect_holds_off_for_the_whole_hold() {
        // Kills a hold that does not sleep, which reconnects a paused runner
        // every few seconds.
        let hold = Duration::from_millis(300);
        let started = Instant::now();
        execute(Effect::HoldOff(hold), &mut host(), || false);
        assert!(started.elapsed() >= hold, "{:?}", started.elapsed());
    }

    #[test]
    fn a_stop_ends_a_hold_within_one_slice() {
        // Kills a hold that a stop cannot end, which keeps a stopped runner up
        // for a whole poll.
        let asked = std::cell::Cell::new(false);
        let started = Instant::now();
        execute(
            Effect::HoldOff(Duration::from_secs(10)),
            &mut host(),
            || asked.replace(true),
        );
        let elapsed = started.elapsed();
        assert!(
            (Duration::from_secs(1)..Duration::from_secs(3)).contains(&elapsed),
            "{elapsed:?}"
        );
    }

    /// Runs one effect as the driver does, with no channel.
    fn execute(effect: Effect, host: &mut Host, stopped: impl Fn() -> bool) -> EffectResult {
        execute_on(None, effect, host, stopped)
    }

    /// Runs one effect as the driver does, on this channel.
    pub(super) fn execute_on(
        channel: Option<JobChannel>,
        effect: Effect,
        host: &mut Host,
        stopped: impl Fn() -> bool,
    ) -> EffectResult {
        execute_effect(
            &crate::log::discard(),
            effect,
            &job::tests::test_up_config(),
            &Url::parse("ws://localhost/").unwrap(),
            "",
            &mut channel.map(|channel| Arc::new(Mutex::new(channel))),
            host,
            stopped,
        )
    }

    fn host() -> Host {
        Host::default()
    }

    /// A state directory in the fixture, never the host's, since a clear probe
    /// evicts the store in it.
    fn probe_config(
        sysfs: &Utf8Path,
        raid_pause: bool,
        image_cache_size: Option<NonZeroU64>,
    ) -> UpConfig {
        UpConfig {
            raid_pause,
            image_cache_size,
            state_dir: sysfs.join("state"),
            ..job::tests::test_up_config()
        }
    }

    // --- drive ---

    #[test]
    fn a_stop_during_a_job_still_sends_its_result() {
        // Prevents the stop replacing the Job's result with an exit, which
        // leaves the server to find out only when the Job's heartbeat times out.
        let stop = AtomicBool::new(false);
        let mut sm = ChannelStateMachine::new(30, None);
        let mut job = Some(state_machine::test_claimed_job());
        let job_uuid = state_machine::test_claimed_job().uuid;
        let mut sent = Vec::new();
        let mut steps = 0;
        let checks = std::cell::Cell::new(0);

        let stopped = || {
            // Bounded too, so a driver that loops without running an effect fails here.
            checks.set(checks.get() + 1);
            assert!(
                checks.get() < 100,
                "the driver never exited, checking for a stop"
            );
            stop.load(Ordering::SeqCst)
        };
        let result = drive(&crate::log::discard(), &mut sm, stopped, |effect| {
            steps += 1;
            assert!(steps < 100, "the driver never exited, sent: {sent:?}");
            match effect {
                Effect::Connect => EffectResult::Input(Input::Connected),
                Effect::WaitForJob(_) => EffectResult::Input(Input::Message(
                    job.take().map_or(ServerMessage::NoJob, ServerMessage::Job),
                )),
                Effect::ExecuteJob(_) => {
                    // The runner is stopped mid-Job, which ends the Job.
                    stop.store(true, Ordering::SeqCst);
                    EffectResult::Input(Input::JobFinished(
                        state_machine::JobFinishResult::Failed {
                            error: "the runner stopped".to_owned(),
                            results: Vec::new(),
                            error_code: None,
                        },
                    ))
                },
                Effect::Send(msg) => {
                    sent.push(msg);
                    EffectResult::Continue
                },
                Effect::Receive(_) => EffectResult::Input(Input::Message(ServerMessage::Ack {
                    job: Some(job_uuid),
                })),
                Effect::Probe => EffectResult::Input(Input::Probed(Probe {
                    reasons: Vec::new(),
                    health: None,
                    now: bencher_json::DateTime::now(),
                })),
                Effect::Exit => EffectResult::Exit,
                Effect::SleepBeforeReconnect(_)
                | Effect::Close
                | Effect::ReportOutcome(_)
                | Effect::Log(..)
                | Effect::SelfUpdate { .. }
                | Effect::PauseBegan(_)
                | Effect::PauseEnded
                | Effect::HoldOff(_)
                | Effect::ReleaseJobLock => EffectResult::Continue,
            }
        });

        assert!(matches!(result, Err(UpError::Shutdown)), "{result:?}");
        assert!(
            matches!(sent.last(), Some(RunnerMessage::Failed { error, .. }) if error == "the runner stopped"),
            "the Job's result is the last message sent: {sent:?}"
        );
    }
}
