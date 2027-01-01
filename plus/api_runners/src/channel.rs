//! Persistent WebSocket channel for runner job lifecycle.
//!
//! Single WebSocket connection that handles job assignment, execution status,
//! and stays open between jobs.

use std::time::Duration;

use bencher_billing::{Biller, CustomerId, MeteredPlanBilling};
use bencher_endpoint::Unquoted;
#[cfg(feature = "otel")]
use bencher_json::runner::PauseReason;
use bencher_json::{
    ArtifactPath, DEFAULT_POLL_TIMEOUT, Iteration, JobStatus, JobUuid, JsonClaimedArtifacts,
    JsonClaimedJob, JsonFailedArtifact, JsonSpec, MeteredPlanId, Priority, ReportUuid,
    RunnerResourceId, Timeout,
    runner::{
        CloseReason, JobErrorCode, JsonIterationOutput, JsonJobOutput, JsonPaused,
        MAX_PAUSE_REASONS, RunnerMessage, ServerMessage,
    },
};
use bencher_oci_storage::OciStorageError;
use bencher_schema::{
    auth_conn,
    context::{ApiContext, CancellationToken, DbConnection, RunnerChannel, immediate_transaction},
    error::{resource_conflict_err, resource_not_found_err},
    model::{
        organization::{
            OrganizationId,
            runner_minute::InsertRunnerMinutes,
            usage_alert::{UsageAlertError, check_usage},
        },
        project::{artifact, report::results::ParseRecord},
        runner::{
            Canceled, ExecutionStatus, InsertJobExecution, JobExecutionId, JobExecutions, JobId,
            JobStep, JobTimeout, QueryJob, QueryJobExecution, QueryRunner, QueryRunnerStatus,
            RunnerId, RunnerReport, StatusChange, UpdateJob, UpdateJobExecution, cancel_execution,
            cancel_execution_now, end_job_failed, execution_runs, finish_failed_job,
            job_execution::{OutputSize, is_in_progress, stored_output_bytes, timeout_limit},
            job_outcome::{OutputTooLarge, max_output_bytes},
            job_profile::{MAX_ARTIFACT_ERROR_LEN, profile_output},
            return_execution, settle_job, start_unanswered, sync_job_status, unanswered_executions,
            unfinished_jobs,
        },
        spec::QuerySpec,
    },
    schema, write_conn, write_transaction,
};
use bencher_token::OciAction;
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, NullableExpressionMethods as _,
    OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, dsl::exists, dsl::not,
};
use dropshot::{
    HttpError, Path, RequestContext, WebsocketChannelResult, WebsocketConnection, channel,
};
use futures::{FutureExt as _, SinkExt as _, StreamExt as _};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::time::error::Elapsed;
use tokio_tungstenite::tungstenite::{
    Message,
    error::CapacityError,
    protocol::{CloseFrame, Role, WebSocketConfig, frame::coding::CloseCode},
};

use crate::runner_key::RunnerAuth;

// --- WebSocket message handlers ---

/// Errors from WebSocket channel operations during runner job execution.
#[derive(Debug, thiserror::Error)]
enum ChannelError {
    #[error("{0}")]
    Http(#[from] HttpError),

    #[error("{0}")]
    Diesel(#[from] diesel::result::Error),

    #[error("{0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),

    #[error("{0}")]
    Json(#[from] serde_json::Error),

    #[error("{}", .0.cause())]
    Billing(bencher_billing::BillingError),

    #[error("The read of the subscription took longer than {SUBSCRIPTION_READ_TIMEOUT:?}")]
    SubscriptionReadTimeout(Elapsed),

    #[error("{0}")]
    UsageAlert(#[from] UsageAlertError),

    #[error("{0}")]
    Storage(#[from] OciStorageError),

    #[error("Failed to parse runner download URL: {0}")]
    UpdateUrl(url::ParseError),

    #[error("Failed to fetch runner checksum: {0}")]
    UpdateHttp(reqwest::Error),

    #[error("Checksum fetch returned non-success status: {0}")]
    UpdateHttpStatus(reqwest::StatusCode),

    #[error("Checksum response too large: {0} bytes")]
    UpdateChecksumTooLarge(usize),

    #[error("Checksum response is not valid UTF-8: {0}")]
    UpdateChecksumUtf8(std::str::Utf8Error),

    #[error("Empty checksum response")]
    UpdateEmptyChecksum,

    #[error("Invalid runner checksum: {0}")]
    UpdateChecksum(bencher_json::ValidError),

    /// The runner's key changed, or the runner was archived, since its channel opened.
    #[error("Runner key no longer valid")]
    Revoked,
}

/// Handle a heartbeat timeout by reading the execution and its job and deciding the right status.
///
/// If the job or this execution is overrun, as [`JobExecutions::is_overrun`] says, the job is
/// marked `Canceled` (ran too long). An execution that takes the job's profile is marked `Canceled`
/// alone, also once its runner is lost. Otherwise the execution is marked `Unknown` (lost contact
/// with runner).
/// Returns the [`CloseReason`] for the WebSocket close frame.
async fn handle_timeout(
    log: &slog::Logger,
    context: &ApiContext,
    execution_uuid: JobUuid,
) -> Result<CloseReason, ChannelError> {
    let grace_period = context.job_timeout_grace_period;
    let (job_id, canceled) = {
        let conn = write_conn!(context);
        let now = context.clock.now();
        let Some(execution) = QueryJobExecution::from_uuid(conn, execution_uuid)? else {
            slog::info!(log, "Heartbeat timeout: execution went back to the queue, or its job was deleted"; "execution" => %execution_uuid);
            return Ok(CloseReason::HeartbeatTimeout);
        };
        let execution_id = execution.id;
        let job_executions = JobExecutions::get(conn, execution.job_id)?;
        let job_id = execution.job_id;

        if !execution.status.is_in_flight() || !is_in_progress(job_executions.job.status) {
            slog::info!(log, "Heartbeat timeout: execution already in terminal state"; "execution_id" => ?execution_id, "job_id" => ?job_id);
            return Ok(CloseReason::HeartbeatTimeout);
        }

        if !job_executions.is_overdue(&execution, now, grace_period) {
            slog::warn!(log, "Marking execution"; "execution_id" => ?execution_id, "job_id" => ?job_id, "status" => ?ExecutionStatus::Unknown, "reason" => ?CloseReason::HeartbeatTimeout);
            let updated = UpdateJobExecution::set_status(ExecutionStatus::Unknown)
                .execute_if_any_status(
                    conn,
                    execution_id,
                    &[ExecutionStatus::Sent, ExecutionStatus::Running],
                )?;
            if updated > 0 {
                sync_job_status(conn, job_id, now)?;
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
                    bencher_otel::JobStatusKind::Unknown,
                ));
            } else {
                slog::info!(log, "Timeout: execution already changed state"; "execution_id" => ?execution_id);
            }
            return Ok(CloseReason::HeartbeatTimeout);
        }

        slog::warn!(log, "Marking execution"; "execution_id" => ?execution_id, "job_id" => ?job_id, "status" => ?ExecutionStatus::Canceled, "reason" => ?CloseReason::JobTimeoutExceeded);
        let error_code = job_executions.silent_error_code(&execution);
        let canceled = immediate_transaction(conn, |conn| {
            cancel_execution(conn, execution_id, error_code, now)
        })?;
        (job_id, canceled)
    };
    finish_canceled(log, context, job_id, canceled).await?;
    Ok(CloseReason::JobTimeoutExceeded)
}

/// Once the lock that [`cancel_execution`] held is released, fire the callback of the job it ended,
/// or settle the job that goes on without its profile. Returns whether the job ended with it.
async fn finish_canceled(
    log: &slog::Logger,
    context: &ApiContext,
    job_id: JobId,
    canceled: Canceled,
) -> Result<bool, ChannelError> {
    match canceled {
        Canceled::Nothing => {
            slog::info!(log, "Job already changed state"; "job_id" => ?job_id);
            Ok(false)
        },
        Canceled::Job => {
            context.callbacks.fire(log, job_id);
            Ok(true)
        },
        Canceled::Profile => {
            settle_job(log, context, job_id).await?;
            Ok(false)
        },
    }
}

/// Handle a message from the runner and return the appropriate response
/// along with an optional [`CloseReason`] for terminal messages.
async fn handle_runner_message(
    log: &slog::Logger,
    context: &ApiContext,
    execution: &QueryJobExecution,
    msg: RunnerMessage,
    billing_state: &mut BillingState,
) -> Result<(ServerMessage, Option<CloseReason>), ChannelError> {
    let ack = ServerMessage::Ack {
        job: Some(execution.uuid),
    };
    let (result, close_reason) = match msg {
        RunnerMessage::Ready(_) | RunnerMessage::Paused(_) => {
            slog::warn!(log, "Unexpected Ready or Paused message during job execution"; "job_id" => ?execution.job_id);
            // Ack is the only safe response: Cancel would terminate the job.
            // The heartbeat timer is NOT reset for Ready or Paused (handled by caller).
            return Ok((ack, None));
        },
        RunnerMessage::Running => {
            slog::info!(log, "Job running"; "job_id" => ?execution.job_id, "execution_id" => ?execution.id);
            if let Some(cancel) = handle_running(log, context, execution.uuid).await? {
                return Ok((cancel, Some(CloseReason::JobCanceled)));
            }
            return Ok((ack, None));
        },
        RunnerMessage::Heartbeat => {
            slog::debug!(log, "Job heartbeat"; "job_id" => ?execution.job_id, "execution_id" => ?execution.id);
            if let Some(cancel) =
                handle_heartbeat(log, context, execution.uuid, billing_state).await?
            {
                return Ok((cancel, Some(CloseReason::JobCanceled)));
            }
            return Ok((ack, None));
        },
        RunnerMessage::Completed { job, results } => {
            warn_if_mismatched(log, "Completed", execution, job);
            slog::info!(log, "Execution completed"; "job_id" => ?execution.job_id, "execution_id" => ?execution.id, "iterations" => results.len());
            (RunResult::Completed(results), CloseReason::JobCompleted)
        },
        RunnerMessage::Failed {
            job,
            results,
            error,
            error_code,
        } => {
            warn_if_mismatched(log, "Failed", execution, job);
            slog::warn!(log, "Execution failed"; "job_id" => ?execution.job_id, "execution_id" => ?execution.id, "error" => &error);
            let result = RunResult::Failed {
                results,
                error,
                error_code,
            };
            (result, CloseReason::JobFailed)
        },
        RunnerMessage::Canceled { job } => {
            warn_if_mismatched(log, "Canceled", execution, job);
            slog::info!(log, "Job cancellation acknowledged"; "job_id" => ?execution.job_id, "execution_id" => ?execution.id);
            (RunResult::Canceled, CloseReason::JobCanceledByRunner)
        },
    };
    handle_result(log, context, execution, result).await?;
    bill_final_minutes(log, context, execution, billing_state).await;
    Ok((ack, Some(close_reason)))
}

/// A runner names the execution it reports on, which on its own channel is always the one it
/// was sent there.
fn warn_if_mismatched(
    log: &slog::Logger,
    message: &str,
    execution: &QueryJobExecution,
    named: JobUuid,
) {
    if named != execution.uuid {
        slog::warn!(log, "Message execution UUID mismatch"; "message" => message, "expected" => %execution.uuid, "got" => %named);
    }
}

/// Handle a Running message: transition the execution from Sent to Running, and its job from
/// Claimed to Running on its first execution, or update the heartbeat if the execution is already
/// Running (reconnection case). An execution whose job already has its outcome gets `Cancel`, and so
/// does one that went back to the queue, which another runner may have by now, and one whose job was
/// deleted.
///
/// Uses conditional UPDATEs with status filters to avoid TOCTOU races.
async fn handle_running(
    log: &slog::Logger,
    context: &ApiContext,
    execution_uuid: JobUuid,
) -> Result<Option<ServerMessage>, ChannelError> {
    let now = context.clock.now();
    let conn = write_conn!(context);
    let Some(execution) = QueryJobExecution::from_uuid(conn, execution_uuid)? else {
        slog::warn!(log, "Running for an execution that went back to the queue, or whose job was deleted"; "execution" => %execution_uuid);
        return Ok(Some(ServerMessage::Cancel));
    };
    let execution_id = execution.id;
    let job = QueryJob::get(conn, execution.job_id)?;

    if execution.status == ExecutionStatus::Canceled || job.status.has_run() {
        slog::info!(log, "Job has its outcome before the Running transition"; "job_id" => ?job.id, "status" => ?job.status);
        return Ok(Some(ServerMessage::Cancel));
    }

    match execution.status {
        ExecutionStatus::Running => {
            UpdateJobExecution::heartbeat(now).execute_if_any_status(
                conn,
                execution_id,
                &[ExecutionStatus::Running],
            )?;
            UpdateJob::heartbeat(now).execute_if_status(conn, job.id, JobStatus::Running)?;
            slog::info!(log, "Runner reconnected to running job"; "job_id" => ?job.id);
        },
        ExecutionStatus::Sent => {
            UpdateJobExecution::start(now).execute_if_any_status(
                conn,
                execution_id,
                &[ExecutionStatus::Sent],
            )?;
            // The job starts with its first execution.
            let started =
                UpdateJob::start(now).execute_if_status(conn, job.id, JobStatus::Claimed)?;
            if started > 0 {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
                    bencher_otel::JobStatusKind::Running,
                ));
            } else {
                UpdateJob::heartbeat(now).execute_if_status(conn, job.id, JobStatus::Running)?;
            }
        },
        ExecutionStatus::Completed
        | ExecutionStatus::Failed
        | ExecutionStatus::Canceled
        | ExecutionStatus::Unknown => {
            slog::warn!(log, "Unexpected execution state during Running transition"; "job_id" => ?job.id, "status" => ?execution.status);
        },
    }
    Ok(None)
}

/// Handle a Heartbeat message: update the execution's `last_heartbeat` and check for
/// cancellation and timeout.
///
/// Uses atomic read+write under `write_conn!` to prevent TOCTOU billing races.
/// Stripe is called best-effort after releasing the write lock.
async fn handle_heartbeat(
    log: &slog::Logger,
    context: &ApiContext,
    execution_uuid: JobUuid,
    billing_state: &mut BillingState,
) -> Result<Option<ServerMessage>, ChannelError> {
    let now = context.clock.now();
    let grace_period = context.job_timeout_grace_period;

    // Hold the write lock for both read and write to prevent a concurrent
    // call from advancing last_billed_minute between our read and write.
    let beat = {
        let conn = write_conn!(context);
        // It went back to the queue, and another runner may have it by now, or its job was deleted
        let Some(execution) = QueryJobExecution::from_uuid(conn, execution_uuid)? else {
            return Ok(Some(ServerMessage::Cancel));
        };
        let execution_id = execution.id;
        let job_executions = JobExecutions::get(conn, execution.job_id)?;
        let job = &job_executions.job;

        // The job has its outcome, from this execution or another
        if execution.status == ExecutionStatus::Canceled || job.status.has_run() {
            return Ok(Some(ServerMessage::Cancel));
        }

        // The job's executions have run past its timeout
        if job_executions.is_overrun(&execution, now, grace_period) {
            slog::warn!(log, "Job timeout exceeded during heartbeat"; "job_id" => ?job.id, "used" => job_executions.used_secs(now), "timeout" => u32::from(job.timeout));
            let canceled = immediate_transaction(conn, |conn| {
                cancel_execution(conn, execution_id, Some(JobErrorCode::JobTimeout), now)
            })?;
            Beat::PastDeadline(job.id, canceled)
        } else {
            UpdateJobExecution::heartbeat(now).execute_if_any_status(
                conn,
                execution_id,
                &ExecutionStatus::IN_FLIGHT,
            )?;

            let billing = BillingDelta::new(job, job_executions.used_secs(now))
                .map(|billing| {
                    let update_job = UpdateJob::heartbeat_with_billing(now, billing.minutes);
                    billing
                        .claim(conn, job.id, &update_job, now)
                        .map(|()| billing)
                })
                .transpose();
            // A claim that commits moves the job's heartbeat with it.
            if !matches!(billing, Ok(Some(_))) {
                UpdateJob::heartbeat(now).execute_if_any_status(
                    conn,
                    job.id,
                    &[JobStatus::Claimed, JobStatus::Running, JobStatus::Unknown],
                )?;
            }

            if let Err(e) = QueryRunner::record_heartbeat(conn, execution.runner_id, now) {
                slog::warn!(log, "Failed to record runner heartbeat"; "error" => %e);
            }

            Beat::Alive(job.id, billing)
        }
    };
    // write lock released here

    let (job_id, billing) = match beat {
        Beat::Alive(job_id, billing) => (job_id, billing),
        Beat::PastDeadline(job_id, canceled) => {
            if finish_canceled(log, context, job_id, canceled).await? {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
                    bencher_otel::JobStatusKind::Canceled,
                ));
            }
            return Ok(Some(ServerMessage::Cancel));
        },
    };

    match billing {
        // Bill Stripe best-effort: the delta is already claimed in the DB.
        Ok(Some(billing)) => {
            bill_stripe_best_effort(log, context, job_id, &billing, now, billing_state).await;
        },
        Ok(None) => {},
        // The job goes on, and its next heartbeat claims the same minutes.
        Err(e) => {
            if billing_state.first_failure() {
                slog::error!(log, "Failed to claim runner minutes"; "job_id" => ?job_id, "error" => %e);
                #[cfg(feature = "sentry")]
                sentry::capture_error(&e);
            } else {
                slog::warn!(log, "Failed again to claim runner minutes"; "job_id" => ?job_id, "error" => %e);
            }
        },
    }

    Ok(None)
}

