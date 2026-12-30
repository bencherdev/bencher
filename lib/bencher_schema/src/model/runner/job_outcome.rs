//! A job's outcome, once its executions have theirs: the server assembles the job's output from
//! each execution's stored output, in iteration order, and processes it once, or fails the job.

use std::time::Duration;

use bencher_json::{
    ArtifactPath, DateTime, JobStatus,
    runner::{
        CALLBACK_JOB_STATUSES, JobErrorCode, JsonFailedArtifact, JsonIterationOutput, JsonJobOutput,
    },
};
use bencher_oci_storage::OciStorageError;
use diesel::result::QueryResult;
use dropshot::HttpError;
use futures_util::{
    FutureExt as _,
    stream::{self, Stream, StreamExt as _, TryStreamExt as _},
};
use slog::Logger;

use crate::{
    auth_conn,
    context::{ApiContext, DbConnection, with_grace},
    error::issue_error,
    model::runner::{
        JobId, ProcessResultsError, QueryJob, RecoveryError, UpdateJob,
        job::{finish_processing, interrupted_jobs, reprocess_completed_job},
        job_execution::{
            ExecutionStatus, JobExecutions, JobStep, QueryJobExecution, cancel_overdue_profile_now,
            end_job_failed_now, is_in_progress, jobs_between_executions, overdue_profiles,
        },
        job_profile::{ProfileOutcome, profile_outcome},
        processing_try::{
            claim, claim_and_read, contain, count_try, given_up, isolate, stopped, tries_used_up,
        },
    },
    write_conn,
};

/// Move a job with nothing in flight to its outcome, if it has one.
///
/// It completes once every iteration has its outcome and it waits for no profile, and fails when it
/// has no time left for an iteration or one failed. A job whose executions' outputs the store could
/// not read stays in progress, for [`settle_until_shutdown`] to try again.
///
/// A job that another task holds is left to that task. If that one read the job too early to see its
/// last result, [`settle_until_shutdown`] settles it.
pub async fn settle_job(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
) -> Result<(), HttpError> {
    let Some(_claim) = claim(log, context, job_id) else {
        return Ok(());
    };
    settle_claimed_job(log, context, job_id, Settle::Live).await
}

/// [`settle_job`] from the recovery at startup.
///
/// A store that could not be read completes the job without its output: the recovery of
/// `Completed` jobs, which runs next, reads its output with the same rule, or leaves it
/// `Completed`, which holds no slot.
pub async fn settle_job_at_startup(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
) -> Result<(), RecoveryError> {
    let Some((_claim, job)) = claim_and_read(log, context, job_id).await else {
        return Ok(());
    };
    Box::pin(isolate(log, context, job_id, job.processing_tries, async {
        if let Err(e) = settle_claimed_job(log, context, job_id, Settle::Startup).await {
            slog::error!(log, "Failed to settle a job for recovery"; "job_id" => ?job_id, "error" => %e);
        }
    }))
    .await
}

/// How often the server looks at its jobs in progress.
const SETTLE_INTERVAL: Duration = Duration::from_secs(5);

/// How many jobs the server works on at the same time from its own looks, each with its whole output
/// in memory. This is the fewest with which 1 slow job holds up no other: [`max_output_bytes`] bounds
/// only the stored bytes of an output, and the iteration of it that is parsed takes many times its
/// own bytes.
const JOBS_AT_ONCE: usize = 2;

