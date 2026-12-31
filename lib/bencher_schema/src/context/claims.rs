use std::{hash::Hash, sync::Arc};

use bencher_json::project::report::ReportIdempotencyKey;
use dashmap::DashSet;

use crate::model::project::ProjectId;
#[cfg(feature = "plus")]
use crate::model::runner::JobId;

/// The jobs that this server is bringing to their outcome, so one task at a time counts the tries at
/// a job, completes it, and processes its results.
#[cfg(feature = "plus")]
pub type ProcessingJobs = Claims<JobId>;

/// A task's claim on a job.
#[cfg(feature = "plus")]
pub type ProcessingClaim = Claim<JobId>;

/// The runs with an idempotency key that this server is processing, so one attempt at a time writes
/// the report of its key.
pub type ProcessingRuns = Claims<(ProjectId, ReportIdempotencyKey)>;

/// An attempt's claim on its run.
pub type RunClaim = Claim<(ProjectId, ReportIdempotencyKey)>;

/// What this server is working on, each held by one task at a time.
///
/// A task that finds its work claimed leaves it to the task that holds it.
/// A restart starts with none, as every task that held one is gone.
#[derive(Clone)]
pub struct Claims<K>
where
    K: Copy + Eq + Hash,
{
    inner: Arc<DashSet<K>>,
}

impl<K> Default for Claims<K>
where
    K: Copy + Eq + Hash,
{
    fn default() -> Self {
        Self {
            inner: Arc::default(),
        }
    }
}

impl<K> Claims<K>
where
    K: Copy + Eq + Hash,
{
    /// Claim the key until the claim drops, or `None` while another task holds it.
    pub fn claim(&self, key: K) -> Option<Claim<K>> {
        self.inner.insert(key).then(|| Claim {
            claims: self.clone(),
            key,
        })
    }
}

/// A task's claim on a key.
pub struct Claim<K>
where
    K: Copy + Eq + Hash,
{
    claims: Claims<K>,
    key: K,
}

impl<K> Drop for Claim<K>
where
    K: Copy + Eq + Hash,
{
    fn drop(&mut self) {
        self.claims.inner.remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::Claims;

    /// Kills: a claim that a second task also takes, and a claim that outlives its holder.
    #[test]
    fn one_task_at_a_time_holds_a_key() {
        let claims = Claims::default();

        let claim = claims.claim(1);
        assert!(claim.is_some(), "the first claim holds the key");
        assert!(claims.claim(1).is_none(), "a second claim waits");
        assert!(claims.claim(2).is_some(), "another key is free");
        drop(claim);
        assert!(claims.claim(1).is_some(), "a dropped claim frees the key");
    }
}