/// What a heartbeat found, under the write lock.
enum Beat {
    /// The execution goes on, and the job's new minutes, if any, are to bill, unless their claim
    /// failed.
    Alive(JobId, diesel::QueryResult<Option<BillingDelta>>),
    /// The execution was past its deadline, or its job's.
    PastDeadline(JobId, Canceled),
}

/// Calculate elapsed minutes using ceiling division (bill as soon as any part of a minute starts).
/// Negative input is clamped to zero. Always returns at least 1 minute for non-negative input,
/// so that a job is billed for a minimum of 1 minute even if it completes in under a second.
fn elapsed_minutes(elapsed_secs: i64) -> i32 {
    // Clamp to [0, i32::MAX * 60] so the `+ 59` ceiling-division step cannot overflow
    // and the final value is guaranteed to fit in i32.
    let clamped = elapsed_secs.clamp(0, i64::from(i32::MAX) * 60);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to i32::MAX * 60 before ceiling division"
    )]
    #[expect(
        clippy::integer_division,
        reason = "intentional ceiling division for minute billing"
    )]
    let minutes = ((clamped + 59) / 60) as i32;
    // Always bill at least 1 minute for any job that ran (including 0 elapsed seconds).
    minutes.max(1)
}

/// Billing delta between elapsed minutes and last billed minute.
#[derive(Debug, PartialEq, Eq)]
struct BillingDelta {
    delta: u32,
    minutes: i32,
    organization_id: OrganizationId,
}

impl BillingDelta {
    /// Calculate the billing delta between the minutes of the job's executions, `elapsed_secs`,
    /// and the last billed minute.
    /// Returns `None` if the job hasn't started or no new minutes need billing.
    fn new(job: &QueryJob, elapsed_secs: i64) -> Option<Self> {
        job.started?;
        let minutes = elapsed_minutes(elapsed_secs);
        let last_billed = job.last_billed_minute.unwrap_or(0);
        if minutes <= last_billed {
            return None;
        }
        #[expect(
            clippy::cast_sign_loss,
            reason = "delta is always positive (minutes > last_billed)"
        )]
        let delta = (minutes - last_billed) as u32;
        Some(Self {
            delta,
            minutes,
            organization_id: job.organization_id,
        })
    }

    /// Claim the minutes: advance the job's `last_billed_minute` with `update_job`, and record
    /// them in the organization's ledger, both or neither.
    ///
    /// The caller holds the write lock since it read the job, so its status needs no filter.
    fn claim(
        &self,
        conn: &mut DbConnection,
        job_id: JobId,
        update_job: &UpdateJob,
        now: bencher_json::DateTime,
    ) -> diesel::QueryResult<()> {
        immediate_transaction(conn, |conn| {
            update_job.execute(conn, job_id)?;
            InsertRunnerMinutes {
                organization_id: self.organization_id,
                minutes: self.delta.into(),
                created: now,
            }
            .insert(conn)
        })
    }
}

/// Report runner usage claimed at `when` to Stripe best-effort, then check the organization's
/// usage. Errors are logged but not propagated.
async fn bill_stripe_best_effort(
    log: &slog::Logger,
    context: &ApiContext,
    job_id: JobId,
    billing: &BillingDelta,
    when: bencher_json::DateTime,
    billing_state: &mut BillingState,
) {
    let BillingDelta {
        delta,
        minutes: _,
        organization_id,
    } = *billing;
    let customer_id = match billing_state.customer_id(context, organization_id).await {
        Ok(Some(id)) => id,
        Ok(None) => return,
        Err(e) => {
            slog::warn!(log, "Failed to look up customer for billing"; "job_id" => ?job_id, "error" => %e);
            #[cfg(feature = "sentry")]
            sentry::capture_error(&e);
            return;
        },
    };

    let Some(biller) = context.biller.as_ref() else {
        return;
    };

    if let Err(e) = biller.record_runner_usage(&customer_id, delta, when).await {
        slog::warn!(log, "Failed to record runner billing"; "job_id" => ?job_id, "delta" => delta, "error" => %e.cause());
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerMinutesBilledFailed);
        #[cfg(feature = "sentry")]
        billing_state.report_err(&e);
    } else {
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerMinutesBilled);
    }

    billing_state
        .check_usage(log, context, job_id, organization_id, when)
        .await;
}

/// Cached result of the customer ID lookup for an organization.
///
/// Avoids querying the DB and Stripe on every heartbeat, since the customer
/// will not change mid-job.
enum CachedCustomer {
    /// Not yet looked up.
    Unknown,
    /// Looked up and no metered plan exists for the organization.
    None,
    /// Looked up and resolved the Stripe customer ID.
    Some(CustomerId),
}

/// Per-execution billing state: caches the customer ID lookup and tracks failures to post minutes
/// or to claim them on a heartbeat, so only the first is sent to Sentry.
///
/// Created at the start of each job execution and dropped when the execution finishes.
struct BillingState {
    customer: CachedCustomer,
    failed: bool,
    /// What the usage checks compare with, from the read that resolved the customer.
    checked_plan: Option<CheckedPlan>,
    /// Whether a usage check failed, apart from `failed`, so neither hides the other's first.
    check_failed: bool,
}

/// How long a check may hold up a heartbeat for its read of the subscription. It is shorter than the
/// time a runner waits for its acknowledgement.
const SUBSCRIPTION_READ_TIMEOUT: Duration = Duration::from_secs(3);
/// The seconds from a read of the subscription that failed to the next try, so a Stripe that hangs
/// does not hold up every heartbeat that bills a minute.
const SUBSCRIPTION_READ_RETRY: i64 = 60;

/// A metered plan as Stripe had it when its current billing period was last read.
struct CheckedPlan {
    metered_plan_id: MeteredPlanId,
    billing: MeteredPlanBilling,
    /// When the last read of the next period failed.
    read_failed: Option<bencher_json::DateTime>,
}

impl CheckedPlan {
    /// Whether the plan's period is over for a minute claimed at `when`.
    fn has_ended(&self, when: bencher_json::DateTime) -> bool {
        when.timestamp() >= self.billing.current_period_end.timestamp()
    }

    /// Whether the last read of the next period failed too recently to try again at `now`.
    fn awaits_retry(&self, now: bencher_json::DateTime) -> bool {
        self.read_failed
            .is_some_and(|failed| now.timestamp() < failed.timestamp() + SUBSCRIPTION_READ_RETRY)
    }

    async fn read(&self, biller: &Biller) -> Result<MeteredPlanBilling, ChannelError> {
        tokio::time::timeout(
            SUBSCRIPTION_READ_TIMEOUT,
            biller.get_metered_plan_billing(&self.metered_plan_id),
        )
        .await
        .map_err(ChannelError::SubscriptionReadTimeout)?
        .map_err(ChannelError::Billing)
    }
}

impl BillingState {
    fn new() -> Self {
        Self {
            customer: CachedCustomer::Unknown,
            failed: false,
            checked_plan: None,
            check_failed: false,
        }
    }

    /// Return the cached customer ID, querying the DB and Stripe on first call.
    async fn customer_id(
        &mut self,
        context: &ApiContext,
        organization_id: OrganizationId,
    ) -> Result<Option<CustomerId>, ChannelError> {
        match &self.customer {
            CachedCustomer::Unknown => {
                let plan_id: Option<Option<MeteredPlanId>> = schema::plan::table
                    .filter(schema::plan::organization_id.eq(organization_id))
                    .select(schema::plan::metered_plan)
                    .first(auth_conn!(context))
                    .optional()?;
                if let Some(metered_plan_id) = plan_id.flatten() {
                    let Some(biller) = context.biller.as_ref() else {
                        self.customer = CachedCustomer::None;
                        return Ok(None);
                    };
                    let billing = biller
                        .get_metered_plan_billing(&metered_plan_id)
                        .await
                        .map_err(ChannelError::Billing)?;
                    if billing.status.is_active() {
                        let customer_id = billing.customer_id.clone();
                        self.customer = CachedCustomer::Some(customer_id.clone());
                        // A server that sends no email records no alert, so it checks nothing.
                        self.checked_plan =
                            context.messenger.sends_email().then_some(CheckedPlan {
                                metered_plan_id,
                                billing,
                                read_failed: None,
                            });
                        Ok(Some(customer_id))
                    } else {
                        self.customer = CachedCustomer::None;
                        Ok(None)
                    }
                } else {
                    self.customer = CachedCustomer::None;
                    Ok(None)
                }
            },
            CachedCustomer::None => Ok(None),
            CachedCustomer::Some(id) => Ok(Some(id.clone())),
        }
    }

    /// Check the organization's usage once a minute claimed at `when` is in its ledger, and leave
    /// the customer and the job as they are when that fails: the next minute checks again.
    async fn check_usage(
        &mut self,
        log: &slog::Logger,
        context: &ApiContext,
        job_id: JobId,
        organization_id: OrganizationId,
        when: bencher_json::DateTime,
    ) {
        let Err(e) = self.check_usage_inner(context, organization_id, when).await else {
            return;
        };
        if std::mem::replace(&mut self.check_failed, true) {
            slog::warn!(log, "Failed again to check usage"; "job_id" => ?job_id, "error" => %e);
        } else {
            slog::error!(log, "Failed to check usage"; "job_id" => ?job_id, "error" => %e);
            // A failed read of the usage has already sent its own error.
            #[cfg(feature = "sentry")]
            if !matches!(e, ChannelError::UsageAlert(UsageAlertError::Usage(_))) {
                sentry::capture_error(&e);
            }
        }
    }

    /// A minute past the plan's period reads the subscription again, for this check alone. A plan
    /// that is not active by then gets no more checks.
    async fn check_usage_inner(
        &mut self,
        context: &ApiContext,
        organization_id: OrganizationId,
        when: bencher_json::DateTime,
    ) -> Result<(), ChannelError> {
        let (Some(plan), Some(biller)) = (&mut self.checked_plan, &context.biller) else {
            return Ok(());
        };
        if plan.has_ended(when) {
            if plan.awaits_retry(context.clock.now()) {
                return Ok(());
            }
            plan.billing = match plan.read(biller).await {
                Ok(billing) => billing,
                Err(e) => {
                    plan.read_failed = Some(context.clock.now());
                    return Err(e);
                },
            };
            if !plan.billing.status.is_active() {
                self.checked_plan = None;
                return Ok(());
            }
        }
        check_usage(context, organization_id, &plan.billing, None).await?;
        Ok(())
    }

    /// Report a billing failure to Sentry (first failure only).
    #[cfg(feature = "sentry")]
    fn report_err(&mut self, error: &bencher_billing::BillingError) {
        if self.first_failure() {
            sentry::capture_error(error.cause());
        }
    }

    /// Note a failure, and return whether it is the execution's first.
    fn first_failure(&mut self) -> bool {
        !std::mem::replace(&mut self.failed, true)
    }
}

/// Final billing call when an execution ends.
///
/// Re-reads the job and its executions from the database to get the latest
/// `last_billed_minute` (which may have been updated by prior heartbeats or another
/// execution's end), bills any remaining partial-minute delta of the executions' summed
/// seconds, and persists the new `last_billed_minute`. Executions that end close together
/// bill once, since each reads the minute the other wrote. A profile still in flight, whose runner
/// went silent, is billed to its last heartbeat. An execution that went back to the queue bills
/// nothing: its job's minutes belong to the runs of others. Neither does one whose job was deleted,
/// which keeps the minutes that its heartbeats billed.
///
/// This ensures that if a job completes mid-minute (e.g., at 90 seconds),
/// the final partial minute is billed even when no heartbeat fires between
/// the last billed minute and completion.
///
/// Logs and ignores errors so that a transient DB or billing failure
/// does not prevent job completion.
async fn bill_final_minutes(
    log: &slog::Logger,
    context: &ApiContext,
    execution: &QueryJobExecution,
    billing_state: &mut BillingState,
) {
    if let Err(e) = bill_final_minutes_inner(log, context, execution, billing_state).await {
        slog::error!(log, "Final billing failed"; "job_id" => ?execution.job_id, "error" => %e);
        #[cfg(feature = "sentry")]
        sentry::capture_error(&e);
    }
}

async fn bill_final_minutes_inner(
    log: &slog::Logger,
    context: &ApiContext,
    execution: &QueryJobExecution,
    billing_state: &mut BillingState,
) -> Result<(), ChannelError> {
    let now = context.clock.now();
    let job_id = execution.job_id;

    // Hold the write lock for both read and write to prevent a concurrent
    // heartbeat from advancing last_billed_minute between our read and write.
    let bill_info = {
        let conn = write_conn!(context);
        let Some(job_executions) = JobExecutions::get(conn, job_id).optional()? else {
            return Ok(());
        };
        if !job_executions
            .executions
            .iter()
            .any(|held| held.uuid == execution.uuid)
        {
            return Ok(());
        }

        let Some(billing) =
            BillingDelta::new(&job_executions.job, job_executions.billable_secs(now))
        else {
            return Ok(());
        };

        let update_job = UpdateJob::final_billing(billing.minutes, now);
        billing.claim(conn, job_id, &update_job, now)?;

        billing
    };
    // write lock released here

    // Bill Stripe best-effort — the delta is already claimed in the DB.
    bill_stripe_best_effort(log, context, job_id, &bill_info, now, billing_state).await;

    Ok(())
}

/// What a runner reports about an execution.
enum RunResult {
    Completed(Vec<JsonIterationOutput>),
    Failed {
        results: Vec<JsonIterationOutput>,
        error: String,
        error_code: Option<JobErrorCode>,
    },
    Canceled,
}

impl RunResult {
    /// Whether it shows that the execution ran. A `Failed` with no results may come from a runner that
    /// never started it, as a paused one does not.
    fn ran(&self) -> bool {
        match self {
            Self::Completed(_) => true,
            Self::Failed { results, .. } => !results.is_empty(),
            Self::Canceled => false,
        }
    }
}