/// Look at the server's jobs every [`SETTLE_INTERVAL`] until its shutdown, and work on those found.
///
/// It works on [`JOBS_AT_ONCE`] jobs at a time and looks again beside that, so 1 job that takes long
/// holds up no other.
///
/// This is for a job that no runner's message or claim settles: one whose wait for its profile ended
/// with no runner to claim it, whose runner was lost with its profile, whose outputs the store could
/// not read, whose processing a panic ended, or whose result came while another task held it.
///
/// It reads the jobs anew each time, so a restart leaves nothing to arm again. At the shutdown it
/// begins no other job, and it leaves a job in hand to the next start after
/// [`SHUTDOWN_GRACE`](crate::context::SHUTDOWN_GRACE) at most. It runs once the recovery at startup
/// is over, which fails the jobs that ended the processes before this one.
pub async fn settle_until_shutdown(
    log: &Logger,
    context: &ApiContext,
) -> Result<(), RecoveryError> {
    let looks = stream::unfold((), |()| async {
        context
            .shutdown
            .run_until_cancelled(tokio::time::sleep(SETTLE_INTERVAL))
            .await?;
        Some((look(log, context).await, ()))
    });
    settle_found(log, context, looks).boxed().await
}

/// 1 look of [`settle_until_shutdown`], and the work on each job that it finds.
pub async fn settle_between_executions(
    log: &Logger,
    context: &ApiContext,
) -> Result<(), RecoveryError> {
    settle_found(log, context, stream::once(look(log, context))).await
}

/// A job that a look found work on.
enum Found {
    /// A completed job that a panic left without its outcome.
    Interrupted(JobId),
    /// A job in progress with nothing in flight.
    BetweenExecutions(JobId),
}

/// End each profile in flight that the server gives up on, then find each completed job that a panic
/// left without its outcome and each job in progress with nothing in flight.
///
/// It ends no iteration, however long past its deadline, since the iteration's runner may be on its
/// way back with the result. Only what watches an iteration ends it: its runner's channel, or once
/// that is gone, the [`JobTimeout`](super::JobTimeout) armed at its end or at the server's start.
async fn look(log: &Logger, context: &ApiContext) -> Result<Vec<Found>, RecoveryError> {
    end_overdue_profiles(log, context).await?;
    // Read before the jobs in progress, so a job that completes in between is not found twice.
    let interrupted = interrupted_jobs(log, context).await;
    let between_executions = async {
        jobs_between_executions(auth_conn!(context)).map_err(|e| {
            issue_error(
                "Failed to read the jobs between executions",
                "Failed to read the jobs between their executions.",
                e,
            )
        })
    };
    let between_executions = between_executions.await.unwrap_or_else(|e| {
        slog::error!(log, "Failed to read the jobs between executions"; "error" => %e);
        Vec::new()
    });
    Ok(interrupted
        .into_iter()
        .map(Found::Interrupted)
        .chain(between_executions.into_iter().map(Found::BetweenExecutions))
        .collect())
}

/// Work on each job that the looks find, on [`JOBS_AT_ONCE`] at a time.
///
/// A panic ends only the work on its own job. Wherever in that it comes, it uses up a try, and a job
/// whose tries are used up is given up.
async fn settle_found<L>(log: &Logger, context: &ApiContext, looks: L) -> Result<(), RecoveryError>
where
    L: Stream<Item = Result<Vec<Found>, RecoveryError>>,
{
    looks
        .map_ok(|found| stream::iter(found).map(Ok))
        .try_flatten()
        .try_for_each_concurrent(JOBS_AT_ONCE, |found| async move {
            if context.shutdown.is_cancelled() {
                return Ok(());
            }
            match found {
                Found::Interrupted(job_id) => reprocess_completed_job(log, context, job_id).await,
                Found::BetweenExecutions(job_id) => {
                    let settling = Box::pin(settle_claimed_job(log, context, job_id, Settle::Live));
                    if let Some(Err(e)) = look_at(log, context, job_id, settling).await? {
                        slog::error!(log, "Failed to settle a job between its executions"; "job_id" => ?job_id, "error" => %e);
                    }
                    Ok(())
                },
            }
        })
        .await
}

