use std::collections::HashMap;

use bencher_json::{JobUuid, JsonNewCallback, ProjectResourceId, SpecResourceId};

use crate::parser::run::CliRunJob;

use super::RunError;

mod callback;
mod job_wait;
mod post;

use callback::new_callback;
pub use callback::{CALLBACK_SKIPPED, callback_skipped, client_callback};
pub use job_wait::{FinishedJob, JobOutcome, JobWait, StartedWait};
pub use post::{client_github, post_notice};

#[expect(
    clippy::expect_used,
    reason = "constant 5 is always a valid PollTimeout"
)]
static DEFAULT_POLL_INTERVAL: std::sync::LazyLock<bencher_json::PollTimeout> =
    std::sync::LazyLock::new(|| {
        bencher_json::PollTimeout::try_from(5).expect("5 is a valid PollTimeout")
    });

#[derive(Debug)]
pub enum Job {
    /// Submit a new job with `--image`.
    Submit(SubmitJob),
    /// Attach to a submitted job with `--job`.
    Attach(AttachJob),
}

#[derive(Debug)]
pub struct SubmitJob {
    pub image: bencher_json::ImageReference,
    pub spec: Option<SpecResourceId>,
    pub entrypoint: Option<String>,
    pub env: Option<HashMap<String, String>>,
    pub timeout: Option<bencher_json::Timeout>,
    pub build_time: bool,
    pub profile: bool,
    pub wait: JobWait,
    pub detach: bool,
    pub callback: Option<Box<JsonNewCallback>>,
}

#[derive(Debug)]
pub struct AttachJob {
    pub project: ProjectResourceId,
    pub uuid: JobUuid,
    pub wait: JobWait,
}

impl Job {
    /// The project whose repository holds the image, if its name can be one.
    pub fn image_project(&self) -> Option<ProjectResourceId> {
        match self {
            Self::Submit(job) => job.image.project_repository()?.parse().ok(),
            Self::Attach(..) => None,
        }
    }

    pub fn new(
        cli_job: CliRunJob,
        project: Option<&ProjectResourceId>,
        build_time: bool,
    ) -> Result<Option<Self>, RunError> {
        let CliRunJob {
            image,
            job,
            spec,
            entrypoint,
            env,
            profile,
            job_timeout,
            job_poll_interval,
            detach,
            callback_url,
            callback_header,
            callback_body,
        } = cli_job;
        let poll_interval = job_poll_interval.unwrap_or(*DEFAULT_POLL_INTERVAL);
        if let Some(uuid) = job {
            return Ok(Some(Self::Attach(AttachJob {
                project: project.cloned().ok_or(RunError::JobRequiresProject)?,
                uuid,
                wait: JobWait::attach(poll_interval, job_timeout),
            })));
        }
        let callback = new_callback(callback_url, callback_header, callback_body)?.map(Box::new);
        Ok(image.map(|image| {
            Self::Submit(SubmitJob {
                image,
                spec,
                entrypoint,
                env: env.map(bencher_parser::parse_env),
                timeout: job_timeout,
                build_time,
                profile,
                wait: JobWait::submitted(poll_interval, job_timeout),
                detach,
                callback,
            })
        }))
    }
}