/// Handle a runner's result for an execution, from its channel or resent after a reconnect.
///
/// A run that completed has its output stored as the execution's own blob at once, and parsed,
/// and its job goes on: to its next execution, or to its outcome once every iteration has one. A
/// `Failed` fails its job. A completed run that failed fails its job too, unless the job allows
/// failure, in which case its iteration is a gap. Output that Bencher cannot read fails its job,
/// with or without `allow_failure`. A runner that acknowledges a cancel ends the execution, and
/// the job if it has no outcome yet. An execution that takes the job's profile is never parsed, and
/// ends only itself, whatever its runner reports. A result for an execution or job that already has
/// its outcome is acknowledged and discarded, and so is one for an execution that went back to the
/// queue, or whose job was deleted. A result that shows that the execution [`ran`](RunResult::ran)
/// makes it count as started also if the server never read its `Running`, as when the server
/// restarted meanwhile.
///
/// `sent` is the execution as its caller read it, which may have changed since.
///
/// Uses status filters on the UPDATEs to avoid TOCTOU races.
async fn handle_result(
    log: &slog::Logger,
    context: &ApiContext,
    sent: &QueryJobExecution,
    result: RunResult,
) -> Result<(), ChannelError> {
    let now = context.clock.now();
    let Some((execution, job_executions)) =
        read_execution(log, context, sent, result.ran(), now).await?
    else {
        slog::warn!(log, "Discarding the result of a deleted job"; "job_id" => ?sent.job_id, "execution" => %sent.uuid);
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerLateResultDiscarded);
        return Ok(());
    };
    let job = &job_executions.job;
    let Some(execution) = execution else {
        discard_late_result(log, job.id, job.status);
        return Ok(());
    };
    let execution_id = execution.id;

    if !execution.status.is_in_flight() || !is_in_progress(job.status) {
        let duplicate = match &result {
            RunResult::Completed(_) => execution.status == ExecutionStatus::Completed,
            RunResult::Failed { .. } => execution.status == ExecutionStatus::Failed,
            RunResult::Canceled => execution.status == ExecutionStatus::Canceled,
        };
        if duplicate {
            slog::debug!(log, "Execution already has this result (idempotent duplicate)"; "job_id" => ?job.id, "execution_id" => ?execution_id);
        } else {
            discard_late_result(log, job.id, job.status);
        }
        return Ok(());
    }

    if is_too_late(context, &job_executions, &execution, now) {
        // The runner knows better than its last heartbeat, which may be from before an outage
        let error_code = if let RunResult::Failed {
            error_code: Some(JobErrorCode::JobTimeout),
            ..
        } = result
        {
            Some(JobErrorCode::JobTimeout)
        } else {
            job_executions.silent_error_code(&execution)
        };
        let canceled = cancel_execution_now(context, execution.uuid, error_code).await?;
        discard_late_result(log, job.id, JobStatus::Canceled);
        finish_canceled(log, context, job.id, canceled).await?;
        return Ok(());
    }

    // A `Failed` fails the job whatever `allow_failure` says, so a run that never started, ran out
    // of time, or lost its runner is never a gap.
    let (results, failure, error_code, fails_job) = match result {
        RunResult::Canceled => {
            return handle_canceled(log, context, execution.uuid, job.id).await;
        },
        RunResult::Completed(results) => {
            let failure = run_failure(&results, execution.is_profile(job));
            let fails_job = !job.config.allow_failure.unwrap_or_default();
            (results, failure, None, fails_job)
        },
        RunResult::Failed {
            results,
            error,
            error_code,
        } => (results, Some(error), error_code, true),
    };

    let output = kept_output(context, job, &execution, results, failure.clone()).await?;
    // Stored before the execution has its outcome, so a restart that finds it finds its output.
    let output_size = context
        .oci_storage()
        .job_output()
        .put_execution(job.config.project, execution.uuid, &output)
        .await?;

    let status = if failure.is_some() {
        ExecutionStatus::Failed
    } else {
        ExecutionStatus::Completed
    };
    let job_failure = if execution.is_profile(job) {
        None
    } else if let Some(error) = failure.filter(|_| fails_job) {
        Some(JobFailure::Run { error, error_code })
    } else {
        // Parsed before the write lock, so a parse never holds it.
        unreadable(context, job, &execution, status, output).await?
    };
    let end = ExecutionEnd {
        status,
        output_size: OutputSize(output_size),
        job_failure,
    };
    let max_output_bytes = max_output_bytes(context.request_body_max_bytes);
    // 1 transaction, so neither a claim nor a restart finds a failed execution whose job has an
    // iteration to send.
    let recorded = write_transaction!(context, |conn| {
        // Read after the store, under the lock, so a heartbeat of another execution of the job
        // never bills to a later time than this execution's end.
        let now = context.clock.now();
        record_result(conn, execution.uuid, job, end, max_output_bytes, now)
    })?;

    match recorded {
        Recorded::Late => discard_late_result(log, job.id, job.status),
        Recorded::JobFailed(job_executions, error) => {
            finish_failed_job(log, context, &job_executions, error).await;
        },
        Recorded::JobEnded => {
            slog::info!(log, "Job already has its outcome"; "job_id" => ?job.id);
        },
        Recorded::Ended => settle_job(log, context, job.id).await?,
    }
    Ok(())
}

/// The most bytes that a message may have, if the error is that a runner's message had more, which
/// only one with a result can. Its channel is not read again: the refused message is still on it.
fn refused_by_size(error: &tokio_tungstenite::tungstenite::Error) -> Option<usize> {
    if let tokio_tungstenite::tungstenite::Error::Capacity(CapacityError::MessageTooLong {
        max_size,
        ..
    }) = error
    {
        Some(*max_size)
    } else {
        None
    }
}

/// Handle the result of an execution that was refused by its size as a `Failed` that says so. The
/// runner gets no answer, and what it sends again is a result for an execution that has ended.
async fn fail_refused(
    log: &slog::Logger,
    context: &ApiContext,
    execution: &QueryJobExecution,
    max_size: usize,
    billing_state: &mut BillingState,
) -> Result<(), ChannelError> {
    context
        .handouts
        .reports(execution.runner_id, execution.uuid);
    let result = RunResult::Failed {
        results: Vec::new(),
        error: format!(
            "The result of the run is too large: the server takes at most {max_size} bytes in 1 message"
        ),
        error_code: None,
    };
    handle_result(log, context, execution, result).await?;
    bill_final_minutes(log, context, execution, billing_state).await;
    Ok(())
}

/// Whether the result of an execution in flight is not taken any more, which for a silent one is once
/// it is overrun.
fn is_too_late(
    context: &ApiContext,
    job_executions: &JobExecutions,
    execution: &QueryJobExecution,
    now: bencher_json::DateTime,
) -> bool {
    execution.status == ExecutionStatus::Unknown
        && job_executions.is_overrun(execution, now, context.job_timeout_grace_period)
}

/// Read an execution, if it is still there, and its job, for a result of it, or `None` once the job
/// was deleted. One that `ran` counts as started, though its runner may never have answered it,
/// unless its result comes too late.
async fn read_execution(
    log: &slog::Logger,
    context: &ApiContext,
    sent: &QueryJobExecution,
    ran: bool,
    now: bencher_json::DateTime,
) -> Result<Option<(Option<QueryJobExecution>, JobExecutions)>, ChannelError> {
    let read = |conn: &mut DbConnection| {
        let execution = QueryJobExecution::from_uuid(conn, sent.uuid)?;
        let job_executions = JobExecutions::get(conn, sent.job_id).optional()?;
        diesel::QueryResult::Ok(job_executions.map(|job_executions| (execution, job_executions)))
    };
    let Some((execution, job_executions)) = read(auth_conn!(context))? else {
        return Ok(None);
    };
    let starts = ran
        && execution.as_ref().is_some_and(|execution| {
            execution.is_unanswered() && !is_too_late(context, &job_executions, execution, now)
        });
    if !starts {
        return Ok(Some((execution, job_executions)));
    }
    slog::info!(log, "Result of an execution never reported running"; "job_id" => ?sent.job_id, "execution" => %sent.uuid);
    // Committed before the result is stored, so if that fails, the runner's next `Ready` does not send
    // the execution out again, even to a server that restarted in between.
    Ok(write_transaction!(context, |conn| {
        start_unanswered(conn, sent.uuid, context.clock.now())?;
        read(conn)
    })?)
}

/// What the server stores of an execution's result, for its job's output.
async fn kept_output(
    context: &ApiContext,
    job: &QueryJob,
    execution: &QueryJobExecution,
    results: Vec<JsonIterationOutput>,
    failure: Option<String>,
) -> Result<JsonJobOutput, ChannelError> {
    if execution.is_profile(job) {
        return Ok(profile_output(&results, failure));
    }
    let mut results = with_missing_artifacts(context, job, execution.id, results).await?;
    // Whatever its runner sent, a job that never asked for its counts has none.
    if !job.config.profile.unwrap_or_default() {
        for run in &mut results {
            run.counters = None;
        }
    }
    Ok(JsonJobOutput {
        results,
        error: failure,
        missing_profile: None,
        profile_exit_code: None,
    })
}

/// The runs of an execution, with its runner's list of failed artifacts made exact: only the paths
/// its job declared, each once, none that it stored, and each reason capped. Each declared artifact
/// its runner neither stored nor listed, as a runner older than the server never does, is listed
/// as failed too, on its last run. An execution with no run names its artifacts in its gap.
async fn with_missing_artifacts(
    context: &ApiContext,
    job: &QueryJob,
    execution_id: JobExecutionId,
    mut results: Vec<JsonIterationOutput>,
) -> Result<Vec<JsonIterationOutput>, ChannelError> {
    let declared = job.config.artifact_paths.as_deref().unwrap_or_default();
    let stored = if declared.is_empty() || results.is_empty() {
        Vec::new()
    } else {
        artifact::execution_paths(auth_conn!(context), execution_id)?
    };
    let mut listed: Vec<ArtifactPath> = Vec::new();
    for run in &mut results {
        let failed: Vec<JsonFailedArtifact> = run
            .failed_artifacts
            .take()
            .into_iter()
            .flatten()
            .filter(|failed| declared.contains(&failed.path) && !stored.contains(&failed.path))
            .filter_map(|mut failed| {
                if listed.contains(&failed.path) {
                    return None;
                }
                listed.push(failed.path.clone());
                failed
                    .error
                    .truncate(failed.error.floor_char_boundary(MAX_ARTIFACT_ERROR_LEN));
                Some(failed)
            })
            .collect();
        run.failed_artifacts = (!failed.is_empty()).then_some(failed);
    }
    if let Some(run) = results.last_mut() {
        let missing: Vec<JsonFailedArtifact> = declared
            .iter()
            .filter(|path| !stored.contains(path) && !listed.contains(path))
            .map(|path| JsonFailedArtifact {
                path: path.clone(),
                error: "The runner did not upload the file.".to_owned(),
                reason: None,
            })
            .collect();
        if !missing.is_empty() {
            run.failed_artifacts.get_or_insert_default().extend(missing);
        }
    }
    Ok(results)
}

/// Why the `output` of an execution that ended with `status` fails its job, if it does not parse.
async fn unreadable(
    context: &ApiContext,
    job: &QueryJob,
    execution: &QueryJobExecution,
    status: ExecutionStatus,
    output: JsonJobOutput,
) -> Result<Option<JobFailure>, ChannelError> {
    let runs = execution_runs(job, execution, status, output);
    let parsed = job
        .output_parser(context)
        .await?
        .parse_execution(execution.iteration, &runs)
        .await;
    Ok(parsed.err().map(JobFailure::Unreadable))
}

/// How an execution ended.
struct ExecutionEnd {
    status: ExecutionStatus,
    output_size: OutputSize,
    /// Why its result fails its job, if it does.
    job_failure: Option<JobFailure>,
}

/// End an execution, and fail its job when its result does, or when the job's outputs now hold more
/// than `max_output_bytes` in total, or else bring the job's status up to date.
fn record_result(
    conn: &mut DbConnection,
    execution_uuid: JobUuid,
    job: &QueryJob,
    end: ExecutionEnd,
    max_output_bytes: u64,
    now: bencher_json::DateTime,
) -> diesel::QueryResult<Recorded> {
    let ExecutionEnd {
        status,
        output_size,
        mut job_failure,
    } = end;
    let Some(execution) = QueryJobExecution::from_uuid(conn, execution_uuid)? else {
        return Ok(Recorded::Late);
    };
    let updated = UpdateJobExecution {
        output_size: Some(Some(output_size)),
        ..UpdateJobExecution::end(status, now)
    }
    .execute_if_any_status(conn, execution.id, &ExecutionStatus::IN_FLIGHT)?;
    if updated == 0 {
        return Ok(Recorded::Late);
    }
    // Whatever the profile's execution leaves, it never fails the job.
    if job_failure.is_none()
        && !execution.is_profile(job)
        && stored_output_bytes(conn, job.id)? > max_output_bytes
    {
        job_failure = Some(JobFailure::TooLarge(OutputTooLarge {
            iteration: execution.iteration,
            max: max_output_bytes,
        }));
    }
    Ok(if let Some(job_failure) = job_failure {
        let (error, error_code, unreadable) = match job_failure {
            JobFailure::Run { error, error_code } => (error, error_code, false),
            JobFailure::Unreadable(error) => (error, None, true),
            JobFailure::TooLarge(error) => (error.to_string(), None, false),
        };
        if end_job_failed(conn, job.id, error.clone(), error_code, now)? {
            if unreadable {
                ParseRecord::FAILED.update(conn, job.report_id)?;
            }
            Recorded::JobFailed(Box::new(JobExecutions::get(conn, job.id)?), error)
        } else {
            Recorded::JobEnded
        }
    } else {
        sync_job_status(conn, job.id, now)?;
        Recorded::Ended
    })
}

/// Why an execution's result fails its job.
enum JobFailure {
    /// The runner sent `Failed`, with a code if it has one, or a completed run failed without
    /// `allow_failure`.
    Run {
        error: String,
        error_code: Option<JobErrorCode>,
    },
    /// Bencher cannot read the run's output, and its report records that its results did not
    /// parse.
    Unreadable(String),
    /// The job's outputs are too large to process, whatever `allow_failure` says.
    TooLarge(OutputTooLarge),
}

/// What recording an execution's result did.
enum Recorded {
    /// The execution was no longer in flight, or no longer there, so its result is late.
    Late,
    /// The execution ended, and its job goes on or has its outcome.
    Ended,
    /// The execution failed its job, with this error.
    JobFailed(Box<JobExecutions>, String),
    /// The execution would have failed its job, which already had its outcome.
    JobEnded,
}

/// A runner that acknowledges a cancel ends its execution, and its job if the job has no outcome
/// yet and the execution runs one of its iterations.
async fn handle_canceled(
    log: &slog::Logger,
    context: &ApiContext,
    execution_uuid: JobUuid,
    job_id: JobId,
) -> Result<(), ChannelError> {
    let canceled = cancel_execution_now(context, execution_uuid, None).await?;
    if finish_canceled(log, context, job_id, canceled).await? {
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
            bencher_otel::JobStatusKind::Canceled,
        ));
    }
    Ok(())
}

/// Why a run the runner reported as completed failed, if it did: it has no result, or it exited
/// non-zero, which a runner reports as completed under `allow_failure`. A run that takes the job's
/// profile takes it whatever its command exits with.
fn run_failure(results: &[JsonIterationOutput], is_profile: bool) -> Option<String> {
    if results.is_empty() {
        return Some("The runner reported no result for the run".to_owned());
    }
    results
        .iter()
        .find(|result| result.exit_code != 0 && !is_profile)
        .map(|result| {
            format!(
                "Benchmark exited with non-zero exit code: {}",
                result.exit_code
            )
        })
}

/// A runner result for a job that already has an outcome is acknowledged,
/// so the runner stops resending it, and discarded.
fn discard_late_result(log: &slog::Logger, job_id: JobId, status: JobStatus) {
    slog::warn!(log, "Discarding late runner result"; "job_id" => ?job_id, "status" => %status);
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerLateResultDiscarded);
}

// --- Job claiming ---

// Table aliases for correlated subqueries in the claim query.
// job_org is used to check if an org already has a running job (Free tier limit).
// job_ip is used to check if a source IP already has a running job (Unclaimed tier limit).
diesel::alias!(schema::job as job_org: JobOrg);
diesel::alias!(schema::job as job_ip: JobIp);

/// OCI registry token TTL: 10 minutes (enough for image pull, short enough to limit exposure)
const OCI_RUNNER_TOKEN_TTL: u32 = 600;

/// An execution of a job claimed for a runner, with what else its message says.
struct Claimed {
    job: QueryJob,
    execution: QueryJobExecution,
    spec: JsonSpec,
    report: Option<ReportUuid>,
}

