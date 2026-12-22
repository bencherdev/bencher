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
        runner::{
            job_execution::{JobExecutions, QueryJobExecution},
            job_outcome::max_output_bytes,
        },
    },
};

/// The most bytes the server keeps of why a runner failed to store an artifact.
pub const MAX_ARTIFACT_ERROR_LEN: usize = 1024;

/// What the server keeps of the profile's execution.
///
/// It is why the job has no profile, for one that is not stored by the time this is read, and the exit
/// code of a command that failed, for one that is. A command that failed is no reason for a missing
/// profile, so it is never the `failure`. What the run printed is dropped here.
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
        profile_exit_code: results
            .iter()
            .map(|run| run.exit_code)
            .find(|exit_code| *exit_code != 0),
    }
}

/// What a job's output says of the profile that the job asked for.
#[derive(Default)]
pub(super) struct ProfileOutcome {
    /// Why it has none.
    pub missing: Option<JsonMissingProfile>,
    /// The exit code of its command, if that failed. It is also here for a profile that is missing,
    /// whose row may still come.
    pub exit_code: Option<i32>,
}

/// What became of the profile of a job with its iterations done.
///
/// What cannot be read is logged and never fails the job.
pub(super) async fn profile_outcome(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
) -> ProfileOutcome {
    let job = &job_executions.job;
    if job.config.profile_iteration().is_none() || job_executions.is_sent_whole() {
        return ProfileOutcome::default();
    }
    let Some(execution) = job_executions.profile() else {
        return ProfileOutcome {
            missing: Some(not_taken(log, context, job_executions).await),
            exit_code: None,
        };
    };
    let output = context
        .oci_storage()
        .job_output()
        .get_execution(
            job.config.project,
            execution.uuid,
            max_output_bytes(context.request_body_max_bytes),
        )
        .await
        .unwrap_or_else(|e| {
            slog::warn!(log, "Failed to read what a job's profile left"; "job_id" => ?job.id, "error" => %e);
            None
        });
    let (missing, exit_code) = output.map_or((None, None), |(output, _size)| {
        (output.missing_profile, output.profile_exit_code)
    });
    let is_stored = is_stored(context, execution).await.unwrap_or_else(|e| {
        slog::warn!(log, "Failed to read whether a job's profile is stored"; "job_id" => ?job.id, "error" => %e);
        false
    });
    ProfileOutcome {
        missing: (!is_stored)
            .then(|| missing.unwrap_or_else(|| failed_with("It ended with no result".to_owned()))),
        exit_code,
    }
}

/// Why no execution took the profile.
async fn not_taken(
    log: &Logger,
    context: &ApiContext,
    job_executions: &JobExecutions,
) -> JsonMissingProfile {
    let reason = job_executions
        .not_taken(context.clock.now())
        .unwrap_or(MissingProfileReason::NoRunner);
    let error = if reason == MissingProfileReason::Unclaimed {
        claim_link(context, job_executions).await.unwrap_or_else(|e| {
            slog::warn!(log, "Failed to read how to claim a job's project"; "job_id" => ?job_executions.job.id, "error" => %e);
            None
        })
    } else {
        None
    };
    JsonMissingProfile { reason, error }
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
