//! The tries at processing a job's results.
//!
//! Each is counted in the database before it starts and forgotten once it returns. The task that
//! tries holds the job's claim, so a count that is read under the claim is of the tries that never
//! returned.

use std::panic::AssertUnwindSafe;

use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, r2d2::R2D2Connection as _,
    result::QueryResult,
};
use futures_util::FutureExt as _;
use slog::Logger;

use crate::{
    auth_conn,
    context::{ApiContext, ProcessingClaim},
    error::issue_error,
    model::runner::{JobId, QueryJob},
    schema, write_conn,
};

/// The tries that never returned after which a start, or the server's own look at its jobs, gives a
/// job up.
const MAX_PROCESSING_TRIES: i32 = 3;

/// Why a job whose tries are used up failed, for its reader.
pub fn given_up() -> String {
    format!("None of {MAX_PROCESSING_TRIES} tries at processing the results of the job finished")
}

/// Whether no try is left to the job.
pub fn tries_used_up(job: &QueryJob) -> bool {
    job.processing_tries >= MAX_PROCESSING_TRIES
}

/// Claim a job, unless another task of the server holds it.
pub fn claim(log: &Logger, context: &ApiContext, job_id: JobId) -> Option<ProcessingClaim> {
    let claim = context.processing_jobs.claim(job_id);
    if claim.is_none() {
        slog::debug!(log, "Another task holds the job"; "job_id" => ?job_id);
    }
    claim
}

/// [`claim`] a job, then read it, so that its count holds no try that still runs.
pub async fn claim_and_read(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
) -> Option<(ProcessingClaim, QueryJob)> {
    let claim = claim(log, context, job_id)?;
    let read = async {
        QueryJob::get(auth_conn!(context), job_id).map_err(|e| {
            issue_error(
                "Failed to read a job",
                &format!("Failed to read job ({job_id})."),
                e,
            )
        })
    };
    match read.await {
        Ok(job) => Some((claim, job)),
        Err(e) => {
            slog::error!(log, "Failed to read a claimed job"; "job_id" => ?job_id, "error" => %e);
            None
        },
    }
}

/// Run `work` as a try at processing the job's results. The count commits before the work starts,
/// and whatever the work's result, its return clears the count. The caller holds the job's claim.
pub async fn count_try<F>(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
    work: F,
) -> QueryResult<F::Output>
where
    F: Future,
{
    diesel::update(schema::job::table.filter(schema::job::id.eq(job_id)))
        .set(schema::job::processing_tries.eq(schema::job::processing_tries + 1))
        .execute(write_conn!(context))?;
    let output = work.await;
    set_tries(log, context, job_id, 0).await;
    Ok(output)
}

/// Run a job's recovery, at startup or in the server's own look at its jobs, apart from what runs it
/// and from the other jobs' recovery.
///
/// A panic ends only the job's own recovery and uses up a try, wherever in it the panic comes. A stop
/// of the server drops the recovery at its next wait and sets the count back to `earlier_tries`,
/// which the recovery found.
pub async fn isolate<F>(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
    earlier_tries: i32,
    recovery: F,
) -> Result<(), RecoveryError>
where
    F: Future<Output = ()>,
{
    let recovery = AssertUnwindSafe(recovery).catch_unwind();
    match context.shutdown.run_until_cancelled(recovery).await {
        Some(Ok(())) => Ok(()),
        Some(Err(_panic)) => panicked(log, context, job_id, earlier_tries).await,
        None => {
            stopped(log, context, job_id, earlier_tries).await;
            Ok(())
        },
    }
}

/// Take back the try that a stop of the server cut short.
pub async fn stopped(log: &Logger, context: &ApiContext, job_id: JobId, earlier_tries: i32) {
    slog::info!(log, "The server stopped during the work on a job"; "job_id" => ?job_id);
    set_tries(log, context, job_id, earlier_tries).await;
}

/// Run `work` on a job apart from the work on the other jobs. A panic ends only that, uses up a try
/// after the job's `earlier_tries`, wherever in the work it comes, and gives `None`.
pub async fn contain<F>(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
    earlier_tries: i32,
    work: F,
) -> Result<Option<F::Output>, RecoveryError>
where
    F: Future,
{
    if let Ok(output) = AssertUnwindSafe(work).catch_unwind().await {
        Ok(Some(output))
    } else {
        panicked(log, context, job_id, earlier_tries).await?;
        Ok(None)
    }
}

/// Count the try that a panic ended, unless [`count_try`] has counted it already.
async fn panicked(
    log: &Logger,
    context: &ApiContext,
    job_id: JobId,
    earlier_tries: i32,
) -> Result<(), RecoveryError> {
    slog::error!(log, "The work on a job panicked"; "job_id" => ?job_id);
    if write_conn!(context).is_broken() {
        return Err(RecoveryError::OpenTransaction);
    }
    set_tries(log, context, job_id, earlier_tries.saturating_add(1)).await;
    Ok(())
}

/// Why the server cannot go on, after its recovery or its own look at its jobs.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    /// No later write would commit.
    #[error("The work on a job panicked and left its transaction open on the writer")]
    OpenTransaction,
}

async fn set_tries(log: &Logger, context: &ApiContext, job_id: JobId, tries: i32) {
    let updated = diesel::update(schema::job::table.filter(schema::job::id.eq(job_id)))
        .set(schema::job::processing_tries.eq(tries))
        .execute(write_conn!(context));
    if let Err(e) = updated {
        slog::error!(log, "Failed to set a job's processing tries"; "job_id" => ?job_id, "tries" => tries, "error" => %e);
    }
}