/// What a try at claiming an execution found.
enum Claim {
    /// An execution, claimed for this runner.
    Execution(Box<Claimed>),
    /// No eligible job.
    NoJob,
    /// The runner's key changed, or the runner was archived, since its channel opened.
    Revoked,
    /// The runner has left the channel.
    Left,
}

/// Attempt to claim the next execution of a job with tier-based concurrency limits.
///
/// A job is eligible while it still has an iteration to send, none of its executions is in flight
/// (`Sent`, `Running`, or `Unknown`), it has time left, and its spec is one of the runner's. Its
/// iterations may go to different runners, one after another. Once they are done, a job that asked
/// for a profile is eligible for 1 execution more, for a runner that takes profiles.
///
/// Priority tiers:
/// - Plus: Unlimited concurrent jobs
/// - Free: 1 concurrent job per organization
/// - Unclaimed: 1 concurrent job per source IP
///
/// A job between its iterations is still in progress, so it holds its organization or address.
/// Among eligible jobs, the highest tier goes first, then a job with only its profile left, whose
/// results wait for it, then the job whose last execution went out longest ago, with a job that has
/// none counting as the oldest, then the oldest job.
///
/// Claims nothing for a runner whose key changed or that was archived since its channel opened, nor
/// for one that has left the channel or last spoke on a newer one, as nobody would read the job.
async fn try_claim_job<R>(
    log: &slog::Logger,
    claimant: Claimant<'_>,
    rx: &mut R,
) -> Result<Claim, HttpError>
where
    R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let Claimant {
        context,
        runner_key,
        channel,
        takes_profiles,
    } = claimant;
    // Jobs with nothing left to send, as those out of time, are passed over, and get their outcome
    // once the lock is released.
    let mut passed_over = Vec::new();

    // Acquire write lock for the entire read-check-update to prevent TOCTOU races
    // where concurrent runners could bypass concurrency limits.
    // Scoped so the lock is released before the jobs passed over are settled.
    let claimed = {
        let conn = write_conn!(context);
        // Read under the lock, so no claim goes by a time before the wait for it.
        let now = context.clock.now();

        if !runner_key.is_current(conn).map_err(|e| {
            bencher_schema::error::internal_error(format!("Failed to check the runner's key: {e}"))
        })? {
            return Ok(Claim::Revoked);
        }
        // Looked at once the lock is held, since the runner can leave during the wait for it.
        if has_left(log, rx) {
            return Ok(Claim::Left);
        }
        if !context.handouts.is_heard(channel) {
            return Ok(Claim::NoJob);
        }

        loop {
            let next_job =
                next_eligible_job(conn, runner_key.runner_id, takes_profiles, &passed_over)
                    .map_err(|e| {
                        bencher_schema::error::internal_error(format!(
                            "Failed to query pending jobs: {e}"
                        ))
                    })?;
            let Some(job) = next_job else {
                break None;
            };

            let executions = QueryJobExecution::of_job(conn, job.id)
                .map_err(resource_conflict_err!(Job, job))?;
            let job_executions = JobExecutions { job, executions };
            let budget = u32::try_from(job_executions.next_budget_secs(now))
                .ok()
                .and_then(|budget| Timeout::try_from(budget).ok())
                .filter(|_| job_executions.step(now) == JobStep::Wait);
            let Some(budget) = budget else {
                passed_over.push(job_executions.job.id);
                continue;
            };
            let JobExecutions { job, executions } = job_executions;

            // Read before the claim, so a failed read claims nothing.
            let spec = QuerySpec::get(conn, job.spec_id).map(QuerySpec::into_json)?;
            // Only an execution with something to upload is sent the job's report.
            let takes_profile = job.config.profile_iteration() == Some(executions.len());
            let report = if declares_artifacts(&job) || takes_profile {
                Some(
                    schema::report::table
                        .filter(schema::report::id.eq(job.report_id))
                        .select(schema::report::uuid)
                        .first(conn)
                        .map_err(resource_not_found_err!(Report, job.report_id))?,
                )
            } else {
                None
            };

            // 1 transaction, so a restart never finds a `Pending` job with an execution in flight,
            // which no heartbeat timeout ends.
            let execution = immediate_transaction(conn, |conn| {
                claim_execution(conn, &job, executions.len(), runner_key, budget, now)
            })
            .map_err(resource_conflict_err!(Job, job))?;
            context.handouts.sends(channel);
            break Some(Box::new(Claimed {
                job,
                execution,
                spec,
                report,
            }));
        }
    };

    for job_id in passed_over {
        if let Err(e) = settle_job(log, context, job_id).await {
            slog::error!(log, "Failed to end a job with nothing left to send"; "job_id" => ?job_id, "error" => %e);
        }
    }

    Ok(claimed.map_or(Claim::NoJob, Claim::Execution))
}

/// How many messages the last look at a channel reads. The look holds the only write lock, and a
/// runner can send without pause.
const LAST_LOOK: usize = 16;

/// Whether the runner has left the channel, as far as the next few messages on it say.
fn has_left<R>(log: &slog::Logger, rx: &mut R) -> bool
where
    R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    for _ in 0..LAST_LOOK {
        let Some(message) = rx.next().now_or_never() else {
            return false;
        };
        if let Err(e) = polled(log, message) {
            slog::info!(log, "Runner left before its claim"; "error" => %e);
            return true;
        }
    }
    false
}

/// The next job with an iteration for the runner, or the profile to take if the runner
/// `takes_profiles`, other than those `passed_over`.
fn next_eligible_job(
    conn: &mut DbConnection,
    runner_id: RunnerId,
    takes_profiles: bool,
    passed_over: &[JobId],
) -> diesel::QueryResult<Option<QueryJob>> {
    use diesel::dsl::{max, sql};
    use schema::job::dsl::{claimed, created, id, organization_id, priority, source_ip, status};

    // A job between its iterations is still Claimed or Running.
    let in_progress = status
        .eq(JobStatus::Pending)
        .or(status.eq(JobStatus::Claimed))
        .or(status.eq(JobStatus::Running));

    // Tier 1: Plus (priority >= 200) - no concurrency limit
    let tier_unlimited = priority.ge(Priority::Plus);

    // Tier 2: Free (priority 100-199) - one concurrent job per organization
    // Block a pending job if another job of the same org is Claimed or Running, and a job in
    // progress only if one of them was claimed before it, so the first claimed always goes on.
    let tier_free_eligible = priority
        .ge(Priority::Free)
        .and(priority.lt(Priority::Plus))
        .and(not(exists(
            job_org
                .filter(
                    job_org
                        .field(status)
                        .eq(JobStatus::Claimed)
                        .or(job_org.field(status).eq(JobStatus::Running)),
                )
                .filter(job_org.field(organization_id).eq(organization_id))
                .filter(job_org.field(id).ne(id))
                .filter(
                    status.eq(JobStatus::Pending).or(job_org
                        .field(claimed)
                        .assume_not_null()
                        .lt(claimed.assume_not_null())
                        .or(job_org
                            .field(claimed)
                            .assume_not_null()
                            .eq(claimed.assume_not_null())
                            .and(job_org.field(id).lt(id)))),
                ),
        )));

    // Tier 3: Unclaimed (priority < 100) - one concurrent job per source IP
    // Block as for Free, by the jobs of the same source_ip.
    let tier_unclaimed_eligible = priority.lt(Priority::Free).and(not(exists(
        job_ip
            .filter(
                job_ip
                    .field(status)
                    .eq(JobStatus::Claimed)
                    .or(job_ip.field(status).eq(JobStatus::Running)),
            )
            .filter(job_ip.field(source_ip).eq(source_ip))
            .filter(job_ip.field(id).ne(id))
            .filter(
                status.eq(JobStatus::Pending).or(job_ip
                    .field(claimed)
                    .assume_not_null()
                    .lt(claimed.assume_not_null())
                    .or(job_ip
                        .field(claimed)
                        .assume_not_null()
                        .eq(claimed.assume_not_null())
                        .and(job_ip.field(id).lt(id)))),
            ),
    )));

    // Combined eligibility: any tier condition passes
    let eligible = tier_unlimited
        .or(tier_free_eligible)
        .or(tier_unclaimed_eligible);

    // Spec filter: only claim jobs whose spec_id matches one of the runner's specs
    let spec_filter = schema::job::spec_id.eq_any(
        schema::runner_spec::table
            .filter(schema::runner_spec::runner_id.eq(runner_id))
            .select(schema::runner_spec::spec_id),
    );

    // The job still has an execution to send. `JobExecutions::step` then says whether a job with
    // its iterations done still waits for its profile.
    let has_execution_left = executions_sent().lt(sql(executions_for(takes_profiles)));
    let has_only_its_profile_left = executions_sent().ge(sql(executions_for(false)));

    // A job has at most 1 execution in flight, and nothing more is sent while one is silent.
    let none_in_flight = not(exists(
        schema::job_execution::table
            .filter(schema::job_execution::job_id.eq(id))
            .filter(schema::job_execution::status.eq_any(ExecutionStatus::IN_FLIGHT)),
    ));

    // Nothing more is sent for a job that an older server sent whole, under its own UUID.
    let not_sent_whole = not(exists(
        schema::job_execution::table
            .filter(schema::job_execution::job_id.eq(id))
            .filter(schema::job_execution::uuid.eq(schema::job::uuid)),
    ));

    // When the job's last execution went out; a job with none sorts first.
    let last_sent = schema::job_execution::table
        .filter(schema::job_execution::job_id.eq(id))
        .select(max(schema::job_execution::sent))
        .single_value();

    schema::job::table
        .filter(in_progress)
        .filter(eligible)
        .filter(spec_filter)
        .filter(has_execution_left)
        .filter(none_in_flight)
        .filter(not_sent_whole)
        .filter(id.ne_all(passed_over))
        .order((
            priority.desc(),
            has_only_its_profile_left.desc(),
            last_sent.asc(),
            created.asc(),
            id.asc(),
        ))
        .first(conn)
        .optional()
}

/// How many executions of a job were sent.
#[diesel::dsl::auto_type(no_type_alias)]
fn executions_sent() -> _ {
    schema::job_execution::table
        .filter(schema::job_execution::job_id.eq(schema::job::id))
        .count()
        .single_value()
        .assume_not_null()
}

/// The SQL count of a job's executions for a runner: its iterations, and 1 more for the profile it
/// asked for, if the runner `takes_profiles`.
const fn executions_for(takes_profiles: bool) -> &'static str {
    if takes_profiles {
        "MAX(COALESCE(json_extract(job.config, '$.iter'), 1), 1)
            + COALESCE(json_extract(job.config, '$.profile'), 0)"
    } else {
        "MAX(COALESCE(json_extract(job.config, '$.iter'), 1), 1)"
    }
}

/// Record the next iteration of `job`, or its profile, as an execution sent to the runner, and the
/// runner as the job's latest. The job's first execution claims it.
fn claim_execution(
    conn: &mut DbConnection,
    job: &QueryJob,
    iteration: usize,
    runner_key: &RunnerAuth,
    budget: Timeout,
    now: bencher_json::DateTime,
) -> diesel::QueryResult<QueryJobExecution> {
    let insert = InsertJobExecution {
        uuid: JobUuid::new(),
        job_id: job.id,
        report_id: job.report_id,
        iteration: i32::try_from(iteration).unwrap_or(i32::MAX),
        runner_id: runner_key.runner_id,
        timeout: budget,
        status: ExecutionStatus::Sent,
        sent: now,
        started: None,
        last_heartbeat: now,
    };
    diesel::insert_into(schema::job_execution::table)
        .values(&insert)
        .execute(conn)?;
    if job.status == JobStatus::Pending {
        UpdateJob::claim(runner_key.runner_id, now).execute_if_status(
            conn,
            job.id,
            JobStatus::Pending,
        )?;
    } else {
        UpdateJob {
            runner_id: Some(Some(runner_key.runner_id)),
            modified: Some(now),
            ..Default::default()
        }
        .execute(conn, job.id)?;
    }
    schema::job_execution::table
        .filter(schema::job_execution::uuid.eq(insert.uuid))
        .first(conn)
}

/// The `Job` message for 1 execution: the job's config as 1 iteration, with what is left of the
/// job's timeout as its timeout, under the execution's UUID, and with a pull token of its own. The
/// execution that takes the job's profile is marked, and declares no file, no artifact, and no
/// counts, as nothing else it leaves is kept.
fn build_claimed_job(
    context: &ApiContext,
    job: &QueryJob,
    execution: &QueryJobExecution,
    runner_key: &RunnerAuth,
    json_spec: JsonSpec,
    report: Option<ReportUuid>,
) -> Result<JsonClaimedJob, HttpError> {
    #[cfg(feature = "otel")]
    {
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobClaim);

        // Record queue duration (time from creation to claim)
        let now = context.clock.now();
        let queue_duration_secs = job.created.elapsed_secs(now);
        bencher_otel::ApiMeter::record(
            bencher_otel::ApiHistogram::JobQueueDuration(job.priority),
            queue_duration_secs,
        );
    }

    let oci_token = context
        .token_key
        .new_oci_runner(
            runner_key.runner_uuid,
            OCI_RUNNER_TOKEN_TTL,
            Some(job.config.project.to_string()),
            vec![OciAction::Pull],
        )
        .map_err(|e| {
            bencher_schema::error::internal_error(format!(
                "Failed to generate OCI runner token: {e}"
            ))
        })?;

    let artifacts = report
        .map(|report| claimed_artifacts(context, execution, report))
        .transpose()?;
    let mut config = job.config.clone();
    config.iter = Some(Iteration(1));
    config.timeout = execution.timeout;
    let is_profile = execution.is_profile(job);
    if is_profile {
        config.file_paths = None;
        config.artifact_paths = None;
        config.profile = None;
    }
    Ok(JsonClaimedJob {
        uuid: execution.uuid,
        spec: json_spec,
        config,
        oci_token,
        timeout: execution.timeout,
        created: job.created,
        artifacts,
        take_profile: is_profile.then_some(true),
    })
}

fn declares_artifacts(job: &QueryJob) -> bool {
    job.config
        .artifact_paths
        .as_ref()
        .is_some_and(|paths| !paths.is_empty())
}

/// What the execution's runner needs to upload its artifacts: a token that lasts as long as the
/// server takes the execution's result, its timeout and the grace period, since an artifact
/// uploaded later would belong to an execution whose result is discarded.
fn claimed_artifacts(
    context: &ApiContext,
    execution: &QueryJobExecution,
    report: ReportUuid,
) -> Result<JsonClaimedArtifacts, HttpError> {
    let ttl = u32::try_from(timeout_limit(
        execution.timeout,
        context.job_timeout_grace_period,
    ))
    .unwrap_or(u32::MAX);
    let token = context
        .token_key
        .new_runner_artifact(context.clock.now(), ttl, execution.uuid)
        .map_err(|e| {
            bencher_schema::error::internal_error(format!(
                "Failed to generate an artifact token: {e}"
            ))
        })?;
    Ok(JsonClaimedArtifacts {
        report,
        iteration: Iteration(u32::try_from(execution.iteration).unwrap_or_default()),
        token,
        grace_period: u32::try_from(context.job_timeout_grace_period.as_secs()).unwrap_or(u32::MAX),
    })
}

// --- Channel endpoint ---

/// Result of the executing state loop.
enum ExecuteResult {
    /// Job reached a terminal state (Completed/Failed/Canceled).
    JobDone,
    /// The runner closed the channel, so everything it sent on it before has arrived, or the job never
    /// reached the runner, so there was nothing to send.
    Closed,
    /// The connection broke or the heartbeat timed out, so what the runner sent last may be lost.
    Disconnected,
    /// The server is shutting down; close the channel so `server.close()` can complete.
    ShuttingDown,
}

