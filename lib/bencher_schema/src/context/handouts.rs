use std::cmp::max;

use bencher_json::JobUuid;
use dashmap::{DashMap, DashSet};

use crate::model::runner::{JobId, RunnerId};

/// How often in a row a job goes back to the queue with no answer from a runner. After that it stays
/// with its last runner until its deadline, so a job that breaks every runner that reads it does not
/// take all of their time.
const MAX_RETURNS: u32 = 2;

/// What this server knows of the executions it hands to runners that its database does not hold.
///
/// That is on which of a runner's channels it sent them, which ones a runner reported on, which ones it
/// leaves to their deadline, and how often each job came back.
///
/// A runner's key belongs to 1 host at a time, since nothing tells 2 hosts with the same key apart:
/// what one says holds for both.
///
/// A runner that restarts, or that lost its network, opens a new channel while its old one can still
/// look open here, with a `Ready` that is still to be read or a poll that is still held. A restart of
/// the server forgets all of it, as it ends every channel, so every execution in flight was sent on
/// an older channel than any that opens after it.
#[derive(Default)]
pub struct Handouts {
    channels: DashMap<RunnerId, Channels>,
    reports: DashSet<(RunnerId, JobUuid)>,
    left: DashSet<(RunnerId, JobUuid)>,
    returns: DashMap<JobId, Returns>,
}

/// The places of a runner's channels, in the order they opened, from 1.
#[derive(Default)]
struct Channels {
    opened: u64,
    /// The channel that the runner last spoke on between its jobs.
    spoke: u64,
    /// The newest channel that the runner was sent an execution on.
    sent: u64,
}

/// How often in a row a job went back with no answer.
///
/// An execution that its runner answered never goes back, so the job's next one has the next iteration,
/// and all that went back since the last answer share theirs.
struct Returns {
    iteration: i32,
    count: u32,
}

/// A runner's channel, by its place among all that the runner opened.
#[derive(Debug, Clone, Copy)]
pub struct RunnerChannel {
    runner_id: RunnerId,
    place: u64,
}

impl RunnerChannel {
    pub fn runner_id(self) -> RunnerId {
        self.runner_id
    }
}

