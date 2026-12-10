//! A job's outcome, once its executions have theirs: the server assembles the job's output from
//! each execution's stored output, in iteration order, and processes it once, or fails the job.

use bencher_json::{
    DateTime, JobStatus,
    runner::{JsonIterationOutput, JsonJobOutput},
};
use dropshot::HttpError;
use slog::Logger;

use crate::{
    auth_conn,
    context::ApiContext,
    error::issue_error,
    model::runner::{
        JobId, ProcessResultsError, QueryJob, UpdateJob,
        job::finish_processing,
        job_execution::{
            ExecutionSide, ExecutionStatus, JobExecutions, JobStep, QueryJobExecution,
            end_job_failed_now,
        },
    },
    write_conn,
};

/// Move a job with nothing in flight to its outcome, if it has one: complete it once every
/// iteration has its outcome, or fail it when it has no time left or an execution failed.
pub async fn settle_job(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
) -> Result<(), HttpError> {
    settle_job_from(log, context, job_id, Settle::Live).await
}

/// [`settle_job`] from the recovery at startup, which never fails a job for a brief outage.
///
/// A store that could not be read completes the job without its output: the recovery of
/// `Completed` jobs, which runs next, reads its output with the same rule, or leaves it
/// `Completed`, which holds no slot.
pub async fn settle_job_at_startup(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
) -> Result<(), HttpError> {
    settle_job_from(log, context, job_id, Settle::Startup).await
}

/// Where a job is settled from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Settle {
    /// A runner's result, or a claim that finds the job out of time.
    Live,
    /// The recovery at startup.
    Startup,
}

async fn settle_job_from(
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
        JobStep::Complete => complete_job(log, context, &job_executions, now, from).await,
        JobStep::OutOfTime(error) | JobStep::Fail(error) => {
            fail_job(log, context, &job_executions, error).await
        },
    }
}