/// End the server's wait on an execution whose channel ended with nothing from its runner lost: it
/// goes back to the queue if the runner never answered it, or else the runner may be back with its
/// result.
async fn end_unanswered(
    log: &slog::Logger,
    context: &ApiContext,
    execution_uuid: JobUuid,
) -> Result<(), ChannelError> {
    let returned = {
        let conn = write_conn!(context);
        // Read under the lock, since its runner may have answered it since it was sent.
        QueryJobExecution::from_uuid(conn, execution_uuid).and_then(|execution| {
            execution
                .filter(QueryJobExecution::is_unanswered)
                .map_or(Ok(false), |execution| {
                    return_to_queue(log, context, conn, &execution)
                })
        })
    };
    match returned {
        Ok(true) => return Ok(()),
        Ok(false) => {},
        Err(e) => {
            slog::error!(log, "Failed to give back an execution"; "execution" => %execution_uuid, "error" => %e);
        },
    }
    spawn_inflight_heartbeat_timeout(log, context, execution_uuid, "client close").await
}

/// [`return_execution`] under the write lock, unless its runner reported on it, though the database
/// holds no start, or its job has gone back too often.
fn return_to_queue(
    log: &slog::Logger,
    context: &ApiContext,
    conn: &mut DbConnection,
    execution: &QueryJobExecution,
) -> diesel::QueryResult<bool> {
    let job_id = execution.job_id;
    let handouts = &context.handouts;
    let left = if handouts.has_reported(execution.runner_id, execution.uuid) {
        Some("its runner reported on it, and its start is not stored")
    } else if handouts.may_return(job_id, execution.iteration) {
        None
    } else {
        Some("no runner answers its job")
    };
    if let Some(reason) = left {
        // Its runner asks for a job many times until then.
        if handouts.leaves(execution.runner_id, execution.uuid) {
            slog::warn!(log, "Leaving an execution to its deadline"; "job_id" => ?job_id, "execution" => %execution.uuid, "reason" => reason);
        }
        return Ok(false);
    }
    handouts.retain_returns(&unfinished_jobs(conn, &handouts.returned_jobs())?);
    let now = context.clock.now();
    let returned = immediate_transaction(conn, |conn| return_execution(conn, execution.uuid, now))?;
    if returned {
        handouts.returned(job_id, execution.iteration);
        context.heartbeat_tasks.cancel(&execution.id);
        slog::warn!(log, "Runner never started its execution, back to the queue"; "job_id" => ?job_id, "execution" => %execution.uuid);
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobReturn);
    }
    Ok(returned)
}

/// Spawn a heartbeat timeout for an execution whose channel ended (client disconnect, execute
/// error, or server shutdown) before it finished, so the execution in flight is not orphaned: the
/// runner can reconnect to another instance and resume within the grace period. `reason` is
/// logged for context.
async fn spawn_inflight_heartbeat_timeout(
    log: &slog::Logger,
    context: &ApiContext,
    execution_uuid: JobUuid,
    reason: &str,
) -> Result<(), ChannelError> {
    if let Some(execution) = QueryJobExecution::from_uuid(auth_conn!(context), execution_uuid)?
        && execution.status.is_in_flight()
    {
        slog::info!(log, "Channel ended ({reason}) for in-flight execution, spawning heartbeat timeout"; "job_id" => ?execution.job_id, "execution_id" => ?execution.id);
        JobTimeout {
            heartbeat: context.heartbeat_timeout,
            grace_period: context.job_timeout_grace_period,
        }
        .spawn(
            log.clone(),
            context.database.connection.clone(),
            execution.id,
            &context.heartbeat_tasks,
            context.clock.clone(),
            context.callbacks.clone(),
        );
    }
    Ok(())
}

/// Path parameters for the runner channel endpoint.
#[derive(Deserialize, JsonSchema)]
pub struct RunnerChannelParams {
    /// The slug or UUID for a runner.
    pub runner: RunnerResourceId,
}

/// Persistent WebSocket channel for runner lifecycle
///
/// ➕ Bencher Plus: Single persistent WebSocket connection for job assignment
/// and execution. Runner sends `Ready` to request a job, server pushes `Job`
/// or `NoJob`. A runner that sends `Paused` instead gets `NoJob` at the end of
/// its poll and no job. During execution, handles `Running`, `Heartbeat`,
/// `Completed`, `Failed`, and `Canceled` messages.
/// Authentication is via runner key in the Authorization header.
#[channel {
    protocol = WEBSOCKETS,
    path = "/v0/runners/{runner}/channel",
    tags = ["channel"]
}]
#[expect(
    clippy::too_many_lines,
    reason = "WebSocket handler with auth, rate limiting, and message loop"
)]
pub async fn runner_channel(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<RunnerChannelParams>,
    conn: WebsocketConnection,
) -> WebsocketChannelResult {
    let context = rqctx.context();
    let log = rqctx.log.clone();
    let path_params = path_params.into_inner();

    // Validate runner key from Authorization header
    let runner_key = RunnerAuth::from_request(&rqctx, &path_params.runner).await?;

    // Per-runner rate limiting
    #[cfg(feature = "plus")]
    context
        .rate_limiting
        .runner_request(runner_key.runner_uuid)?;

    // Upgrade to WebSocket
    let mut ws_config = WebSocketConfig::default();
    ws_config.max_message_size = Some(context.request_body_max_bytes);
    ws_config.max_frame_size = Some(context.request_body_max_bytes);
    let ws_stream = tokio_tungstenite::WebSocketStream::from_raw_socket(
        conn.into_inner(),
        Role::Server,
        Some(ws_config),
    )
    .await;

    let (mut tx, mut rx) = ws_stream.split();
    let heartbeat_timeout = context.heartbeat_timeout;
    let poll_tick = context.poll_tick;
    let shutdown = &context.shutdown;
    let channel = context.handouts.open(runner_key.runner_id);

    #[cfg(feature = "otel")]
    let mut state_guard = RunnerStateGuard::new(bencher_otel::RunnerStateKind::Idle);

    // Set when graceful shutdown is signalled so we send a Close frame after leaving the loop.
    let mut shutting_down = false;
    let mut paused = false;

    // State machine: Idle -> Executing -> Idle -> ...
    loop {
        // === IDLE STATE ===
        // Wait for Ready or Paused from runner (also handles terminal message retries)
        let (poll_timeout, claim) = match wait_for_ready(
            &log,
            context,
            channel,
            &mut tx,
            &mut rx,
            heartbeat_timeout,
            shutdown,
        )
        .await
        {
            Ok(ReadyOutcome::Ready {
                poll_timeout,
                takes_profiles,
            }) => {
                if paused {
                    paused = false;
                    slog::info!(log, "Runner pause ended");
                    #[cfg(feature = "otel")]
                    state_guard.transition(bencher_otel::RunnerStateKind::Idle);
                }
                (poll_timeout, Some(takes_profiles))
            },
            Ok(ReadyOutcome::Paused(pause)) => {
                if !paused {
                    paused = true;
                    slog::info!(log, "Runner pause began"; "reasons" => ?pause.reasons, "since" => %pause.since);
                    #[cfg(feature = "otel")]
                    {
                        state_guard.transition(bencher_otel::RunnerStateKind::Paused);
                        count_pause(&pause.reasons);
                    }
                }
                (poll_timeout_secs(pause.ready.poll_timeout), None)
            },
            Ok(ReadyOutcome::UpdateSent) => {
                #[cfg(feature = "otel")]
                state_guard.transition(bencher_otel::RunnerStateKind::Updating);
                break;
            },
            Ok(ReadyOutcome::ShuttingDown) => {
                shutting_down = true;
                break;
            },
            Err(_) => {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerDisconnect);
                break;
            },
        };

        let deadline = tokio::time::Instant::now() + poll_tick.saturating_mul(poll_timeout);

        // Poll for a job, or hold a paused runner's poll, checking for WS disconnect between polls
        let claimed_job = if let Some(takes_profiles) = claim {
            poll_for_job(
                &log,
                Claimant {
                    context,
                    runner_key: &runner_key,
                    channel,
                    takes_profiles,
                },
                deadline,
                &mut tx,
                &mut rx,
                shutdown,
            )
            .await
        } else {
            hold_for_poll(&log, deadline, poll_tick, &mut tx, &mut rx, shutdown).await
        };

        match claimed_job {
            Ok(PollOutcome::Claimed(claimed)) => {
                let execution = claimed.execution.clone();

                // === EXECUTING STATE ===
                #[cfg(feature = "otel")]
                state_guard.transition(bencher_otel::RunnerStateKind::Executing);

                let executed =
                    send_and_execute(&log, context, *claimed, &runner_key, &mut tx, &mut rx);
                match executed.await {
                    Ok(ExecuteResult::JobDone) => {
                        #[cfg(feature = "otel")]
                        state_guard.transition(bencher_otel::RunnerStateKind::Idle);
                    },
                    Ok(ExecuteResult::Closed) => {
                        #[cfg(feature = "otel")]
                        bencher_otel::ApiMeter::increment(
                            bencher_otel::ApiCounter::RunnerDisconnect,
                        );
                        end_unanswered(&log, context, execution.uuid).await?;
                        break;
                    },
                    Ok(ExecuteResult::Disconnected) => {
                        #[cfg(feature = "otel")]
                        bencher_otel::ApiMeter::increment(
                            bencher_otel::ApiCounter::RunnerDisconnect,
                        );
                        spawn_inflight_heartbeat_timeout(
                            &log,
                            context,
                            execution.uuid,
                            "client disconnect",
                        )
                        .await?;
                        break;
                    },
                    Ok(ExecuteResult::ShuttingDown) => {
                        // Server shutting down mid-job: leave the job Running and close the channel.
                        // Unlike the disconnect branch we do NOT spawn a heartbeat timeout here: the
                        // process is exiting, so the runtime would abort that task before it could
                        // fire. Recovery is resume-on-another-instance: the runner reconnects and
                        // re-sends its terminal result (`wait_for_ready` handles the retry), with
                        // billing continuing from the persisted `last_billed_minute` watermark.
                        shutting_down = true;
                        break;
                    },
                    Err(e) => {
                        #[cfg(feature = "otel")]
                        bencher_otel::ApiMeter::increment(
                            bencher_otel::ApiCounter::RunnerDisconnect,
                        );
                        slog::error!(log, "Execute loop error"; "error" => %e, "job_id" => ?execution.job_id);
                        spawn_inflight_heartbeat_timeout(
                            &log,
                            context,
                            execution.uuid,
                            "execute error",
                        )
                        .await?;
                        break;
                    },
                }
            },
            Ok(PollOutcome::Deadline) => {
                // No job available, send NoJob and stay in Idle
                let text = serde_json::to_string(&ServerMessage::NoJob)
                    .map_err(|e| bencher_schema::error::internal_error(e.to_string()))?;
                if tx.send(Message::Text(text.into())).await.is_err() {
                    #[cfg(feature = "otel")]
                    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerDisconnect);
                    break;
                }
            },
            Ok(PollOutcome::ShuttingDown) => {
                shutting_down = true;
                break;
            },
            Err(_) => {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerDisconnect);
                break;
            },
        }
    }

    // Tell the runner we're going away so it reconnects to the next instance, then return so
    // `server.close()` can complete instead of hanging on this persistent connection.
    if shutting_down {
        slog::info!(log, "Closing runner channel for server shutdown");
        let close_frame = CloseFrame {
            code: CloseCode::Away,
            reason: "server shutting down".into(),
        };
        drop(tx.send(Message::Close(Some(close_frame))).await);
    }

    Ok(())
}

/// Send the runner the execution it claimed, and handle its messages until the execution or the channel
/// ends.
async fn send_and_execute<S, R>(
    log: &slog::Logger,
    context: &ApiContext,
    claimed: Claimed,
    runner_key: &RunnerAuth,
    tx: &mut S,
    rx: &mut R,
) -> Result<ExecuteResult, ChannelError>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let Claimed {
        job,
        execution,
        spec,
        report,
    } = claimed;
    let sent = match build_claimed_job(context, &job, &execution, runner_key, spec, report) {
        Ok(message) => send_job(tx, message).await,
        Err(e) => Err(e.into()),
    };
    if let Err(e) = sent {
        slog::warn!(log, "Failed to send the job"; "error" => %e, "job_id" => ?job.id);
        return Ok(ExecuteResult::Closed);
    }
    execute_loop(
        log,
        context,
        &execution,
        tx,
        rx,
        context.heartbeat_timeout,
        &context.shutdown,
    )
    .await
}

async fn send_job<S>(tx: &mut S, message: JsonClaimedJob) -> Result<(), ChannelError>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let text = serde_json::to_string(&ServerMessage::Job(Box::new(message)))?;
    tx.send(Message::Text(text.into())).await?;
    Ok(())
}

/// Close a channel whose runner's key changed or whose runner was archived since it opened.
async fn close_revoked<S>(log: &slog::Logger, tx: &mut S)
where
    S: futures::Sink<Message> + Unpin,
{
    slog::info!(
        log,
        "Closing runner channel for a key that changed or an archived runner"
    );
    let close_frame = CloseFrame {
        code: CloseCode::Policy,
        reason: "runner key no longer valid".into(),
    };
    drop(tx.send(Message::Close(Some(close_frame))).await);
}

/// Outcome of waiting for a `RunnerMessage::Ready` or `RunnerMessage::Paused` message.
enum ReadyOutcome {
    /// Runner version matches; proceed with job polling.
    Ready {
        poll_timeout: u32,
        /// Whether the runner may be sent the execution that takes a job's profile.
        takes_profiles: bool,
    },
    /// Runner version matches but the runner is paused; hold its poll without claiming.
    Paused(Box<JsonPaused>),
    /// Runner version is outdated; `Update` message was sent.
    UpdateSent,
    /// The server is shutting down; close the channel so `server.close()` can complete.
    ShuttingDown,
}

#[cfg(feature = "otel")]
struct RunnerStateGuard {
    state: bencher_otel::RunnerStateKind,
}

#[cfg(feature = "otel")]
impl RunnerStateGuard {
    fn new(state: bencher_otel::RunnerStateKind) -> Self {
        bencher_otel::ApiMeter::up(bencher_otel::ApiGauge::RunnerState(state));
        Self { state }
    }

    fn transition(&mut self, new_state: bencher_otel::RunnerStateKind) {
        bencher_otel::ApiMeter::down(bencher_otel::ApiGauge::RunnerState(self.state));
        self.state = new_state;
        bencher_otel::ApiMeter::up(bencher_otel::ApiGauge::RunnerState(self.state));
    }
}

#[cfg(feature = "otel")]
impl Drop for RunnerStateGuard {
    fn drop(&mut self) {
        bencher_otel::ApiMeter::down(bencher_otel::ApiGauge::RunnerState(self.state));
    }
}

/// Count a pause that began, once per reason kind.
#[cfg(feature = "otel")]
fn count_pause(reasons: &[PauseReason]) {
    let mut kinds = Vec::with_capacity(reasons.len());
    for reason in reasons {
        let kind = match reason {
            PauseReason::Raid { .. } => bencher_otel::PauseReasonKind::Raid,
            PauseReason::Maintenance { .. } => bencher_otel::PauseReasonKind::Maintenance,
            PauseReason::Other => bencher_otel::PauseReasonKind::Other,
        };
        if !kinds.contains(&kind) {
            kinds.push(kind);
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerPause(kind));
        }
    }
}

const MAX_CHECKSUM_RESPONSE_BYTES: usize = 1024;

/// Fetch the SHA-256 checksum for a runner binary from its companion `.sha256` file.
async fn fetch_runner_checksum(binary_url: url::Url) -> Result<bencher_json::Sha256, ChannelError> {
    let checksum_url = format!("{binary_url}.sha256");
    let response = reqwest::get(&checksum_url)
        .await
        .map_err(ChannelError::UpdateHttp)?;
    if !response.status().is_success() {
        return Err(ChannelError::UpdateHttpStatus(response.status()));
    }
    let bytes = response.bytes().await.map_err(ChannelError::UpdateHttp)?;
    if bytes.len() > MAX_CHECKSUM_RESPONSE_BYTES {
        return Err(ChannelError::UpdateChecksumTooLarge(bytes.len()));
    }
    let body = std::str::from_utf8(&bytes).map_err(ChannelError::UpdateChecksumUtf8)?;
    let hex = body
        .split_whitespace()
        .next()
        .ok_or(ChannelError::UpdateEmptyChecksum)?;
    hex.parse().map_err(ChannelError::UpdateChecksum)
}

