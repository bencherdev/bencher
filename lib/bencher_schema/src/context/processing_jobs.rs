use std::sync::Arc;

use dashmap::DashSet;

use crate::model::runner::JobId;

/// The jobs whose results this server is processing, so one task at a time processes a job.
///
/// The task that completed a job and the startup recovery that finds it `Completed` both claim it.
/// A restart starts with none, as every task that held one is gone.
#[derive(Clone, Default)]
pub struct ProcessingJobs {
    inner: Arc<DashSet<JobId>>,
}

impl ProcessingJobs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Claim the processing of a job until the claim drops, or `None` while another task holds it.
    pub fn claim(&self, job_id: JobId) -> Option<ProcessingClaim> {
        self.inner.insert(job_id).then(|| ProcessingClaim {
            jobs: self.clone(),
            job_id,
        })
    }
}

/// A task's claim on the processing of a job.
pub struct ProcessingClaim {
    jobs: ProcessingJobs,
    job_id: JobId,
}

impl Drop for ProcessingClaim {
    fn drop(&mut self) {
        self.jobs.inner.remove(&self.job_id);
    }
}

#[cfg(test)]
mod tests {
    use super::ProcessingJobs;
    use crate::model::runner::JobId;

    /// Kills: a claim that a second task also takes, and a claim that outlives its holder.
    #[test]
    fn one_task_at_a_time_holds_a_job() {
        let jobs = ProcessingJobs::new();
        let job = JobId::from_raw(1);
        let other = JobId::from_raw(2);

        let claim = jobs.claim(job);
        assert!(claim.is_some(), "the first claim holds the job");
        assert!(jobs.claim(job).is_none(), "a second claim waits");
        assert!(jobs.claim(other).is_some(), "another job is free");
        drop(claim);
        assert!(jobs.claim(job).is_some(), "a dropped claim frees the job");
    }
}