/// [`contain`] the server's own `work` on a job, and what a panic in it leaves to do. A job that
/// another task holds waits for the next look, and one whose work a stop of the server cuts short
/// waits for the next start.
async fn look_at<F>(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
    work: F,
) -> Result<Option<F::Output>, RecoveryError>
where
    F: Future,
{
    let Some((_claim, job)) = claim_and_read(log, context, job_id).await else {
        return Ok(None);
    };
    let work = contain(log, context, job_id, job.processing_tries, work);
    let Some(done) = with_grace(&context.shutdown, work).await else {
        stopped(log, context, job_id, job.processing_tries).await;
        return Ok(None);
    };
    let done = done?;
    if done.is_none() {
        let finishing = finish_panicked(log, context, job_id);
        if let Some(Err(e)) = contain(log, context, job_id, job.processing_tries, finishing).await?
        {
            slog::error!(log, "Failed to finish a job that panicked"; "job_id" => ?job_id, "error" => %e);
        }
    }
    Ok(done)
}

/// End each profile in flight that the server gives up on, so that its job's results wait for it no
/// longer.
async fn end_overdue_profiles(log: &Logger, context: &ApiContext) -> Result<(), RecoveryError> {
    let now = context.clock.now();
    let overdue = async {
        overdue_profiles(auth_conn!(context), now, context.job_timeout_grace_period).map_err(|e| {
            issue_error(
                "Failed to read the overdue profiles",
                "Failed to read the profiles past their time.",
                e,
            )
        })
    };
    let overdue = match overdue.await {
        Ok(overdue) => overdue,
        Err(e) => {
            slog::error!(log, "Failed to read the overdue profiles"; "error" => %e);
            return Ok(());
        },
    };
    for execution in overdue {
        let job_id = execution.job_id;
        slog::warn!(log, "Profile is overdue, marking its execution as canceled"; "job_id" => ?job_id, "execution_id" => ?execution.id);
        let cancel = cancel_overdue_profile_now(context, execution.id);
        if let Some(Err(e)) = look_at(log, context, job_id, cancel).await? {
            slog::error!(log, "Failed to cancel an overdue profile"; "job_id" => ?job_id, "execution_id" => ?execution.id, "error" => %e);
        }
    }
    Ok(())
}

/// Where a job is settled from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Settle {
    /// A runner's result, a claim that finds the job with nothing left to send, or the server's
    /// own look at the jobs between executions.
    Live,
    /// The recovery at startup.
    Startup,
}

/// [`settle_job`] once the caller holds the job's claim.
async fn settle_claimed_job(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
    from: Settle,
) -> Result<(), HttpError> {
    let now = context.clock.now();
    let job_executions = JobExecutions::get(auth_conn!(context), job_id).map_err(|e| {
        issue_error(
            "Failed to read a job's executions",
            &format!("Failed to read the executions of job ({job_id})."),
            e,
        )
    })?;
    match job_executions.step(now) {
        JobStep::Wait => Ok(()),
        JobStep::Complete => try_to_complete_job(log, context, &job_executions, now, from).await,
        JobStep::OutOfTime(error) => {
            let error_code = Some(JobErrorCode::JobTimeout);
            fail_job(log, context, &job_executions, error, error_code).await
        },
        JobStep::Fail(error) => fail_job(log, context, &job_executions, error, None).await,
    }
}

/// Fail a job: give it its outcome with `error`, end its executions in flight, store its output
/// with `error`, and fire its callback. Its results are not processed.
async fn fail_job(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
    error: String,
    error_code: Option<JobErrorCode>,
) -> Result<(), HttpError> {
    let job = &job_executions.job;
    let ended = end_job_failed_now(context, job.id, error.clone(), error_code)
        .await
        .map_err(|e| {
            issue_error(
                "Failed to fail a job",
                &format!("Failed to fail job ({}).", job.id),
                e,
            )
        })?;
    if !ended {
        slog::info!(log, "Job already has its outcome"; "job_id" => ?job.id);
        return Ok(());
    }
    finish_failed_job(log, context, job_executions, error).await;
    Ok(())
}