/// Wait for a `RunnerMessage::Ready` or `RunnerMessage::Paused` message, returning the poll timeout.
///
/// If the runner's version does not match the server's version, sends a
/// `ServerMessage::Update` with the download URL and checksum, then returns
/// `ReadyOutcome::UpdateSent`.
///
/// Also handles terminal messages (Completed/Failed/Canceled) during Idle state,
/// which occur when a runner reconnects with a pending result that wasn't acknowledged.
/// Returns an error on Close, disconnect, or if the runner stays silent longer
/// than `idle_timeout`. Any frame breaks the silence, since a runner that measures
/// its empty VMs before its next `Ready` sends only pings.
async fn wait_for_ready<S, R>(
    log: &slog::Logger,
    context: &ApiContext,
    channel: RunnerChannel,
    tx: &mut S,
    rx: &mut R,
    idle_timeout: Duration,
    shutdown: &CancellationToken,
) -> Result<ReadyOutcome, ChannelError>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let msg = match shutdown
            .run_until_cancelled(tokio::time::timeout(idle_timeout, rx.next()))
            .await
        {
            None => return Ok(ReadyOutcome::ShuttingDown),
            Some(Ok(Some(msg))) => msg,
            Some(Ok(None)) => {
                return Err(ChannelError::WebSocket(
                    tokio_tungstenite::tungstenite::Error::ConnectionClosed,
                ));
            },
            Some(Err(_elapsed)) => {
                slog::warn!(log, "Idle timeout waiting for Ready message");
                return Err(ChannelError::WebSocket(
                    tokio_tungstenite::tungstenite::Error::ConnectionClosed,
                ));
            },
        };

        let msg = match msg {
            Ok(msg) => msg,
            Err(e) => {
                if let Some(max_size) = refused_by_size(&e) {
                    Box::pin(handle_idle_refusal(log, context, channel, max_size)).await?;
                }
                return Err(e.into());
            },
        };

        match msg {
            Message::Text(text) => {
                let Unquoted::<RunnerMessage>(runner_msg) = serde_json::from_str(&text)?;
                match runner_msg {
                    RunnerMessage::Ready(ready) => {
                        record_status(log, context, channel, RunnerReport::ready(&ready)).await;
                        // Boxed to keep the long-lived `runner_channel` future small;
                        // this runs once per poll cycle, so the allocation is cheap.
                        return Box::pin(handle_ready(
                            log,
                            &context.runner_update,
                            &context.clock,
                            tx,
                            ready.poll_timeout,
                            ready.runner.as_ref(),
                            fetch_runner_checksum,
                        ))
                        .await;
                    },
                    RunnerMessage::Paused(paused) => {
                        record_status(log, context, channel, RunnerReport::paused(&paused)).await;
                        return Box::pin(handle_paused(
                            log,
                            &context.runner_update,
                            &context.clock,
                            tx,
                            paused,
                            fetch_runner_checksum,
                        ))
                        .await;
                    },
                    terminal_msg @ (RunnerMessage::Completed { .. }
                    | RunnerMessage::Failed { .. }
                    | RunnerMessage::Canceled { .. }) => {
                        // Boxed to keep the long-lived `runner_channel` future small;
                        // reconnect retries are rare, so the allocation is cheap.
                        Box::pin(handle_idle_terminal(
                            log,
                            context,
                            channel.runner_id(),
                            tx,
                            terminal_msg,
                        ))
                        .await?;
                    },
                    RunnerMessage::Running | RunnerMessage::Heartbeat => {
                        slog::warn!(log, "Unexpected message in Idle state, expected Ready"; "runner_msg" => ?runner_msg);
                    },
                }
            },
            Message::Close(_) => {
                slog::info!(log, "Channel closed by client during Idle");
                return Err(ChannelError::WebSocket(
                    tokio_tungstenite::tungstenite::Error::ConnectionClosed,
                ));
            },
            Message::Ping(data) => {
                if let Err(e) = tx.send(Message::Pong(data)).await {
                    slog::warn!(log, "Failed to send pong"; "error" => %e);
                }
            },
            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {},
        }
    }
}

/// Note that the runner is alive, store its status if it changed, give back what it was sent and
/// never answered, and mail admins about news, without failing the channel.
///
/// A runner that says `Ready` or `Paused` no longer has what it was sent on an older channel: it never
/// read it, was killed while it ran it, or gave up on sending its result. An execution that this server
/// never heard of from the runner goes back, though it may have run in part.
async fn record_status(
    log: &slog::Logger,
    context: &ApiContext,
    channel: RunnerChannel,
    report: RunnerReport,
) {
    let runner_id = channel.runner_id();
    let now = context.clock.now();
    let change = {
        let conn = write_conn!(context);
        if let Err(e) = QueryRunner::record_heartbeat(conn, runner_id, now) {
            slog::warn!(log, "Failed to record runner heartbeat"; "error" => %e);
        }
        if context.handouts.speaks(channel)
            && let Err(e) = return_unanswered(log, context, conn, runner_id)
        {
            slog::error!(log, "Failed to give back what the runner never answered"; "error" => %e);
        }
        QueryRunnerStatus::record(conn, runner_id, report, now)
    };
    match change {
        Ok(Some(change)) => {
            slog::info!(log, "Runner status changed"; "availability" => ?change.new.availability, "health" => ?change.new.health.as_ref().map(|health| &health.0.state));
            if let Err(e) = notify_admins(log, context, runner_id, &change).await {
                slog::warn!(log, "Failed to mail admins about a runner status change"; "error" => %e);
            }
        },
        Ok(None) => {},
        Err(e) => slog::warn!(log, "Failed to record runner status"; "error" => %e),
    }
}

/// Give back each execution that the runner was sent and never answered.
fn return_unanswered(
    log: &slog::Logger,
    context: &ApiContext,
    conn: &mut DbConnection,
    runner_id: RunnerId,
) -> diesel::QueryResult<()> {
    let executions = unanswered_executions(conn, runner_id)?;
    let unanswered: Vec<JobUuid> = executions.iter().map(|execution| execution.uuid).collect();
    context.handouts.retain_unanswered(runner_id, &unanswered);
    for execution in executions {
        return_to_queue(log, context, conn, &execution)?;
    }
    Ok(())
}

async fn notify_admins(
    log: &slog::Logger,
    context: &ApiContext,
    runner_id: RunnerId,
    change: &StatusChange,
) -> Result<(), HttpError> {
    let conn = auth_conn!(context);
    let runner = QueryRunner::get(conn, runner_id)?;
    change.notify(log, conn, &context.messenger, runner.name.as_ref())
}

/// Handle a terminal message (Completed/Failed/Canceled) received during Idle,
/// which occurs when a runner reconnects with a pending result that was not acknowledged.
/// The message names its execution, which lands the result on its own iteration even after the
/// job's next execution went out, to this runner or another.
async fn handle_idle_terminal<S>(
    log: &slog::Logger,
    context: &ApiContext,
    runner_id: RunnerId,
    tx: &mut S,
    terminal_msg: RunnerMessage,
) -> Result<(), ChannelError>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let (execution_uuid, result) = match terminal_msg {
        RunnerMessage::Completed {
            job: execution_uuid,
            results,
        } => {
            slog::info!(log, "Received Completed during Idle (retry after reconnect)"; "job_uuid" => %execution_uuid);
            (execution_uuid, RunResult::Completed(results))
        },
        RunnerMessage::Failed {
            job: execution_uuid,
            results,
            error,
            error_code,
        } => {
            slog::info!(log, "Received Failed during Idle (retry after reconnect)"; "job_uuid" => %execution_uuid, "error" => &error);
            let result = RunResult::Failed {
                results,
                error,
                error_code,
            };
            (execution_uuid, result)
        },
        RunnerMessage::Canceled {
            job: execution_uuid,
        } => {
            slog::info!(log, "Received Canceled during Idle (retry after reconnect)"; "job_uuid" => %execution_uuid);
            (execution_uuid, RunResult::Canceled)
        },
        // Non-terminal messages are never passed in by the caller.
        RunnerMessage::Ready(_)
        | RunnerMessage::Paused(_)
        | RunnerMessage::Running
        | RunnerMessage::Heartbeat => {
            return Ok(());
        },
    };

    context.handouts.reports(runner_id, execution_uuid);
    if let Some(execution) =
        lookup_runner_execution(log, context, runner_id, execution_uuid).await?
    {
        handle_result(log, context, &execution, result).await?;
        bill_final_minutes(log, context, &execution, &mut BillingState::new()).await;
    }

    let ack = serde_json::to_string(&ServerMessage::Ack {
        job: Some(execution_uuid),
    })?;
    tx.send(Message::Text(ack.into())).await?;
    Ok(())
}

/// Handle a result that is refused by its size during Idle, as the one of a job during which the
/// server restarted. A runner that owes a result asks for no job, so it is the result of the newest
/// execution that it was sent, if it was not sent one on a newer channel since.
async fn handle_idle_refusal(
    log: &slog::Logger,
    context: &ApiContext,
    channel: RunnerChannel,
    max_size: usize,
) -> Result<(), ChannelError> {
    let newest = schema::job_execution::table
        .filter(schema::job_execution::runner_id.eq(channel.runner_id()))
        .order(schema::job_execution::id.desc())
        .first::<QueryJobExecution>(auth_conn!(context))
        .optional()?;
    // Looked at after the read, so no execution that goes out in between is taken for the newest.
    if let Some(execution) = newest
        && context.handouts.is_heard(channel)
    {
        slog::info!(log, "Refused a result by its size during Idle"; "execution" => %execution.uuid);
        fail_refused(log, context, &execution, max_size, &mut BillingState::new()).await?;
    }
    Ok(())
}

/// The display version sent with canary channel updates; convergence is checksum-based.
const CANARY_UPDATE_VERSION: &str = "canary";

/// Check whether the runner should self-update, per its update channel.
///
/// If runner metadata is absent (or the runner is not on Linux), skips auto-update
/// and returns `ReadyOutcome::Ready` with the poll timeout.
/// On the stable channel, the runner is up to date when its version matches the
/// server version. On the canary channel, the runner is up to date when its
/// self-reported binary checksum matches the published canary channel checksum.
/// If an update is due, sends `ServerMessage::Update` with the download URL and
/// checksum, then returns `ReadyOutcome::UpdateSent`.
///
/// A failure to fetch the published checksum skips the update (with a warning
/// and an adverse event counter) rather than erroring the channel: the runner
/// stays on its current version and the check retries at its next `Ready`.
async fn handle_ready<S, F, Fut>(
    log: &slog::Logger,
    runner_update: &bencher_schema::context::RunnerUpdate,
    clock: &bencher_json::Clock,
    tx: &mut S,
    poll_timeout: Option<bencher_json::PollTimeout>,
    runner: Option<&bencher_json::runner::JsonRunnerMetadata>,
    fetch_checksum: F,
) -> Result<ReadyOutcome, ChannelError>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    F: Fn(url::Url) -> Fut,
    Fut: Future<Output = Result<bencher_json::Sha256, ChannelError>>,
{
    let poll_timeout = poll_timeout_secs(poll_timeout);

    let Some(runner) = runner else {
        slog::info!(log, "Runner ready (no metadata, skipping auto-update)");
        return Ok(ReadyOutcome::Ready {
            poll_timeout,
            takes_profiles: takes_profiles(None),
        });
    };

    slog::info!(log, "Runner ready"; "os" => %runner.os, "arch" => %runner.arch, "version" => &runner.version, "channel" => %runner.channel.unwrap_or_default(), "server_version" => bencher_json::BENCHER_API_VERSION);

    Ok(
        if send_update(log, runner_update, clock, tx, runner, &fetch_checksum).await? {
            ReadyOutcome::UpdateSent
        } else {
            ReadyOutcome::Ready {
                poll_timeout,
                takes_profiles: takes_profiles(Some(runner)),
            }
        },
    )
}

/// Run the same update check as `handle_ready` for a paused runner, which then gets no job.
async fn handle_paused<S, F, Fut>(
    log: &slog::Logger,
    runner_update: &bencher_schema::context::RunnerUpdate,
    clock: &bencher_json::Clock,
    tx: &mut S,
    mut paused: JsonPaused,
    fetch_checksum: F,
) -> Result<ReadyOutcome, ChannelError>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    F: Fn(url::Url) -> Fut,
    Fut: Future<Output = Result<bencher_json::Sha256, ChannelError>>,
{
    paused.reasons.truncate(MAX_PAUSE_REASONS);
    for reason in &mut paused.reasons {
        reason.cap();
    }
    slog::debug!(log, "Runner paused"; "reasons" => ?paused.reasons, "since" => %paused.since);

    if let Some(runner) = &paused.ready.runner
        && send_update(log, runner_update, clock, tx, runner, &fetch_checksum).await?
    {
        return Ok(ReadyOutcome::UpdateSent);
    }
    Ok(ReadyOutcome::Paused(Box::new(paused)))
}

/// The first runner version that takes profiles.
const PROFILE_VERSION: semver::Version = semver::Version::new(0, 6, 22);

/// Whether the runner's version takes profiles, so an older one never runs a job's image again for
/// nothing. A runner that does not say its version, as one started with `--no-auto-update` does
/// not, takes none.
///
/// A canary build carries the version of the release before it, so one of the server's own version
/// may take profiles, which its version alone does not say. One built before runners took them
/// updates itself before it gets here, unless its checksum, or the published one, is unknown. It then
/// ignores the marker and runs the image for nothing, which costs the job only its profile.
fn takes_profiles(runner: Option<&bencher_json::runner::JsonRunnerMetadata>) -> bool {
    let Some(runner) = runner else {
        return false;
    };
    let is_servers_canary = runner.channel == Some(bencher_json::UpdateChannel::Canary)
        && runner.version == bencher_json::BENCHER_API_VERSION;
    is_servers_canary
        || semver::Version::parse(&runner.version).is_ok_and(|version| version >= PROFILE_VERSION)
}

fn poll_timeout_secs(poll_timeout: Option<bencher_json::PollTimeout>) -> u32 {
    poll_timeout.map_or(DEFAULT_POLL_TIMEOUT, u32::from)
}

/// Send `ServerMessage::Update` if the runner is due one, and return whether it was sent.
async fn send_update<S, F, Fut>(
    log: &slog::Logger,
    runner_update: &bencher_schema::context::RunnerUpdate,
    clock: &bencher_json::Clock,
    tx: &mut S,
    runner: &bencher_json::runner::JsonRunnerMetadata,
    fetch_checksum: &F,
) -> Result<bool, ChannelError>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    F: Fn(url::Url) -> Fut,
    Fut: Future<Output = Result<bencher_json::Sha256, ChannelError>>,
{
    if runner.os != bencher_json::OperatingSystem::Linux {
        return Ok(false);
    }

    let channel = runner.channel.unwrap_or_default();
    let update = match channel {
        bencher_json::UpdateChannel::Stable => {
            stable_update(
                log,
                runner_update,
                runner,
                bencher_json::BENCHER_API_VERSION,
                fetch_checksum,
            )
            .await?
        },
        bencher_json::UpdateChannel::Canary => {
            canary_update(log, runner_update, clock, runner, fetch_checksum).await?
        },
    };

    let Some(update) = update else {
        return Ok(false);
    };

    let text = serde_json::to_string(&update)?;
    tx.send(Message::Text(text.into())).await?;

    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerSelfUpdateSent(
        update_channel_kind(channel),
    ));

    Ok(true)
}

