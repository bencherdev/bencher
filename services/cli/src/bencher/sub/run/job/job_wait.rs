use std::time::Duration;

use bencher_client::ClientError;
use bencher_json::{
    JobStatus, JsonJob, PollTimeout, ReportUuid, Timeout,
    runner::{JOB_WAIT_TIMEOUTS, JobErrorCode, JsonJobOutput},
};
use reqwest::StatusCode;
use tokio::time::{Instant, sleep};

use crate::{BackendError, cli_eprintln_quietable};

use super::RunError;

const DEFAULT_JOB_TIMEOUT: u64 = Timeout::PLUS_DEFAULT.as_secs();

/// The wait after a request that a rate limit refused. It doubles with each refusal in a row, since a
/// limit counts the requests that it refuses too: at the pace of the polls, a full one stays full.
const RATE_LIMITED_INTERVAL: Duration = Duration::from_secs(30);
const MAX_RATE_LIMITED_INTERVAL: Duration = Duration::from_mins(5);

/// How `bencher run` waits for a remote job to reach a terminal state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobWait {
    poll_interval: PollTimeout,
    budget: WaitBudget,
}

impl JobWait {
    /// Wait for a job this run just submitted.
    pub fn submitted(poll_interval: PollTimeout, timeout: Option<Timeout>) -> Self {
        let job_timeout = timeout.map_or(DEFAULT_JOB_TIMEOUT, Timeout::as_secs);
        Self {
            poll_interval,
            budget: WaitBudget::Secs(job_timeout.saturating_mul(u64::from(JOB_WAIT_TIMEOUTS))),
        }
    }

    /// Wait for a job an earlier run submitted.
    pub fn attach(poll_interval: PollTimeout, budget: Option<Timeout>) -> Self {
        Self {
            poll_interval,
            budget: budget.map_or(WaitBudget::TwiceJobTimeout, |budget| {
                WaitBudget::Secs(budget.as_secs())
            }),
        }
    }

    /// Start to spend the budget.
    pub fn start(self) -> StartedWait {
        let Self {
            poll_interval,
            budget,
        } = self;
        StartedWait {
            poll_interval: Duration::from_secs(u64::from(u32::from(poll_interval))),
            budget_secs: budget.secs(),
            start: Instant::now(),
        }
    }
}

/// A [`JobWait`] whose budget runs, for the polls of the job and the read of its report.
#[derive(Debug)]
pub struct StartedWait {
    poll_interval: Duration,
    /// None until the first poll that the server answers, if the job sets the budget.
    budget_secs: Option<u64>,
    start: Instant,
}

impl StartedWait {
    /// Poll the job at each interval, and a last time when the budget ends.
    pub async fn until_finished<F, Fut>(
        &mut self,
        log: bool,
        mut get_job: F,
    ) -> Result<FinishedJob, RunError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<JsonJob, BackendError>>,
    {
        let mut last_status: Option<JobStatus> = None;

        loop {
            let json_job = self
                .until_not_limited(&mut get_job)
                .await
                .map_err(RunError::PollJob)?;
            let budget_secs = *self.budget_secs.get_or_insert_with(|| {
                json_job
                    .timeout
                    .as_secs()
                    .saturating_mul(u64::from(JOB_WAIT_TIMEOUTS))
            });

            let status = json_job.status;
            // Print status changes
            if !last_status.is_some_and(|ls| ls == status) {
                cli_eprintln_quietable!(log, "Job status: {status}");
                last_status = Some(status);
            }

            if let Some(finished) = FinishedJob::new(json_job) {
                return Ok(finished);
            }

            if !self.sleep(self.poll_interval).await {
                return Err(RunError::JobTimeout(budget_secs));
            }
        }
    }

    /// Send the request again for as long as a rate limit refuses it, and a last time when the budget
    /// ends, whose refusal is then the error.
    pub async fn until_not_limited<F, Fut, T>(&self, mut request: F) -> Result<T, BackendError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, BackendError>>,
    {
        let mut interval = RATE_LIMITED_INTERVAL;
        loop {
            let result = request().await;
            let is_limited = result.as_ref().is_err_and(is_rate_limited);
            if !is_limited || !self.sleep(interval.max(self.poll_interval)).await {
                return result;
            }
            interval = (interval * 2).min(MAX_RATE_LIMITED_INTERVAL);
        }
    }