/// Finish a job the caller just failed with
/// [`end_job_failed`](super::job_execution::end_job_failed): store its output with `error`, and
/// fire its callback.
pub async fn finish_failed_job(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
    error: String,
) {
    let job = &job_executions.job;
    slog::warn!(log, "Job failed"; "job_id" => ?job.id, "error" => &error);
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
        bencher_otel::JobStatusKind::Failed,
    ));

    let results = match failed_job_results(context, job_executions).await {
        Ok(results) => results,
        Err(e) => {
            slog::error!(log, "Failed to assemble a failed job's output"; "job_id" => ?job.id, "error" => %e);
            Vec::new()
        },
    };
    let output = JsonJobOutput {
        results,
        error: Some(error),
        missing_profile: None,
        profile_exit_code: None,
    };
    if let Err(e) = context
        .oci_storage()
        .job_output()
        .put(job.config.project, job.uuid, &output)
        .await
    {
        slog::error!(log, "Failed to store job output"; "job_id" => ?job.id, "error" => %e);
    }

    // Fired after the output is stored, so a receiver that reads the job finds it.
    context.callbacks.fire(log, job.id);
}

/// [`complete_job`] as a counted try, which holds the job's whole output in memory. A start fails a
/// job whose tries are used up without a read of its output.
async fn try_to_complete_job(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
    now: DateTime,
    from: Settle,
) -> Result<(), HttpError> {
    let job = &job_executions.job;
    if from == Settle::Startup && tries_used_up(job) {
        return give_up_job(log, context, job).await;
    }
    count_try(
        log,
        context,
        job.id,
        complete_job(log, context, job_executions, now, from).boxed(),
    )
    .await
    .map_err(|e| {
        issue_error(
            "Failed to count a try at a job",
            &format!("Failed to count a try at processing job ({}).", job.id),
            e,
        )
    })?
}

/// Fire the callback of a job that just panicked, if it had its outcome before that, or
/// [`give_up_job`], if its tries are used up.
async fn finish_panicked(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
) -> Result<(), HttpError> {
    let job = QueryJob::get(auth_conn!(context), job_id).map_err(|e| {
        issue_error(
            "Failed to read a job",
            &format!("Failed to read job ({job_id})."),
            e,
        )
    })?;
    if CALLBACK_JOB_STATUSES.contains(&job.status) {
        context.callbacks.fire(log, job.id);
        Ok(())
    } else if is_in_progress(job.status) && tries_used_up(&job) {
        give_up_job(log, context, &job).await
    } else {
        Ok(())
    }
}

/// Fail a job in progress whose tries are used up.
async fn give_up_job(log: &Logger, context: &ApiContext, job: &QueryJob) -> Result<(), HttpError> {
    let error = given_up();
    slog::error!(log, "Giving up a job"; "job_id" => ?job.id, "error" => &error);
    let ended = end_job_failed_now(context, job.id, error, None)
        .await
        .map_err(|e| {
            issue_error(
                "Failed to give up a job",
                &format!("Failed to give up job ({}).", job.id),
                e,
            )
        })?;
    if ended {
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
            bencher_otel::JobStatusKind::Failed,
        ));
        context.callbacks.fire(log, job.id);
    }
    Ok(())
}