/// Stable channel: update when the runner version differs from the server version,
/// targeting the versioned GitHub Release.
///
/// The published checksum is deliberately not cached (unlike the canary channel):
/// it is only fetched while a stale runner has not yet updated, which is rare
/// and self-limiting.
async fn stable_update<F, Fut>(
    log: &slog::Logger,
    runner_update: &bencher_schema::context::RunnerUpdate,
    runner: &bencher_json::runner::JsonRunnerMetadata,
    server_version: &str,
    fetch_checksum: &F,
) -> Result<Option<ServerMessage>, ChannelError>
where
    F: Fn(url::Url) -> Fut,
    Fut: Future<Output = Result<bencher_json::Sha256, ChannelError>>,
{
    if runner.version == server_version {
        return Ok(None);
    }

    let url = runner_update
        .stable_url(server_version, runner.arch)
        .map_err(ChannelError::UpdateUrl)?;
    let checksum = match fetch_checksum(url.clone()).await {
        Ok(checksum) => checksum,
        Err(e) => {
            slog::warn!(log, "Failed to fetch stable runner checksum, skipping update"; "url" => %url, "error" => %e);
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(
                bencher_otel::ApiCounter::RunnerSelfUpdateCheckFailed(
                    bencher_otel::UpdateChannelKind::Stable,
                ),
            );
            return Ok(None);
        },
    };

    slog::info!(log, "Runner version mismatch, sending update"; "runner" => &runner.version, "server" => server_version);
    Ok(Some(ServerMessage::Update {
        version: server_version.to_owned(),
        url,
        checksum,
    }))
}

/// Canary channel: update when the runner's self-reported binary checksum differs
/// from the published rolling canary channel checksum (TTL-cached per architecture).
async fn canary_update<F, Fut>(
    log: &slog::Logger,
    runner_update: &bencher_schema::context::RunnerUpdate,
    clock: &bencher_json::Clock,
    runner: &bencher_json::runner::JsonRunnerMetadata,
    fetch_checksum: &F,
) -> Result<Option<ServerMessage>, ChannelError>
where
    F: Fn(url::Url) -> Fut,
    Fut: Future<Output = Result<bencher_json::Sha256, ChannelError>>,
{
    let Some(runner_checksum) = &runner.checksum else {
        slog::warn!(
            log,
            "Canary channel runner reported no checksum, skipping auto-update"
        );
        return Ok(None);
    };

    let url = runner_update
        .canary_url(runner.arch)
        .map_err(ChannelError::UpdateUrl)?;

    let published = if let Some(cached) = runner_update.cached_canary_checksum(clock, runner.arch) {
        cached
    } else {
        match fetch_checksum(url.clone()).await {
            Ok(checksum) => {
                runner_update.store_canary_checksum(clock, runner.arch, checksum.clone());
                checksum
            },
            Err(e) => {
                slog::warn!(log, "Failed to fetch canary runner checksum, skipping update"; "url" => %url, "error" => %e);
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(
                    bencher_otel::ApiCounter::RunnerSelfUpdateCheckFailed(
                        bencher_otel::UpdateChannelKind::Canary,
                    ),
                );
                return Ok(None);
            },
        }
    };

    if published == *runner_checksum {
        return Ok(None);
    }

    slog::info!(log, "Canary channel runner checksum mismatch, sending update"; "runner" => %runner_checksum, "published" => %published);
    Ok(Some(ServerMessage::Update {
        version: CANARY_UPDATE_VERSION.to_owned(),
        url,
        checksum: published,
    }))
}

#[cfg(feature = "otel")]
fn update_channel_kind(channel: bencher_json::UpdateChannel) -> bencher_otel::UpdateChannelKind {
    match channel {
        bencher_json::UpdateChannel::Stable => bencher_otel::UpdateChannelKind::Stable,
        bencher_json::UpdateChannel::Canary => bencher_otel::UpdateChannelKind::Canary,
    }
}

/// Look up an execution by UUID and verify it was sent to the given runner.
///
/// Returns `Ok(Some(execution))` if found and sent to this runner,
/// `Ok(None)` if not found or sent to a different runner (with a warning log).
async fn lookup_runner_execution(
    log: &slog::Logger,
    context: &ApiContext,
    runner_id: RunnerId,
    execution_uuid: JobUuid,
) -> Result<Option<QueryJobExecution>, ChannelError> {
    let Some(execution) = QueryJobExecution::from_uuid(auth_conn!(context), execution_uuid)? else {
        slog::warn!(log, "Terminal message for unknown job during Idle"; "job_uuid" => %execution_uuid);
        return Ok(None);
    };

    if execution.runner_id != runner_id {
        slog::warn!(log, "Terminal message for job not owned by this runner"; "job_uuid" => %execution_uuid);
        return Ok(None);
    }

    Ok(Some(execution))
}

/// Outcome of polling for a job during the idle state.
enum PollOutcome {
    /// An execution of a job was claimed for this runner.
    Claimed(Box<Claimed>),
    /// The poll deadline elapsed without claiming a job.
    Deadline,
    /// The server is shutting down; close the channel so `server.close()` can complete.
    ShuttingDown,
}

/// A runner that polls for a job.
#[derive(Clone, Copy)]
struct Claimant<'a> {
    context: &'a ApiContext,
    runner_key: &'a RunnerAuth,
    channel: RunnerChannel,
    takes_profiles: bool,
}

/// Poll for a job, checking for WS disconnect between polls.
///
/// Returns `Ok(PollOutcome::Claimed)` if claimed, `Ok(PollOutcome::Deadline)` if the deadline
/// expired, `Ok(PollOutcome::ShuttingDown)` if the server is shutting down, or `Err` on WS disconnect
/// or, having closed the channel, for a runner whose key changed or that was archived.
async fn poll_for_job<S, R>(
    log: &slog::Logger,
    claimant: Claimant<'_>,
    deadline: tokio::time::Instant,
    tx: &mut S,
    rx: &mut R,
    shutdown: &CancellationToken,
) -> Result<PollOutcome, ChannelError>
where
    S: futures::Sink<Message> + Unpin,
    R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    poll_until(
        log,
        Some(claimant),
        deadline,
        claimant.context.poll_tick,
        tx,
        rx,
        shutdown,
    )
    .await
}

/// Hold a paused runner's poll until the deadline as `poll_for_job` would, but never claim a job.
async fn hold_for_poll<S, R>(
    log: &slog::Logger,
    deadline: tokio::time::Instant,
    interval: Duration,
    tx: &mut S,
    rx: &mut R,
    shutdown: &CancellationToken,
) -> Result<PollOutcome, ChannelError>
where
    S: futures::Sink<Message> + Unpin,
    R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    poll_until(log, None, deadline, interval, tx, rx, shutdown).await
}

/// Until the deadline, try to claim a job for the claimant, if there is one, every `interval`.
async fn poll_until<S, R>(
    log: &slog::Logger,
    claimant: Option<Claimant<'_>>,
    deadline: tokio::time::Instant,
    interval: Duration,
    tx: &mut S,
    rx: &mut R,
    shutdown: &CancellationToken,
) -> Result<PollOutcome, ChannelError>
where
    S: futures::Sink<Message> + Unpin,
    R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        if let Some(claimant) = claimant {
            match try_claim_job(log, claimant, rx).await {
                Ok(Claim::Execution(claimed)) => return Ok(PollOutcome::Claimed(claimed)),
                Ok(Claim::Revoked) => {
                    close_revoked(log, tx).await;
                    return Err(ChannelError::Revoked);
                },
                Ok(Claim::Left) => {
                    return Err(ChannelError::WebSocket(
                        tokio_tungstenite::tungstenite::Error::ConnectionClosed,
                    ));
                },
                Ok(Claim::NoJob) => {},
                Err(e) => {
                    slog::error!(log, "Error claiming job"; "error" => %e);
                    // Continue polling: transient DB errors shouldn't break the channel
                },
            }
        }

        if tokio::time::Instant::now() >= deadline {
            return Ok(PollOutcome::Deadline);
        }

        // Wait the interval, but check the WS for disconnect and the server for shutdown
        match shutdown
            .run_until_cancelled(tokio::time::timeout(interval, rx.next()))
            .await
        {
            None => return Ok(PollOutcome::ShuttingDown),
            Some(Ok(Some(Ok(Message::Ping(data))))) => {
                if tx.send(Message::Pong(data)).await.is_err() {
                    slog::warn!(log, "Failed to send pong during polling");
                }
            },
            Some(Ok(message)) => polled(log, message)?,
            Some(Err(_elapsed)) => {},
        }
    }
}

