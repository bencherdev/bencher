//! The execution that takes a job's profile, for a job that asks for one.
//!
//! It is 1 more execution after the job's iterations, under the number after the last of them, on
//! any runner whose version takes profiles. Its results enter no report, and it can never cost the
//! job its own: however it ends, only it ends, and the job goes on to its outcome, with why it has
//! no profile in its output. A lost one is not taken again.
//!
//! The job's results wait for it, so its time is what is left of the job's timeout, and ends before
//! `bencher run` gives up on the job. The job waits for a runner to take it, and then for a runner
//! that went silent with it, for at most 5 minutes each.

use bencher_json::{
    ArtifactPath, how_to_claim,
    runner::{
        ArtifactFailureReason, JsonIterationOutput, JsonJobOutput, JsonMissingProfile,
        MissingProfileReason,
    },
};
use dropshot::HttpError;
use slog::Logger;

use crate::{
    auth_conn,
    context::ApiContext,
    error::resource_not_found_err,
    model::{
        project::{QueryProject, artifact},
        runner::job_execution::{JobExecutions, QueryJobExecution},
    },
};

/// The most bytes the server keeps of why a runner failed to store an artifact.
pub const MAX_ARTIFACT_ERROR_LEN: usize = 1024;

/// What the server keeps of the profile's execution: only why the job has no profile.
///
/// It is read once the job has its outcome, and only if no profile is stored by then. What the run
/// printed is dropped here.
pub fn profile_output(results: &[JsonIterationOutput], failure: Option<String>) -> JsonJobOutput {
    let listed = results
        .iter()
        .flat_map(|run| run.failed_artifacts.iter().flatten())
        .find(|failed| failed.path == ArtifactPath::profile());
    let mut missing_profile = match (listed, failure) {
        (Some(failed), _) if failed.reason != Some(ArtifactFailureReason::NoFile) => {
            JsonMissingProfile {
                reason: if failed.reason == Some(ArtifactFailureReason::ArtifactLimit) {
                    MissingProfileReason::ArtifactLimit
                } else {
                    MissingProfileReason::UploadFailed
                },
                error: Some(failed.error.clone()),
            }
        },
        (_, Some(error)) => failed_with(error),
        (Some(failed), None) => failed_with(failed.error.clone()),
        (None, None) => JsonMissingProfile {
            reason: MissingProfileReason::UploadFailed,
            error: Some("The runner did not upload the file.".to_owned()),
        },
    };
    if let Some(error) = &mut missing_profile.error {
        error.truncate(error.floor_char_boundary(MAX_ARTIFACT_ERROR_LEN));
    }
    JsonJobOutput {
        results: Vec::new(),
        error: None,
        missing_profile: Some(missing_profile),
    }
}

/// Why a job with its iterations done has no profile, or `None` if it has one or never asked.
///
/// What cannot be read is logged and never fails the job.
pub(super) async fn missing_profile(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
) -> Option<JsonMissingProfile> {
    let job = &job_executions.job;
    job.config.profile_iteration()?;
    if job_executions.is_sent_whole() {
        return None;
    }
    let Some(execution) = job_executions.profile() else {
        let reason = job_executions
            .not_taken(context.clock.now())
            .unwrap_or(MissingProfileReason::NoRunner);
        let error = if reason == MissingProfileReason::Unclaimed {
            claim_link(context, job_executions).await.unwrap_or_else(|e| {
                slog::warn!(log, "Failed to read how to claim a job's project"; "job_id" => ?job.id, "error" => %e);
                None
            })
        } else {
            None
        };
        return Some(JsonMissingProfile { reason, error });
    };
    match is_stored(context, execution).await {
        Ok(true) => return None,
        Ok(false) => {},
        Err(e) => {
            slog::warn!(log, "Failed to read whether a job's profile is stored"; "job_id" => ?job.id, "error" => %e);
        },
    }
    let output = context
        .oci_storage()
        .job_output()
        .get_execution(job.config.project, execution.uuid)
        .await
        .unwrap_or_else(|e| {
            slog::warn!(log, "Failed to read what a job's profile left"; "job_id" => ?job.id, "error" => %e);
            None
        });
    Some(
        output
            .and_then(|output| output.missing_profile)
            .unwrap_or_else(|| failed_with("It ended with no result".to_owned())),
    )
}

fn failed_with(error: String) -> JsonMissingProfile {
    JsonMissingProfile {
        reason: MissingProfileReason::ExecutionFailed,
        error: Some(error),
    }
}

async fn is_stored(context: &ApiContext, execution: &QueryJobExecution) -> Result<bool, HttpError> {
    let paths = artifact::execution_paths(auth_conn!(context), execution.id)
        .map_err(resource_not_found_err!(Artifact, execution.id))?;
    Ok(paths.contains(&ArtifactPath::profile()))
}

/// How to claim the job's project, unless it was claimed since.
async fn claim_link(
    context: &ApiContext,
    job_executions: &JobExecutions,
) -> Result<Option<String>, HttpError> {
    let conn = auth_conn!(context);
    let query_organization =
        QueryProject::get(conn, job_executions.job.project_id)?.organization(conn)?;
    let is_claimed = query_organization.is_claimed(conn)?;
    Ok((!is_claimed).then(|| how_to_claim(query_organization.uuid, context.console_url.clone())))
}