/// Complete a job whose iterations all have their outcome, and which waits for no profile: store its
/// assembled output where a job's output is stored, then process it once. The job stays in progress
/// if the store could not read its executions' outputs, or if a claim sent its profile meanwhile.
///
/// At startup, a job whose own stored output can be read, or whose executions' outputs the store
/// could not read, completes unprocessed, for the recovery of `Completed` jobs, which runs next in
/// the start, to process it from its output.
async fn complete_job(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
    now: DateTime,
    from: Settle,
) -> Result<(), HttpError> {
    let job = &job_executions.job;
    let output = if from == Settle::Startup && stored_output_is_readable(log, context, job).await {
        slog::info!(log, "Job's stored output is readable at startup, completing it unprocessed"; "job_id" => ?job.id);
        None
    } else {
        match assemble_output(log, context, job_executions).await {
            Ok(output) => Some(output),
            Err(e) => {
                if e.is_lost() {
                    slog::error!(log, "Failed to assemble a job's output"; "job_id" => ?job.id, "error" => %e);
                    return fail_job(log, context, job_executions, e.to_string(), None).await;
                }
                if from == Settle::Live {
                    slog::error!(log, "Failed to read a job's output, leaving it in progress"; "job_id" => ?job.id, "error" => %e);
                    return Ok(());
                }
                slog::error!(log, "Failed to read a job's output at startup, completing it unprocessed"; "job_id" => ?job.id, "error" => %e);
                None
            },
        }
    };
    // Stored before the job is `Completed`, so recovery reads it. A job completed at startup
    // without it reads the output stored before the restart, or has it rebuilt from its
    // executions' outputs.
    if let Some(output) = &output
        && let Err(e) = context
            .oci_storage()
            .job_output()
            .put(job.config.project, job.uuid, output)
            .await
    {
        slog::error!(log, "Failed to store job output"; "job_id" => ?job.id, "error" => %e);
    }

    let completed = complete_if_idle(write_conn!(context), job.id, now).map_err(|e| {
        issue_error(
            "Failed to complete a job",
            &format!("Failed to complete job ({}).", job.id),
            e,
        )
    })?;
    if !completed {
        slog::debug!(log, "Job already has its outcome, or an execution in flight"; "job_id" => ?job.id);
        return Ok(());
    }
    slog::info!(log, "Job completed"; "job_id" => ?job.id, "iterations" => output.as_ref().map(|output| output.results.len()));

    #[cfg(feature = "otel")]
    {
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
            bencher_otel::JobStatusKind::Completed,
        ));
        bencher_otel::ApiMeter::record(
            bencher_otel::ApiHistogram::JobCompleteDuration(job.priority),
            job.created.elapsed_secs(now),
        );
    }

    let Some(output) = output else {
        return Ok(());
    };
    process_completed(log, context, job, output, now).await
}

/// Move a job in progress to `Completed`, unless one of its executions is in flight. Returns whether
/// this call completed it.
fn complete_if_idle(conn: &mut DbConnection, job_id: JobId, now: DateTime) -> QueryResult<bool> {
    if JobExecutions::get(conn, job_id)?.has_in_flight() {
        return Ok(false);
    }
    UpdateJob::terminate(JobStatus::Completed, now)
        .execute_if_any_status(conn, job_id, &[JobStatus::Claimed, JobStatus::Running])
        .map(|updated| updated > 0)
}

/// Process a `Completed` job's results into its report, and move it to `Processed`, or to
/// `Failed` when processing fails, so startup recovery does not retry it forever.
async fn process_completed(
    log: &Logger,
    context: &ApiContext,
    job: &QueryJob,
    output: JsonJobOutput,
    now: DateTime,
) -> Result<(), HttpError> {
    let processed = job
        .process_results(log, context, &output.results, now)
        .await;
    if let Err(ProcessResultsError::Failed(e)) = &processed {
        slog::error!(log, "Failed to process job results"; "job_id" => ?job.id, "error" => %e, "cause" => &e.internal_message);
    }
    finish_processing(log, context, job, output, processed, now)
        .await
        .map_err(|e| {
            issue_error(
                "Failed to record a job's processing",
                &format!("Failed to record the processing of job ({}).", job.id),
                e,
            )
        })
}

/// Whether the job's own stored output, which a completion stores before the job is `Completed`,
/// can be read. A store that could not read it falls back to the executions' outputs, as a missing
/// or unparsable output does.
async fn stored_output_is_readable(log: &Logger, context: &ApiContext, job: &QueryJob) -> bool {
    match context
        .oci_storage()
        .job_output()
        .get(job.config.project, job.uuid)
        .await
    {
        Ok(output) => output.is_some(),
        Err(e) => {
            slog::warn!(log, "Failed to read a job's stored output at startup, assembling it"; "job_id" => ?job.id, "error" => %e);
            false
        },
    }
}