/// Pass over what a runner sends while its poll is held, or fail once it has left the channel. The
/// WebSocket itself answers a `Ping`.
fn polled(
    log: &slog::Logger,
    message: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
) -> Result<(), ChannelError> {
    match message.transpose()? {
        None | Some(Message::Close(_)) => {
            return Err(ChannelError::WebSocket(
                tokio_tungstenite::tungstenite::Error::ConnectionClosed,
            ));
        },
        Some(Message::Text(text)) => {
            slog::warn!(log, "Unexpected text message during polling"; "len" => text.len());
        },
        Some(Message::Binary(data)) => {
            slog::warn!(log, "Unexpected binary message during polling"; "len" => data.len());
        },
        Some(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {},
    }
    Ok(())
}

/// Run an execution on the channel: handle messages until terminal or disconnect.
///
/// Similar to the per-job WS handler but does not send close frames on terminal
/// messages: the connection stays open for the next execution.
async fn execute_loop<S, R>(
    log: &slog::Logger,
    context: &ApiContext,
    execution: &QueryJobExecution,
    tx: &mut S,
    rx: &mut R,
    heartbeat_timeout: Duration,
    shutdown: &CancellationToken,
) -> Result<ExecuteResult, ChannelError>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut last_heartbeat = tokio::time::Instant::now();
    let mut billing_state = BillingState::new();

    loop {
        let remaining = heartbeat_timeout
            .checked_sub(last_heartbeat.elapsed())
            .unwrap_or(Duration::ZERO);

        let msg_result = match shutdown
            .run_until_cancelled(tokio::time::timeout(remaining, rx.next()))
            .await
        {
            None => {
                // Server shutting down: return promptly. Unlike the disconnect and timeout branches,
                // we deliberately do NOT call `bill_final_minutes` here: it awaits a Stripe call, and
                // the whole point of this cancellation path is to drain `server.close()` fast (a slow
                // Stripe round-trip would risk the SIGKILL-before-save hang this fix prevents). The job
                // resumes on another instance, which re-bills the elapsed minutes from the persisted
                // `last_billed_minute` watermark (`BillingDelta` is job-age-based).
                return Ok(ExecuteResult::ShuttingDown);
            },
            Some(Ok(Some(msg_result))) => msg_result,
            Some(Ok(None)) => {
                // Stream ended (client disconnected) — best-effort bill any remaining partial minute
                bill_final_minutes(log, context, execution, &mut billing_state).await;
                return Ok(ExecuteResult::Disconnected);
            },
            Some(Err(_elapsed)) => {
                // Heartbeat timeout — best-effort bill any remaining partial minute before marking job
                bill_final_minutes(log, context, execution, &mut billing_state).await;
                let reason = handle_timeout(log, context, execution.uuid).await?;
                let reason_json = serde_json::to_string(&reason)?;
                let close_frame = CloseFrame {
                    code: CloseCode::Normal,
                    reason: reason_json.into(),
                };
                drop(tx.send(Message::Close(Some(close_frame))).await);
                return Ok(ExecuteResult::Disconnected);
            },
        };

        let msg = match msg_result {
            Ok(msg) => msg,
            Err(e) => {
                slog::warn!(log, "WebSocket error during execution"; "error" => %e);
                if let Some(max_size) = refused_by_size(&e) {
                    fail_refused(log, context, execution, max_size, &mut billing_state).await?;
                } else {
                    bill_final_minutes(log, context, execution, &mut billing_state).await;
                }
                return Ok(ExecuteResult::Disconnected);
            },
        };

        match msg {
            Message::Text(text) => {
                let Unquoted::<RunnerMessage>(runner_msg) = match serde_json::from_str(&text) {
                    Ok(msg) => msg,
                    Err(e) => {
                        slog::warn!(log, "Invalid message"; "error" => %e, "bytes" => text.len());
                        // Do NOT reset heartbeat for invalid JSON
                        continue;
                    },
                };

                // Reset heartbeat on valid protocol messages, but NOT on
                // spurious Ready or Paused messages: a misbehaving runner could send
                // them periodically to keep the heartbeat alive indefinitely.
                let is_idle = matches!(
                    runner_msg,
                    RunnerMessage::Ready(_) | RunnerMessage::Paused(_)
                );
                if !is_idle {
                    context
                        .handouts
                        .reports(execution.runner_id, execution.uuid);
                }

                let (response, close_reason) =
                    handle_runner_message(log, context, execution, runner_msg, &mut billing_state)
                        .await?;

                if !is_idle {
                    last_heartbeat = tokio::time::Instant::now();
                }

                let response_text = serde_json::to_string(&response)?;
                tx.send(Message::Text(response_text.into())).await?;

                // Terminal message: job done, transition back to Idle
                // (no close frame — connection stays open)
                if close_reason.is_some() {
                    return Ok(ExecuteResult::JobDone);
                }
            },
            Message::Close(_) => {
                slog::info!(log, "Channel closed by client during execution");
                bill_final_minutes(log, context, execution, &mut billing_state).await;
                return Ok(ExecuteResult::Closed);
            },
            Message::Ping(data) => {
                // Respond to Ping but do NOT reset heartbeat timeout
                tx.send(Message::Pong(data)).await?;
            },
            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {
                // Ignore; do NOT reset heartbeat timeout
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use bencher_json::{DateTime, Timeout};
    use bencher_schema::model::{
        project::{ProjectId, report::ReportId},
        runner::SourceIp,
        spec::SpecId,
    };

    use super::*;

    fn test_job() -> QueryJob {
        QueryJob {
            id: JobId::try_from_raw(1).unwrap(),
            uuid: JobUuid::default(),
            organization_id: OrganizationId::try_from_raw(1).unwrap(),
            project_id: ProjectId::try_from_raw(1).unwrap(),
            report_id: ReportId::try_from_raw(1).unwrap(),
            source_ip: SourceIp::new(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            spec_id: SpecId::try_from_raw(1).unwrap(),
            config: serde_json::from_value(serde_json::json!({
                "registry": "https://registry.example.com",
                "project": "00000000-0000-0000-0000-000000000000",
                "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                "timeout": 300
            }))
            .unwrap(),
            timeout: Timeout::MIN,
            priority: Priority::Plus,
            status: JobStatus::Running,
            error: None,
            error_code: None,
            runner_id: Some(RunnerId::try_from_raw(1).unwrap()),
            claimed: Some(DateTime::TEST),
            started: Some(DateTime::TEST),
            completed: None,
            last_heartbeat: Some(DateTime::TEST),
            last_billed_minute: None,
            processing_tries: 0,
            created: DateTime::TEST,
            modified: DateTime::TEST,
        }
    }

    /// A runner sends without pause, and what it sent last is far behind the rest.
    ///
    /// Kills: a last look that reads all that has arrived, however much, while no one else can write.
    #[test]
    fn has_left_reads_only_a_few_messages() {
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let mut messages = futures::stream::iter(0..10_000)
            .map(|_| Ok(Message::Ping(Vec::new().into())))
            .chain(futures::stream::iter([Ok(Message::Close(None))]));
        assert!(!has_left(&log, &mut messages));
    }

    // --- elapsed_minutes tests (ceil division) ---

    #[test]
    fn elapsed_minutes_zero_seconds() {
        // Always bill at least 1 minute, even for a zero-second job
        assert_eq!(elapsed_minutes(0), 1);
    }

    #[test]
    fn elapsed_minutes_one_second() {
        // Ceil: 1 second into a minute still counts as 1 minute
        assert_eq!(elapsed_minutes(1), 1);
    }

    #[test]
    fn elapsed_minutes_fifty_nine_seconds() {
        assert_eq!(elapsed_minutes(59), 1);
    }

    #[test]
    fn elapsed_minutes_sixty_seconds() {
        // Exactly 1 minute
        assert_eq!(elapsed_minutes(60), 1);
    }

    #[test]
    fn elapsed_minutes_sixty_one_seconds() {
        // 1 second into the second minute
        assert_eq!(elapsed_minutes(61), 2);
    }

    #[test]
    fn elapsed_minutes_two_full_minutes() {
        assert_eq!(elapsed_minutes(120), 2);
    }

    #[test]
    fn elapsed_minutes_negative_seconds() {
        // Negative input is clamped to zero, then the 1-minute minimum applies
        assert_eq!(elapsed_minutes(-1), 1);
        assert_eq!(elapsed_minutes(-100), 1);
    }

    #[test]
    fn elapsed_minutes_i64_max() {
        assert_eq!(elapsed_minutes(i64::MAX), i32::MAX);
    }

    // --- BillingDelta tests ---

    #[test]
    fn billing_delta_not_started() {
        let mut job = test_job();
        job.started = None;
        assert_eq!(BillingDelta::new(&job, 0), None);
    }

    #[test]
    fn billing_delta_first_minute() {
        // 0 seconds of executions → 1 minute (ceiling), no last_billed → delta = 1
        let job = test_job();
        assert_eq!(
            BillingDelta::new(&job, 0),
            Some(BillingDelta {
                delta: 1,
                minutes: 1,
                organization_id: job.organization_id
            }),
        );
    }

    #[test]
    fn billing_delta_already_billed() {
        // Already billed minute 1, still in minute 1 → None
        let mut job = test_job();
        job.last_billed_minute = Some(1);
        assert_eq!(BillingDelta::new(&job, 0), None);
    }

    #[test]
    fn billing_delta_exactly_one_minute() {
        // 60 seconds → minute 1, last_billed = None (0) → delta = 1
        let job = test_job();
        assert_eq!(
            BillingDelta::new(&job, 60),
            Some(BillingDelta {
                delta: 1,
                minutes: 1,
                organization_id: job.organization_id
            })
        );
    }

    #[test]
    fn billing_delta_into_second_minute() {
        // 61 seconds → minute 2, last_billed = None (0) → delta = 2
        let job = test_job();
        assert_eq!(
            BillingDelta::new(&job, 61),
            Some(BillingDelta {
                delta: 2,
                minutes: 2,
                organization_id: job.organization_id
            })
        );
    }

    #[test]
    fn billing_delta_partial_catch_up() {
        // 180 seconds → minute 3, last_billed = 1 → delta = 2
        let mut job = test_job();
        job.last_billed_minute = Some(1);
        assert_eq!(
            BillingDelta::new(&job, 180),
            Some(BillingDelta {
                delta: 2,
                minutes: 3,
                organization_id: job.organization_id
            })
        );
    }

    #[test]
    fn billing_delta_last_billed_equals_minutes() {
        // 120 seconds → minute 2, last_billed = 2 → None
        let mut job = test_job();
        job.last_billed_minute = Some(2);
        assert_eq!(BillingDelta::new(&job, 120), None);
    }

    #[test]
    fn billing_delta_last_billed_exceeds_minutes() {
        // 120 seconds → minute 2, last_billed = 5 → None
        // (can happen if clock skew or final billing already ran)
        let mut job = test_job();
        job.last_billed_minute = Some(5);
        assert_eq!(BillingDelta::new(&job, 120), None);
    }

    #[test]
    fn billing_delta_preserves_organization_id() {
        let mut job = test_job();
        job.organization_id = OrganizationId::try_from_raw(42).unwrap();
        assert_eq!(
            BillingDelta::new(&job, 0),
            Some(BillingDelta {
                delta: 1,
                minutes: 1,
                organization_id: OrganizationId::try_from_raw(42).unwrap()
            }),
        );
    }

    #[test]
    fn billing_delta_large_elapsed() {
        // 1 hour = 3600 seconds → minute 60, last_billed = 58 → delta = 2
        let mut job = test_job();
        job.last_billed_minute = Some(58);
        assert_eq!(
            BillingDelta::new(&job, 3600),
            Some(BillingDelta {
                delta: 2,
                minutes: 60,
                organization_id: job.organization_id
            })
        );
    }

    // --- handle_ready update channel tests ---

    mod ready {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };

        use bencher_json::{
            Sha256, UpdateChannel,
            runner::{
                JsonPaused, JsonReady, JsonRunnerMetadata, MAX_PAUSE_REASONS,
                MAX_REPORT_STRING_LEN, MdSyncAction, PauseReason,
            },
        };
        use bencher_schema::context::RunnerUpdate;
        use futures::{SinkExt as _, channel::mpsc};

        use super::super::{
            Message, ReadyOutcome, ServerMessage, handle_paused, handle_ready, takes_profiles,
        };
        use crate::channel::ChannelError;

        fn test_log() -> slog::Logger {
            slog::Logger::root(slog::Discard, slog::o!())
        }

        fn test_clock() -> bencher_json::Clock {
            bencher_json::Clock::Custom(Arc::new(|| bencher_json::DateTime::TEST))
        }

        fn running_checksum() -> Sha256 {
            "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3"
                .parse()
                .unwrap()
        }

        fn published_checksum() -> Sha256 {
            "b3a8e0e1f9ab1bfe3a36f231f676f78bb30a519d2b21e6c530c0eee8ebb4a5d0"
                .parse()
                .unwrap()
        }

        fn metadata(
            channel: Option<UpdateChannel>,
            version: &str,
            checksum: Option<Sha256>,
        ) -> JsonRunnerMetadata {
            JsonRunnerMetadata {
                os: bencher_json::OperatingSystem::Linux,
                arch: bencher_json::Architecture::X86_64,
                version: version.to_owned(),
                channel,
                checksum,
            }
        }

        /// Kills: a profile sent to a runner of an older release, of an unreadable version, or of
        /// no version, and one withheld from a runner that takes them.
        #[test]
        fn only_a_runner_whose_version_takes_profiles_is_sent_one() {
            let canary = Some(UpdateChannel::Canary);
            for (channel, version, takes) in [
                (None, "0.6.22", true),
                (None, "0.6.23", true),
                (None, "0.7.0", true),
                (canary, "0.6.22", true),
                (None, "0.6.21", false),
                (Some(UpdateChannel::Stable), "0.6.9", false),
                (canary, "0.6.20", false),
                (canary, "canary", false),
                (None, "", false),
                // The server's own build, which has no release of its own yet.
                (canary, bencher_json::BENCHER_API_VERSION, true),
            ] {
                let metadata = metadata(channel, version, None);
                assert_eq!(takes_profiles(Some(&metadata)), takes, "{metadata:?}");
            }
            assert!(!takes_profiles(None), "a runner that says nothing");
        }

        /// A checksum fetcher that records requested URLs, counts calls,
        /// and returns a fixed result.
        struct FakeFetcher {
            calls: Arc<AtomicUsize>,
            urls: Arc<Mutex<Vec<url::Url>>>,
            result: Result<Sha256, ()>,
        }

        impl FakeFetcher {
            fn ok(checksum: Sha256) -> Self {
                Self {
                    calls: Arc::new(AtomicUsize::new(0)),
                    urls: Arc::new(Mutex::new(Vec::new())),
                    result: Ok(checksum),
                }
            }

            fn err() -> Self {
                Self {
                    calls: Arc::new(AtomicUsize::new(0)),
                    urls: Arc::new(Mutex::new(Vec::new())),
                    result: Err(()),
                }
            }

            fn call_count(&self) -> usize {
                self.calls.load(Ordering::SeqCst)
            }

            fn requested_urls(&self) -> Vec<url::Url> {
                self.urls.lock().unwrap().clone()
            }

            fn fetch(
                &self,
            ) -> impl Fn(url::Url) -> futures::future::Ready<Result<Sha256, ChannelError>> + use<>
            {
                let calls = self.calls.clone();
                let urls = self.urls.clone();
                let result = self.result.clone();
                move |url| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    urls.lock().unwrap().push(url);
                    futures::future::ready(result.clone().map_err(|()| {
                        ChannelError::UpdateHttpStatus(reqwest::StatusCode::NOT_FOUND)
                    }))
                }
            }
        }

        /// A sink that collects sent WebSocket messages.
        fn test_sink() -> (
            impl futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
            mpsc::Receiver<Message>,
        ) {
            let (tx, rx) = mpsc::channel(8);
            (
                tx.sink_map_err(|_| tokio_tungstenite::tungstenite::Error::ConnectionClosed),
                rx,
            )
        }

        fn sent_update(rx: &mut mpsc::Receiver<Message>) -> ServerMessage {
            let Ok(Message::Text(text)) = rx.try_recv() else {
                panic!("Expected a text message to have been sent");
            };
            serde_json::from_str(&text).unwrap()
        }

        #[tokio::test]
        async fn no_metadata_is_ready() {
            let (mut tx, mut rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                None,
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::Ready { .. }));
            assert_eq!(fetcher.call_count(), 0);
            assert!(rx.try_recv().is_err(), "no message should be sent");
        }

        #[tokio::test]
        async fn non_linux_is_ready() {
            let (mut tx, _rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let mut runner = metadata(Some(UpdateChannel::Stable), "0.0.0", None);
            runner.os = bencher_json::OperatingSystem::Macos;
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::Ready { .. }));
            assert_eq!(fetcher.call_count(), 0);
        }

        #[tokio::test]
        async fn stable_version_match_is_ready() {
            let (mut tx, _rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let runner = metadata(None, bencher_json::BENCHER_API_VERSION, None);
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::Ready { .. }));
            assert_eq!(fetcher.call_count(), 0);
        }

        #[tokio::test]
        async fn absent_channel_defaults_to_stable() {
            // A legacy runner sends no channel; a version mismatch must take
            // the stable update path.
            let (mut tx, mut rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let runner = metadata(None, "0.0.0", None);
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::UpdateSent));

            let ServerMessage::Update { version, .. } = sent_update(&mut rx) else {
                panic!("Expected Update message");
            };
            assert_eq!(version, bencher_json::BENCHER_API_VERSION);
        }

        #[tokio::test]
        async fn stable_version_mismatch_sends_update() {
            let (mut tx, mut rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let runner = metadata(Some(UpdateChannel::Stable), "0.0.0", None);
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::UpdateSent));

            let server_version = bencher_json::BENCHER_API_VERSION;
            let expected_url = format!(
                "https://github.com/bencherdev/bencher/releases/download/v{server_version}/runner-v{server_version}-linux-x86-64"
            );
            assert_eq!(
                fetcher.requested_urls(),
                vec![expected_url.parse().unwrap()]
            );

            let ServerMessage::Update {
                version,
                url,
                checksum,
            } = sent_update(&mut rx)
            else {
                panic!("Expected Update message");
            };
            assert_eq!(version, server_version);
            assert_eq!(url.as_str(), expected_url);
            assert_eq!(checksum, published_checksum());
        }

        #[tokio::test]
        async fn stable_checksum_fetch_failure_is_ready() {
            let (mut tx, mut rx) = test_sink();
            let fetcher = FakeFetcher::err();
            let runner = metadata(Some(UpdateChannel::Stable), "0.0.0", None);
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::Ready { .. }));
            assert_eq!(fetcher.call_count(), 1);
            assert!(rx.try_recv().is_err(), "no message should be sent");
        }

        #[tokio::test]
        async fn canary_checksum_match_is_ready() {
            let (mut tx, _rx) = test_sink();
            let fetcher = FakeFetcher::ok(running_checksum());
            let runner = metadata(
                Some(UpdateChannel::Canary),
                "0.0.0",
                Some(running_checksum()),
            );
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::Ready { .. }));
            assert_eq!(fetcher.call_count(), 1);
        }

        #[tokio::test]
        async fn canary_checksum_mismatch_sends_update() {
            let (mut tx, mut rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let runner = metadata(
                Some(UpdateChannel::Canary),
                "0.0.0",
                Some(running_checksum()),
            );
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::UpdateSent));

            let expected_url = "https://download.bencher.dev/canary/runner-canary-linux-x86-64";
            let ServerMessage::Update {
                version,
                url,
                checksum,
            } = sent_update(&mut rx)
            else {
                panic!("Expected Update message");
            };
            assert_eq!(version, "canary");
            assert_eq!(url.as_str(), expected_url);
            assert_eq!(checksum, published_checksum());
        }

        #[tokio::test]
        async fn canary_no_runner_checksum_is_ready() {
            let (mut tx, mut rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let runner = metadata(Some(UpdateChannel::Canary), "0.0.0", None);
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::Ready { .. }));
            assert_eq!(fetcher.call_count(), 0);
            assert!(rx.try_recv().is_err(), "no message should be sent");
        }

        #[tokio::test]
        async fn canary_checksum_fetch_failure_is_ready() {
            let (mut tx, mut rx) = test_sink();
            let fetcher = FakeFetcher::err();
            let runner = metadata(
                Some(UpdateChannel::Canary),
                "0.0.0",
                Some(running_checksum()),
            );
            let outcome = handle_ready(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                None,
                Some(&runner),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::Ready { .. }));
            assert_eq!(fetcher.call_count(), 1);
            assert!(rx.try_recv().is_err(), "no message should be sent");
        }

        #[tokio::test]
        async fn canary_checksum_is_cached_within_ttl() {
            let (mut tx, _rx) = test_sink();
            let fetcher = FakeFetcher::ok(running_checksum());
            let runner_update = RunnerUpdate::new(None);
            let clock = test_clock();
            let runner = metadata(
                Some(UpdateChannel::Canary),
                "0.0.0",
                Some(running_checksum()),
            );

            for _ in 0..3 {
                let outcome = handle_ready(
                    &test_log(),
                    &runner_update,
                    &clock,
                    &mut tx,
                    None,
                    Some(&runner),
                    fetcher.fetch(),
                )
                .await
                .unwrap();
                assert!(matches!(outcome, ReadyOutcome::Ready { .. }));
            }

            assert_eq!(
                fetcher.call_count(),
                1,
                "checksum should be fetched once and then served from cache"
            );
        }

        fn paused(runner: JsonRunnerMetadata, reasons: usize) -> JsonPaused {
            JsonPaused {
                reasons: vec![PauseReason::Other; reasons],
                since: bencher_json::DateTime::TEST,
                ready: JsonReady::new(None, Some(runner)),
            }
        }

        #[tokio::test]
        async fn paused_stable_version_mismatch_sends_update() {
            let (mut tx, mut rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let outcome = handle_paused(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                paused(metadata(None, "0.0.0", None), 1),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            assert!(matches!(outcome, ReadyOutcome::UpdateSent));
            let ServerMessage::Update {
                version, checksum, ..
            } = sent_update(&mut rx)
            else {
                panic!("Expected an Update message");
            };
            assert_eq!(version, bencher_json::BENCHER_API_VERSION);
            assert_eq!(checksum, published_checksum());
        }

        #[tokio::test]
        async fn paused_reasons_are_capped() {
            let (mut tx, _rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let outcome = handle_paused(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                paused(
                    metadata(None, bencher_json::BENCHER_API_VERSION, None),
                    MAX_PAUSE_REASONS + 1,
                ),
                fetcher.fetch(),
            )
            .await
            .unwrap();
            let ReadyOutcome::Paused(pause) = outcome else {
                panic!("Expected Paused");
            };
            assert_eq!(pause.reasons.len(), MAX_PAUSE_REASONS);
        }

        // The pause start is logged from this outcome, so a runner's long strings are cut before it.
        #[tokio::test]
        async fn paused_reason_strings_are_capped() {
            let (mut tx, _rx) = test_sink();
            let fetcher = FakeFetcher::ok(published_checksum());
            let long = "m".repeat(1000);
            let capped = "m".repeat(MAX_REPORT_STRING_LEN);
            let mut pause = paused(metadata(None, bencher_json::BENCHER_API_VERSION, None), 0);
            pause.reasons = vec![PauseReason::Raid {
                array: long.clone(),
                action: MdSyncAction::Other(long.clone()),
                done: None,
                total: None,
                speed: None,
            }];
            let outcome = handle_paused(
                &test_log(),
                &RunnerUpdate::new(None),
                &test_clock(),
                &mut tx,
                pause,
                fetcher.fetch(),
            )
            .await
            .unwrap();
            let ReadyOutcome::Paused(pause) = outcome else {
                panic!("Expected Paused");
            };
            let [
                PauseReason::Raid {
                    array,
                    action: MdSyncAction::Other(action),
                    ..
                },
            ] = pause.reasons.as_slice()
            else {
                panic!("Expected one raid reason, got {:?}", pause.reasons);
            };
            assert_eq!(array, &capped);
            assert_eq!(action, &capped);
        }
    }
}