impl Handouts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&self, runner_id: RunnerId) -> RunnerChannel {
        let mut channels = self.channels.entry(runner_id).or_default();
        channels.opened += 1;
        RunnerChannel {
            runner_id,
            place: channels.opened,
        }
    }

    /// Note that the runner asks for a job on this channel, or says that it is paused. Returns whether
    /// it thereby disowns each execution it has not answered: not if one went out on a newer channel,
    /// since this message is then older than that execution.
    pub fn speaks(&self, channel: RunnerChannel) -> bool {
        let mut channels = self.channels.entry(channel.runner_id).or_default();
        channels.spoke = channel.place;
        channels.sent <= channel.place
    }

    /// Whether the runner can still be behind this channel's poll: not once it spoke on a newer one,
    /// until it asks on this one again.
    pub fn is_heard(&self, channel: RunnerChannel) -> bool {
        self.channels
            .get(&channel.runner_id)
            .is_none_or(|channels| channels.spoke <= channel.place)
    }

    /// Note that an execution goes out on this channel.
    pub fn sends(&self, channel: RunnerChannel) {
        let mut channels = self.channels.entry(channel.runner_id).or_default();
        channels.sent = max(channels.sent, channel.place);
    }

    /// Note that the runner said anything of this execution, before any of it is stored: that it runs,
    /// how it ended, or that it uploads a file of it. A database that then fails does not undo it.
    pub fn reports(&self, runner_id: RunnerId, execution: JobUuid) {
        self.reports.insert((runner_id, execution));
    }

    pub fn has_reported(&self, runner_id: RunnerId, execution: JobUuid) -> bool {
        self.reports.contains(&(runner_id, execution))
    }

    /// Note that this execution, which its runner has not answered, waits for its deadline. Returns
    /// whether that is news.
    pub fn leaves(&self, runner_id: RunnerId, execution: JobUuid) -> bool {
        self.left.insert((runner_id, execution))
    }

    /// Forget all but these executions of the runner, once the database holds the answer to each other
    /// one.
    pub fn retain_unanswered(&self, runner_id: RunnerId, unanswered: &[JobUuid]) {
        for executions in [&self.reports, &self.left] {
            executions.retain(|(holder, execution)| {
                *holder != runner_id || unanswered.contains(execution)
            });
        }
    }

    /// Whether the job's execution of this iteration may go back to the queue once more.
    pub fn may_return(&self, job_id: JobId, iteration: i32) -> bool {
        self.returns_of(job_id, iteration) < MAX_RETURNS
    }

    pub fn returned(&self, job_id: JobId, iteration: i32) {
        let count = self.returns_of(job_id, iteration) + 1;
        self.returns.insert(job_id, Returns { iteration, count });
    }

    /// The jobs whose returns are counted.
    pub fn returned_jobs(&self) -> Vec<JobId> {
        self.returns.iter().map(|returns| *returns.key()).collect()
    }

    /// Forget the returns of all but these jobs, once each other one has its outcome.
    pub fn retain_returns(&self, unfinished: &[JobId]) {
        self.returns.retain(|job_id, _| unfinished.contains(job_id));
    }

    fn returns_of(&self, job_id: JobId, iteration: i32) -> u32 {
        self.returns
            .get(&job_id)
            .filter(|returns| returns.iteration == iteration)
            .map_or(0, |returns| returns.count)
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::JobUuid;

    use super::{Handouts, MAX_RETURNS};
    use crate::model::runner::{JobId, RunnerId};

    /// Kills: a channel that is passed over though its runner spoke on it last, and a `Ready` that
    /// takes back what went out on a newer channel since an older one was sent something after it.
    #[test]
    fn the_last_word_and_the_newest_channel_count() {
        let handouts = Handouts::new();
        let runner = RunnerId::from_raw(1);
        let old = handouts.open(runner);
        let new = handouts.open(runner);
        handouts.speaks(new);
        assert!(!handouts.is_heard(old));
        handouts.speaks(old);
        assert!(handouts.is_heard(old));

        handouts.sends(new);
        handouts.sends(old);
        assert!(!handouts.speaks(old));
        assert!(handouts.speaks(new));
    }

    /// Kills: executions that pile up for as long as the server runs, and a runner that makes the
    /// server forget another's.
    #[test]
    fn only_what_the_database_lacks_is_kept() {
        let handouts = Handouts::new();
        let (runner, other) = (RunnerId::from_raw(1), RunnerId::from_raw(2));
        let (stored, unanswered) = (JobUuid::new(), JobUuid::new());
        handouts.reports(runner, stored);
        handouts.reports(runner, unanswered);
        handouts.reports(other, stored);
        for execution in [stored, unanswered] {
            assert!(handouts.leaves(runner, execution));
            assert!(!handouts.leaves(runner, execution), "no news");
        }

        handouts.retain_unanswered(runner, &[unanswered]);
        assert!(!handouts.has_reported(runner, stored));
        assert!(handouts.has_reported(runner, unanswered));
        assert!(handouts.has_reported(other, stored));
        assert!(handouts.leaves(runner, stored));
        assert!(!handouts.leaves(runner, unanswered));
    }

    /// Kills: a job of many iterations that no longer goes back because its earlier ones did, and one
    /// whose later iterations go back forever.
    #[test]
    fn each_iteration_has_its_own_returns() {
        let handouts = Handouts::new();
        let (job, other) = (JobId::from_raw(1), JobId::from_raw(2));
        for iteration in [0, 1] {
            for _ in 0..MAX_RETURNS {
                assert!(handouts.may_return(job, iteration));
                handouts.returned(job, iteration);
            }
            assert!(!handouts.may_return(job, iteration));
            assert!(handouts.may_return(other, iteration), "another job");
        }
    }
}