/// Why a job's output could not be assembled.
#[derive(Debug, thiserror::Error)]
pub enum AssembleError {
    #[error("Failed to read the output of iteration {iteration}: {error}")]
    Storage {
        iteration: i32,
        error: OciStorageError,
    },
    #[error("The output of iteration {0} is missing")]
    Missing(i32),
    #[error(transparent)]
    TooLarge(OutputTooLarge),
}

/// A job's executions stored more bytes in total than [`max_output_bytes`].
#[derive(Debug, thiserror::Error)]
#[error("The output of the job passed {max} bytes in total at iteration {}", .iteration + 1)]
pub struct OutputTooLarge {
    pub iteration: i32,
    pub max: u64,
}

/// The most bytes that a job's executions store in total, all of which are in memory at once when
/// the job is processed.
const MAX_JOB_OUTPUT_BYTES: u64 = 1 << 26;

/// [`MAX_JOB_OUTPUT_BYTES`], or the server's body limit when that is more, so the output of 1
/// message that the server accepts never fails its job.
pub fn max_output_bytes(request_body_max_bytes: usize) -> u64 {
    MAX_JOB_OUTPUT_BYTES.max(request_body_max_bytes as u64)
}

impl AssembleError {
    /// Whether the outputs are missing, unparsable, or too large, so no later read helps, as
    /// against a store that could not be read.
    pub fn is_lost(&self) -> bool {
        match self {
            Self::Missing(_) | Self::TooLarge(_) => true,
            Self::Storage { error, .. } => is_unparsable(error),
        }
    }
}

/// Whether a stored output was read but could not be parsed.
pub fn is_unparsable(error: &OciStorageError) -> bool {
    matches!(error, OciStorageError::Json(_))
}

/// The job's output, with its results to process from each iteration's stored output, in order, and
/// what became of its profile, if it asked for one.
pub async fn assemble_output(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
) -> Result<JsonJobOutput, AssembleError> {
    let job = &job_executions.job;
    let mut results = Vec::with_capacity(job_executions.executions.len());
    for (execution, output) in stored_outputs(context, job_executions).await? {
        results.extend(execution_runs(job, execution, execution.status, output));
    }
    let ProfileOutcome { missing, exit_code } = profile_outcome(log, context, job_executions).await;
    Ok(JsonJobOutput {
        results,
        error: None,
        missing_profile: missing,
        profile_exit_code: exit_code,
    })
}

/// A failed job's results, which are never processed. Each execution before the last holds its
/// iteration's place, as it does in a completed job's results, so an execution with no run is a
/// gap. The last execution, as the job's executions run one at a time, keeps every run as its
/// runner sent it, as a failed job's output always did.
async fn failed_job_results(
    context: &ApiContext,
    job_executions: &JobExecutions,
) -> Result<Vec<JsonIterationOutput>, AssembleError> {
    let job = &job_executions.job;
    let mut outputs = stored_outputs(context, job_executions).await?;
    let last = outputs.pop();
    let mut results: Vec<_> = outputs
        .into_iter()
        .flat_map(|(execution, output)| execution_runs(job, execution, execution.status, output))
        .collect();
    results.extend(last.into_iter().flat_map(|(_, output)| output.results));
    Ok(results)
}