    /// Sleep for the interval, or for what is left of the budget if that is less. Returns whether
    /// anything was left.
    async fn sleep(&self, interval: Duration) -> bool {
        let budget_secs = self
            .budget_secs
            .unwrap_or(DEFAULT_JOB_TIMEOUT.saturating_mul(u64::from(JOB_WAIT_TIMEOUTS)));
        let left = Duration::from_secs(budget_secs).saturating_sub(self.start.elapsed());
        if left.is_zero() {
            return false;
        }
        sleep(interval.min(left)).await;
        true
    }
}

/// Whether the API, or a proxy in front of it, refused the request for a rate limit.
fn is_rate_limited(err: &BackendError) -> bool {
    let (BackendError::Client(err)
    | BackendError::ClientMismatch { err, .. }
    | BackendError::ApiVersion(err)) = err
    else {
        return false;
    };
    matches!(err, ClientError::ErrorResponse(response)
        if response.status == StatusCode::TOO_MANY_REQUESTS)
        || matches!(
            err,
            ClientError::ProxyRefusal(StatusCode::TOO_MANY_REQUESTS)
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitBudget {
    Secs(u64),
    /// Twice the job's own timeout, read on the first poll.
    TwiceJobTimeout,
}

impl WaitBudget {
    fn secs(self) -> Option<u64> {
        match self {
            Self::Secs(secs) => Some(secs),
            Self::TwiceJobTimeout => None,
        }
    }
}

/// A job in a terminal state.
#[derive(Debug)]
pub struct FinishedJob {
    pub report: ReportUuid,
    pub outcome: JobOutcome,
    /// Why the job failed or was canceled, which the server shows to everyone who can see the job.
    pub error_code: Option<JobErrorCode>,
    pub is_sandboxed: bool,
    pub output: Option<JsonJobOutput>,
}

/// How a job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobOutcome {
    Processed,
    Failed,
    Canceled,
}

impl FinishedJob {
    fn new(json_job: JsonJob) -> Option<Self> {
        let JsonJob {
            report,
            spec,
            status,
            error_code,
            output,
            ..
        } = json_job;
        let outcome = match status {
            JobStatus::Processed => JobOutcome::Processed,
            JobStatus::Failed => JobOutcome::Failed,
            JobStatus::Canceled => JobOutcome::Canceled,
            // Non-terminal states: keep polling.
            // `Completed` means the runner finished execution and sent results,
            // but the server hasn't finished processing them into metrics/alerts yet.
            // It transitions to `Processed` (or `Failed`) once processing completes.
            // `Unknown` means the server lost contact with the runner and is waiting to hear back.
            JobStatus::Pending
            | JobStatus::Claimed
            | JobStatus::Running
            | JobStatus::Completed
            | JobStatus::Unknown => return None,
        };
        Some(Self {
            report,
            outcome,
            error_code,
            is_sandboxed: spec.sandbox.is_some(),
            output,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::future::{Ready, ready};

    use bencher_client::{ClientError, ErrorResponse};
    use bencher_json::{
        BencherResource, ErrorCode, JobStatus, JsonJob, PollTimeout, ReportUuid, Timeout,
    };
    use reqwest::StatusCode;

    use super::{FinishedJob, JobOutcome, JobWait, RunError};
    use crate::{BackendError, bencher::backend::VersionMismatch};

    const REPORT: &str = "4f6d1b2a-3c5e-4d7f-8a9b-0c1d2e3f4a5b";

    fn json_job(status: JobStatus, timeout: u32, error: Option<&str>) -> JsonJob {
        serde_json::from_value(serde_json::json!({
            "uuid": "8d2b6c4e-5f3a-4b1c-9e7d-0a1b2c3d4e5f",
            "report": REPORT,
            "status": status,
            "spec": {
                "uuid": "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
                "name": "Test Spec",
                "slug": "test-spec",
                "os": "linux",
                "architecture": "x86_64",
                "cpu": 2,
                "memory": 4096,
                "disk": 8192,
                "network": false,
                "created": "2026-01-01T00:00:00Z",
                "modified": "2026-01-01T00:00:00Z"
            },
            "timeout": timeout,
            "created": "2026-01-01T00:00:00Z",
            "modified": "2026-01-01T00:00:00Z",
            "output": error.map(|error| serde_json::json!({ "results": [], "error": error })),
        }))
        .unwrap()
    }

    /// Answer each poll with the next status, repeating the last one, and count the polls.
    fn job_statuses<'a>(
        statuses: &'a [JobStatus],
        timeout: u32,
        polls: &'a mut usize,
    ) -> impl FnMut() -> Ready<Result<JsonJob, BackendError>> + 'a {
        move || {
            let status = statuses
                .get(*polls)
                .or_else(|| statuses.last())
                .copied()
                .unwrap();
            *polls += 1;
            ready(Ok(json_job(status, timeout, None)))
        }
    }

    fn poll_interval(secs: u32) -> PollTimeout {
        PollTimeout::try_from(secs).unwrap()
    }

    fn timeout(secs: u32) -> Timeout {
        Timeout::try_from(secs).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn attach_terminal_job_returns_without_sleeping() {
        let start = tokio::time::Instant::now();
        let mut polls = 0;
        let finished = JobWait::attach(poll_interval(5), None)
            .start()
            .until_finished(false, job_statuses(&[JobStatus::Processed], 3, &mut polls))
            .await
            .unwrap();
        assert_eq!(start.elapsed(), std::time::Duration::ZERO);
        assert_eq!(polls, 1);
        assert_eq!(finished.outcome, JobOutcome::Processed);
    }

    #[tokio::test(start_paused = true)]
    async fn attach_waits_through_unknown() {
        let start = tokio::time::Instant::now();
        let mut polls = 0;
        let statuses = [
            JobStatus::Pending,
            JobStatus::Running,
            JobStatus::Unknown,
            JobStatus::Completed,
            JobStatus::Processed,
        ];
        let finished = JobWait::attach(poll_interval(5), None)
            .start()
            .until_finished(false, job_statuses(&statuses, 3600, &mut polls))
            .await
            .unwrap();
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(20));
        assert_eq!(polls, 5);
        assert_eq!(finished.outcome, JobOutcome::Processed);
    }

    #[tokio::test(start_paused = true)]
    async fn attach_budget_is_twice_job_timeout() {
        let start = tokio::time::Instant::now();
        let mut polls = 0;
        let err = JobWait::attach(poll_interval(1), None)
            .start()
            .until_finished(false, job_statuses(&[JobStatus::Running], 3, &mut polls))
            .await
            .unwrap_err();
        assert!(matches!(err, RunError::JobTimeout(6)), "{err:?}");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(6));
        assert_eq!(polls, 7);
    }

    #[tokio::test(start_paused = true)]
    async fn attach_budget_is_job_timeout_option() {
        let start = tokio::time::Instant::now();
        let mut polls = 0;
        let err = JobWait::attach(poll_interval(1), Some(timeout(4)))
            .start()
            .until_finished(false, job_statuses(&[JobStatus::Running], 30, &mut polls))
            .await
            .unwrap_err();
        assert!(matches!(err, RunError::JobTimeout(4)), "{err:?}");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(4));
        assert_eq!(polls, 5);
    }

    #[tokio::test(start_paused = true)]
    async fn submitted_polls_at_once() {
        let start = tokio::time::Instant::now();
        let mut polls = 0;
        let finished = JobWait::submitted(poll_interval(5), Some(timeout(30)))
            .start()
            .until_finished(false, job_statuses(&[JobStatus::Processed], 30, &mut polls))
            .await
            .unwrap();
        assert_eq!(start.elapsed(), std::time::Duration::ZERO);
        assert_eq!(polls, 1);
        assert_eq!(finished.outcome, JobOutcome::Processed);
    }

    #[tokio::test(start_paused = true)]
    async fn submitted_budget_is_twice_job_timeout_option() {
        let start = tokio::time::Instant::now();
        let mut polls = 0;
        // The job's own timeout plays no part: the run that submits it sets the budget.
        let err = JobWait::submitted(poll_interval(1), Some(timeout(3)))
            .start()
            .until_finished(false, job_statuses(&[JobStatus::Running], 30, &mut polls))
            .await
            .unwrap_err();
        assert!(matches!(err, RunError::JobTimeout(6)), "{err:?}");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(6));
        assert_eq!(polls, 7);
    }

    #[tokio::test(start_paused = true)]
    async fn submitted_budget_defaults_to_twice_plus_default() {
        let mut polls = 0;
        let err = JobWait::submitted(poll_interval(900), None)
            .start()
            .until_finished(false, job_statuses(&[JobStatus::Pending], 30, &mut polls))
            .await
            .unwrap_err();
        assert!(matches!(err, RunError::JobTimeout(7200)), "{err:?}");
        assert_eq!(polls, 9);
    }

    // Kills a wait that sleeps past its budget and gives up on a job that ended within it.
    #[tokio::test(start_paused = true)]
    async fn the_last_poll_comes_at_the_end_of_the_budget() {
        // The job ends 100 seconds into a wait of 120.
        for (interval, found) in [(5, 100), (90, 120), (900, 120)] {
            let start = tokio::time::Instant::now();
            let get_job = || {
                let status = if start.elapsed().as_secs() < 100 {
                    JobStatus::Running
                } else {
                    JobStatus::Processed
                };
                ready(Ok(json_job(status, 60, None)))
            };
            let finished = JobWait::submitted(poll_interval(interval), Some(timeout(60)))
                .start()
                .until_finished(false, get_job)
                .await
                .unwrap();
            assert_eq!(finished.outcome, JobOutcome::Processed);
            assert_eq!(start.elapsed().as_secs(), found, "every {interval}s");
        }
    }

    fn api_refusal(status: StatusCode, code: ErrorCode) -> ClientError {
        ClientError::ErrorResponse(Box::new(ErrorResponse {
            status,
            headers: reqwest::header::HeaderMap::new(),
            request_id: "request".to_owned(),
            error_code: Some(code.code()),
            message: "Refused".to_owned(),
        }))
    }

    fn rate_limited() -> ClientError {
        api_refusal(StatusCode::TOO_MANY_REQUESTS, ErrorCode::RateLimited)
    }

    /// Each form in which a 429 reaches the wait.
    fn rate_limits() -> [BackendError; 4] {
        [
            rate_limited().into(),
            BackendError::ClientMismatch {
                mismatch: Box::new(VersionMismatch {
                    host: "https://bencher.example".parse().unwrap(),
                    api_version: "0.0.2".to_owned(),
                    cli_version: "0.0.1".to_owned(),
                }),
                err: rate_limited(),
            },
            BackendError::ApiVersion(rate_limited()),
            ClientError::ProxyRefusal(StatusCode::TOO_MANY_REQUESTS).into(),
        ]
    }

    // Kills a wait that gives up on a job that goes on since 1 of its polls met a rate limit, of the
    // API or of a proxy, also for a CLI of another version than the server.
    #[tokio::test(start_paused = true)]
    async fn a_rate_limited_poll_does_not_end_the_wait() {
        for refusal in rate_limits() {
            let case = refusal.to_string();
            let mut answers = [
                Ok(json_job(JobStatus::Running, 60, None)),
                Err(refusal),
                Ok(json_job(JobStatus::Processed, 60, None)),
            ]
            .into_iter();
            let finished = JobWait::submitted(poll_interval(5), Some(timeout(60)))
                .start()
                .until_finished(false, || ready(answers.next().unwrap()))
                .await
                .unwrap();
            assert_eq!(finished.outcome, JobOutcome::Processed, "{case}");
        }
    }

    // Kills a pace after a refusal that never slows down, that outgrows 5 minutes, that is faster than
    // the polls, or that stays slow once a poll is answered, and a wait without end on a limit that
    // stays full.
    #[tokio::test(start_paused = true)]
    async fn refused_polls_slow_down_until_the_budget_ends() {
        // The second poll is answered, and every other one is refused, in a budget of 1,200 seconds.
        for (interval, polls_at) in [
            (
                5,
                [0, 30, 35, 65, 125, 245, 485, 785, 1085, 1200].as_slice(),
            ),
            (400, &[0, 400, 800, 1200]),
        ] {
            let start = tokio::time::Instant::now();
            let mut polls = Vec::new();
            let err = JobWait::submitted(poll_interval(interval), Some(timeout(600)))
                .start()
                .until_finished(false, || {
                    polls.push(start.elapsed().as_secs());
                    ready(if polls.len() == 2 {
                        Ok(json_job(JobStatus::Running, 600, None))
                    } else {
                        Err(rate_limited().into())
                    })
                })
                .await
                .unwrap_err();
            assert_eq!(polls, polls_at);
            assert!(matches!(err, RunError::PollJob(_)), "{err:?}");
            assert!(err.to_string().contains("429 Too Many Requests"), "{err}");
        }
    }

    // Kills a wait whose polls after a refusal keep the limit full, since the server counts those too.
    #[tokio::test(start_paused = true)]
    async fn polls_after_a_rate_limit_let_it_empty() {
        const PER_MINUTE: usize = 10;
        let start = tokio::time::Instant::now();
        let mut polls = Vec::new();
        let get_job = || {
            let now = start.elapsed().as_secs();
            let counted = polls.iter().filter(|poll| *poll + 60 > now).count();
            polls.push(now);
            ready(if counted >= PER_MINUTE {
                Err(rate_limited().into())
            } else if now < 60 {
                Ok(json_job(JobStatus::Running, 60, None))
            } else {
                Ok(json_job(JobStatus::Processed, 60, None))
            })
        };
        let finished = JobWait::submitted(poll_interval(5), Some(timeout(60)))
            .start()
            .until_finished(false, get_job)
            .await
            .unwrap();
        assert_eq!(finished.outcome, JobOutcome::Processed);
    }

    // Kills a wait for a job of an earlier run that panics, ends at once, or never ends when its first
    // poll is refused, and one whose default budget stays once the job has set its own.
    #[tokio::test(start_paused = true)]
    async fn attach_has_a_budget_before_its_first_answer() {
        let start = tokio::time::Instant::now();
        let err = JobWait::attach(poll_interval(5), None)
            .start()
            .until_finished(false, || ready(Err(rate_limited().into())))
            .await
            .unwrap_err();
        assert!(matches!(err, RunError::PollJob(_)), "{err:?}");
        assert_eq!(start.elapsed().as_secs(), 7200);

        let start = tokio::time::Instant::now();
        let mut refusals = std::iter::once(rate_limited());
        let err = JobWait::attach(poll_interval(5), None)
            .start()
            .until_finished(false, || {
                ready(refusals.next().map_or_else(
                    || Ok(json_job(JobStatus::Running, 60, None)),
                    |refusal| Err(refusal.into()),
                ))
            })
            .await
            .unwrap_err();
        assert!(matches!(err, RunError::JobTimeout(120)), "{err:?}");
        assert_eq!(start.elapsed().as_secs(), 120);
    }

    // Kills a wait that goes on after a refusal that is not for a rate limit. The client has sent the
    // request again on its own before the wait sees the API's 503 or a send timeout.
    #[tokio::test(start_paused = true)]
    async fn any_other_refusal_ends_the_wait() {
        let not_found = ErrorCode::NotFound(BencherResource::Job);
        for refusal in [
            api_refusal(StatusCode::NOT_FOUND, not_found),
            api_refusal(StatusCode::SERVICE_UNAVAILABLE, ErrorCode::ServerBusy),
            ClientError::ProxyRefusal(StatusCode::FORBIDDEN),
            ClientError::SendTimeout(35),
        ] {
            let start = tokio::time::Instant::now();
            let mut refusals = std::iter::once(refusal);
            let err = JobWait::submitted(poll_interval(5), Some(timeout(60)))
                .start()
                .until_finished(false, || ready(Err(refusals.next().unwrap().into())))
                .await
                .unwrap_err();
            assert!(matches!(err, RunError::PollJob(_)), "{err:?}");
            assert_eq!(start.elapsed(), std::time::Duration::ZERO, "{err}");
        }
    }

    // Kills a read of the report after the wait that gives up at its first refusal, and one with a
    // budget of its own.
    #[tokio::test(start_paused = true)]
    async fn the_read_after_the_wait_has_what_is_left_of_the_budget() {
        for (limited_for, read) in [(150, true), (300, false)] {
            let start = tokio::time::Instant::now();
            let mut wait = JobWait::submitted(poll_interval(5), Some(timeout(100))).start();
            wait.until_finished(false, || {
                let status = if start.elapsed().as_secs() < 100 {
                    JobStatus::Running
                } else {
                    JobStatus::Processed
                };
                ready(Ok(json_job(status, 100, None)))
            })
            .await
            .unwrap();
            let report = wait
                .until_not_limited(|| {
                    ready(if start.elapsed().as_secs() < limited_for {
                        Err(rate_limited().into())
                    } else {
                        Ok(())
                    })
                })
                .await;
            assert_eq!(report.is_ok(), read, "{report:?}");
            // Refused at 100 and 130 seconds, and sent the last time at the end of the budget of 200.
            assert_eq!(start.elapsed().as_secs(), if read { 190 } else { 200 });
        }
    }

    #[test]
    fn a_terminal_status_is_its_outcome() {
        let finished = FinishedJob::new(json_job(JobStatus::Failed, 3, Some("exit 1"))).unwrap();
        assert_eq!(finished.report, REPORT.parse::<ReportUuid>().unwrap());
        assert_eq!(finished.outcome, JobOutcome::Failed);
        assert_eq!(
            finished.output.and_then(|output| output.error).as_deref(),
            Some("exit 1")
        );
        for (status, outcome) in [
            (JobStatus::Processed, Some(JobOutcome::Processed)),
            (JobStatus::Canceled, Some(JobOutcome::Canceled)),
            (JobStatus::Pending, None),
            (JobStatus::Claimed, None),
            (JobStatus::Running, None),
            (JobStatus::Completed, None),
            (JobStatus::Unknown, None),
        ] {
            assert_eq!(
                FinishedJob::new(json_job(status, 3, None)).map(|finished| finished.outcome),
                outcome,
                "{status}"
            );
        }
    }
}