/// Fail a job: give it its outcome with `error`, end its executions in flight, store its output
/// with `error`, and fire its callback. Its results are not processed.
async fn fail_job(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
    error: String,
) -> Result<(), HttpError> {
    let job = &job_executions.job;
    let ended = end_job_failed_now(context, job.id, error.clone())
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

/// Complete a job whose iterations all have their outcome: store its assembled output where a
/// job's output is stored, then process it once.
///
/// At startup, a job whose own stored output can be read, or whose executions' outputs the store
/// could not read, completes unprocessed, for the recovery of `Completed` jobs, which runs next in
/// the start, to process it from its output. An experiment's output holds only its candidate's
/// results, so the recovery rebuilds its control's from their executions under the same rule.
async fn complete_job(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
    now: DateTime,
    from: Settle,
) -> Result<(), HttpError> {
    let job = &job_executions.job;
    let assembled = if from == Settle::Startup && stored_output_is_readable(log, context, job).await
    {
        slog::info!(log, "Job's stored output is readable at startup, completing it unprocessed"; "job_id" => ?job.id);
        None
    } else {
        match assemble_job(context, job_executions).await {
            Ok((results, control)) => Some((
                JsonJobOutput {
                    results,
                    error: None,
                },
                control,
            )),
            Err(e) => {
                if from == Settle::Live || e.is_lost() {
                    slog::error!(log, "Failed to assemble a job's output"; "job_id" => ?job.id, "error" => %e);
                    return fail_job(log, context, job_executions, e.to_string()).await;
                }
                slog::error!(log, "Failed to read a job's output at startup, completing it unprocessed"; "job_id" => ?job.id, "error" => %e);
                None
            },
        }
    };
    // Stored before the job is `Completed`, so recovery reads it. A job completed at startup
    // without it reads the output stored before the restart, or has it rebuilt from its
    // executions' outputs.
    if let Some((output, _)) = &assembled
        && let Err(e) = context
            .oci_storage()
            .job_output()
            .put(job.config.project, job.uuid, output)
            .await
    {
        slog::error!(log, "Failed to store job output"; "job_id" => ?job.id, "error" => %e);
    }

    let updated = UpdateJob::terminate(JobStatus::Completed, now)
        .execute_if_any_status(
            write_conn!(context),
            job.id,
            &[JobStatus::Claimed, JobStatus::Running],
        )
        .map_err(|e| {
            issue_error(
                "Failed to complete a job",
                &format!("Failed to complete job ({}).", job.id),
                e,
            )
        })?;
    if updated == 0 {
        slog::debug!(log, "Job already has its outcome"; "job_id" => ?job.id);
        return Ok(());
    }
    slog::info!(log, "Job completed"; "job_id" => ?job.id, "iterations" => assembled.as_ref().map(|(output, _)| output.results.len()));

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

    let Some((output, control)) = assembled else {
        return Ok(());
    };
    process_completed(log, context, job, output, control, now).await
}

/// Process a `Completed` job's results into its report, and move it to `Processed`, or to
/// `Failed` when processing fails, so startup recovery does not retry it forever.
async fn process_completed(
    log: &Logger,
    context: &ApiContext,
    job: &QueryJob,
    output: JsonJobOutput,
    control: Option<Vec<JsonIterationOutput>>,
    now: DateTime,
) -> Result<(), HttpError> {
    // Startup recovery can find the job `Completed` while this task processes it.
    let Some(_processing) = context.processing_jobs.claim(job.id) else {
        slog::info!(log, "Job's results are being processed by another task"; "job_id" => ?job.id);
        return Ok(());
    };
    let processed = job
        .process_results(log, context, &output.results, control.as_deref(), now)
        .await;
    if let Err(ProcessResultsError::Failed(e)) = &processed {
        slog::error!(log, "Failed to process job results"; "job_id" => ?job.id, "error" => %e);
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
        error: bencher_oci_storage::OciStorageError,
    },
    #[error("The output of iteration {0} is missing")]
    Missing(i32),
}

impl AssembleError {
    /// Whether an execution's output is missing or unparsable, so no later read finds it, as
    /// against a store that could not be read.
    pub fn is_lost(&self) -> bool {
        match self {
            Self::Missing(_) => true,
            Self::Storage { error, .. } => is_unparsable(error),
        }
    }
}

/// Whether a stored output was read but could not be parsed.
pub fn is_unparsable(error: &bencher_oci_storage::OciStorageError) -> bool {
    matches!(error, bencher_oci_storage::OciStorageError::Json(_))
}

/// A job's results to process: its candidate's, which its output stores, and an experiment's
/// control's.
async fn assemble_job(
    context: &ApiContext,
    job_executions: &JobExecutions,
) -> Result<(Vec<JsonIterationOutput>, Option<Vec<JsonIterationOutput>>), AssembleError> {
    let candidate = assemble_results(context, job_executions, ExecutionSide::Candidate).await?;
    let control = if job_executions.is_experiment() {
        Some(assemble_results(context, job_executions, ExecutionSide::Control).await?)
    } else {
        None
    };
    Ok((candidate, control))
}

/// A side's results to process, from each of its executions' stored output in iteration order.
///
/// In an experiment, an iteration with a failed execution is 1 gap on both sides, the failed
/// execution's, so neither report takes the run of its partner, and the next iteration keeps its
/// number on both.
pub async fn assemble_results(
    context: &ApiContext,
    job_executions: &JobExecutions,
    side: ExecutionSide,
) -> Result<Vec<JsonIterationOutput>, AssembleError> {
    let job = &job_executions.job;
    let mut results = Vec::with_capacity(job_executions.executions.len());
    if !job_executions.is_experiment() {
        for (execution, output) in stored_outputs(context, job_executions).await? {
            results.extend(execution_runs(job, execution, execution.status, output));
        }
        return Ok(results);
    }
    let executions = &job_executions.executions;
    for iteration in executions.chunk_by(|a, b| a.iteration == b.iteration) {
        let failed = iteration
            .iter()
            .find(|execution| execution.status == ExecutionStatus::Failed);
        if let Some(failed) = failed {
            let output = stored_output(context, job, failed).await?;
            results.push(gap(output));
        } else if let Some(execution) = iteration.iter().find(|execution| {
            execution.side == side && execution.status == ExecutionStatus::Completed
        }) {
            results.extend(stored_output(context, job, execution).await?.results);
        }
    }
    Ok(results)
}

/// A failed job's results, which are never processed: every run of each execution, as its runner
/// sent it, as a failed job's output always was.
async fn failed_job_results(
    context: &ApiContext,
    job_executions: &JobExecutions,
) -> Result<Vec<JsonIterationOutput>, AssembleError> {
    Ok(stored_outputs(context, job_executions)
        .await?
        .into_iter()
        .flat_map(|(_, output)| output.results)
        .collect())
}

/// Each execution that ran to a result, with its stored output, in iteration order.
async fn stored_outputs<'a>(
    context: &ApiContext,
    job_executions: &'a JobExecutions,
) -> Result<Vec<(&'a QueryJobExecution, JsonJobOutput)>, AssembleError> {
    let job = &job_executions.job;
    let mut outputs = Vec::with_capacity(job_executions.executions.len());
    for execution in &job_executions.executions {
        if !matches!(
            execution.status,
            ExecutionStatus::Completed | ExecutionStatus::Failed
        ) {
            continue;
        }
        outputs.push((execution, stored_output(context, job, execution).await?));
    }
    Ok(outputs)
}

/// An execution's stored output.
async fn stored_output(
    context: &ApiContext,
    job: &QueryJob,
    execution: &QueryJobExecution,
) -> Result<JsonJobOutput, AssembleError> {
    context
        .oci_storage()
        .job_output()
        .get_execution(job.config.project, execution.uuid)
        .await
        .map_err(|error| AssembleError::Storage {
            iteration: execution.iteration,
            error,
        })?
        .ok_or(AssembleError::Missing(execution.iteration))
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
        if execution.is_whole_job(job) {
            whole_job_gaps(output)
        } else {
            vec![gap(output)]
        }
    } else {
        output.results
    }
}

/// The 1 iteration of a run that failed under `allow_failure`: its non-zero exit code and standard
/// error, or exit code 1 and the error for a run with no result, with no output to process.
fn gap(output: JsonJobOutput) -> JsonIterationOutput {
    let JsonJobOutput { results, error } = output;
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
    }
}

/// The runs of a whole job an older server sent as 1 execution, which failed under
/// `allow_failure`: each run that exited non-zero is a gap, and a whole job that reported no
/// result at all is 1 gap.
fn whole_job_gaps(output: JsonJobOutput) -> Vec<JsonIterationOutput> {
    if output.results.is_empty() {
        return vec![gap(output)];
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
                }
            }
        })
        .collect()
}