/// Each iteration's execution that ran to a result, with its stored output, in order. Reads no
/// output that would bring the total past [`max_output_bytes`].
async fn stored_outputs<'a>(
    context: &ApiContext,
    job_executions: &'a JobExecutions,
) -> Result<Vec<(&'a QueryJobExecution, JsonJobOutput)>, AssembleError> {
    let job = &job_executions.job;
    let mut outputs = Vec::with_capacity(job_executions.executions.len());
    let max = max_output_bytes(context.request_body_max_bytes);
    let mut left = max;
    for execution in job_executions.measured() {
        if !matches!(
            execution.status,
            ExecutionStatus::Completed | ExecutionStatus::Failed
        ) {
            continue;
        }
        let iteration = execution.iteration;
        let (output, size) = context
            .oci_storage()
            .job_output()
            .get_execution(job.config.project, execution.uuid, left)
            .await
            .map_err(|error| {
                if let OciStorageError::SizeExceeded { .. } = error {
                    AssembleError::TooLarge(OutputTooLarge { iteration, max })
                } else {
                    AssembleError::Storage { iteration, error }
                }
            })?
            .ok_or(AssembleError::Missing(iteration))?;
        left = left.saturating_sub(size);
        outputs.push((execution, output));
    }
    Ok(outputs)
}

/// The runs an execution that ended with `status` gives its job to parse and process.
///
/// Under `allow_failure`, a failed execution is 1 gap that holds only an exit code and why it
/// failed, so the next iteration keeps its number and nothing of the failed execution is processed.
pub fn execution_runs(
    job: &QueryJob,
    execution: &QueryJobExecution,
    status: ExecutionStatus,
    output: JsonJobOutput,
) -> Vec<JsonIterationOutput> {
    if status == ExecutionStatus::Failed && job.config.allow_failure.unwrap_or_default() {
        let declared = job.config.artifact_paths.as_deref().unwrap_or_default();
        if execution.is_whole_job(job) {
            whole_job_gaps(output, declared)
        } else {
            vec![gap(output, declared)]
        }
    } else {
        output.results
    }
}

/// The 1 iteration of a run that failed under `allow_failure`: its non-zero exit code and standard
/// error, or exit code 1 and the error for a run with no result, with no output to process.
fn gap(output: JsonJobOutput, declared: &[ArtifactPath]) -> JsonIterationOutput {
    let JsonJobOutput {
        results,
        error,
        missing_profile: _,
        profile_exit_code: _,
    } = output;
    // The artifacts that failed to upload are named whether or not the run counts, and an
    // execution with no run stored none of its declared artifacts.
    let failed_artifacts: Vec<_> = if results.is_empty() {
        declared
            .iter()
            .map(|path| JsonFailedArtifact {
                path: path.clone(),
                error: "The execution left no run, so the file was not stored.".to_owned(),
                reason: None,
            })
            .collect()
    } else {
        results
            .iter()
            .flat_map(|run| run.failed_artifacts.iter().flatten().cloned())
            .collect()
    };
    let failed = results.into_iter().find(|run| run.exit_code != 0);
    let (exit_code, stderr) = match failed {
        Some(run) => (run.exit_code, run.stderr.or(error)),
        None => (1, error),
    };
    JsonIterationOutput {
        exit_code,
        stdout: None,
        stderr,
        output: None,
        failed_artifacts: (!failed_artifacts.is_empty()).then_some(failed_artifacts),
        counters: None,
    }
}

/// The runs of a whole job an older server sent as 1 execution, which failed under
/// `allow_failure`: each run that exited non-zero is a gap, and a whole job that reported no
/// result at all is 1 gap.
fn whole_job_gaps(output: JsonJobOutput, declared: &[ArtifactPath]) -> Vec<JsonIterationOutput> {
    if output.results.is_empty() {
        return vec![gap(output, declared)];
    }
    output
        .results
        .into_iter()
        .map(|run| {
            if run.exit_code == 0 {
                run
            } else {
                JsonIterationOutput {
                    exit_code: run.exit_code,
                    stdout: None,
                    stderr: run.stderr,
                    output: None,
                    failed_artifacts: run.failed_artifacts,
                    counters: None,
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::max_output_bytes;

    /// Kills: a server with a body limit above 64 MiB that fails a job for 1 message it accepted.
    #[test]
    fn a_job_may_store_the_largest_message_its_server_accepts() {
        assert_eq!(max_output_bytes(1 << 22), 1 << 26);
        assert_eq!(max_output_bytes(1 << 27), 1 << 27);
    }
}
