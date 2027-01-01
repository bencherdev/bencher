//! An execution is 1 run of a job's image that the server sent to a runner.
//!
//! An iteration of a job is 1 execution. The server sends a job's executions one at a time, and
//! the next only once none is in flight, so its iterations may run on different runners, one after
//! another, and between other jobs' executions. A job that asks for a profile has 1 execution more,
//! after its iterations, whose rules are in [`job_profile`](super::job_profile).

use bencher_json::{
    DateTime, JobStatus, JobUuid, Priority, Timeout,
    runner::{JOB_WAIT_TIMEOUTS, JobErrorCode, MissingProfileReason, PROFILE_RESULT_SECS},
};
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    result::QueryResult, sqlite::Sqlite,
};
use slog::Logger;

use crate::{
    context::{ApiContext, DbConnection},
    model::{
        project::{artifact::execution_paths, report::ReportId},
        runner::{JobId, QueryJob, RunnerId, UpdateJob},
    },
    schema::{self, job_execution as job_execution_table},
    write_transaction,
};

crate::macros::typed_id::typed_id!(JobExecutionId);

/// Where an execution stands.
///
/// An execution in flight is `Sent`, `Running`, or `Unknown`: its result may still arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, diesel::FromSqlRow, diesel::AsExpression)]
#[diesel(sql_type = diesel::sql_types::Integer)]
pub enum ExecutionStatus {
    /// Sent to its runner, which has not yet reported it running.
    Sent = 0,
    /// Its runner reported it running.
    Running = 1,
    /// It ran, and its output is stored.
    Completed = 2,
    /// It failed: a `Failed` message, a non-zero exit, or a run with no result.
    Failed = 3,
    /// Its job ended while it was in flight, or its runner acknowledged a cancel.
    Canceled = 4,
    /// Its runner went silent. Its result is still taken until it is overrun, as
    /// [`JobExecutions::is_overrun`] says.
    Unknown = 5,
}

impl ExecutionStatus {
    pub const IN_FLIGHT: [Self; 3] = [Self::Sent, Self::Running, Self::Unknown];

    pub fn is_in_flight(self) -> bool {
        Self::IN_FLIGHT.contains(&self)
    }
}

impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for ExecutionStatus
where
    DB: diesel::backend::Backend,
    i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
{
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, DB>,
    ) -> diesel::serialize::Result {
        match self {
            Self::Sent => 0.to_sql(out),
            Self::Running => 1.to_sql(out),
            Self::Completed => 2.to_sql(out),
            Self::Failed => 3.to_sql(out),
            Self::Canceled => 4.to_sql(out),
            Self::Unknown => 5.to_sql(out),
        }
    }
}

impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for ExecutionStatus
where
    DB: diesel::backend::Backend,
    i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
{
    fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
        match i32::from_sql(bytes)? {
            0 => Ok(Self::Sent),
            1 => Ok(Self::Running),
            2 => Ok(Self::Completed),
            3 => Ok(Self::Failed),
            4 => Ok(Self::Canceled),
            5 => Ok(Self::Unknown),
            value => Err(format!("Invalid execution status: {value}").into()),
        }
    }
}

/// The bytes of an execution's stored output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, diesel::FromSqlRow, diesel::AsExpression)]
#[diesel(sql_type = diesel::sql_types::BigInt)]
pub struct OutputSize(pub u64);

impl diesel::serialize::ToSql<diesel::sql_types::BigInt, Sqlite> for OutputSize {
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, Sqlite>,
    ) -> diesel::serialize::Result {
        out.set_value(i64::try_from(self.0)?);
        Ok(diesel::serialize::IsNull::No)
    }
}

impl<DB> diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB> for OutputSize
where
    DB: diesel::backend::Backend,
    i64: diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB>,
{
    fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
        Ok(Self(u64::try_from(i64::from_sql(bytes)?)?))
    }
}

#[derive(Debug, Clone, diesel::Queryable, diesel::Identifiable, diesel::Selectable)]
#[diesel(table_name = job_execution_table)]
pub struct QueryJobExecution {
    pub id: JobExecutionId,
    /// The UUID the runner echoes in its result, in the job's slot of the message.
    pub uuid: JobUuid,
    pub job_id: JobId,
    pub report_id: ReportId,
    pub iteration: i32,
    pub runner_id: RunnerId,
    /// The budget it was sent with: what was left of its job's timeout.
    pub timeout: Timeout,
    pub status: ExecutionStatus,
    /// The bytes of its stored output, once it has its outcome, unless an older server stored it.
    pub output_size: Option<OutputSize>,
    pub sent: DateTime,
    pub started: Option<DateTime>,
    pub ended: Option<DateTime>,
    pub last_heartbeat: DateTime,
}

impl QueryJobExecution {
    pub fn get(conn: &mut DbConnection, id: JobExecutionId) -> QueryResult<Self> {
        schema::job_execution::table
            .filter(schema::job_execution::id.eq(id))
            .first(conn)
    }

    pub fn from_uuid(conn: &mut DbConnection, uuid: JobUuid) -> QueryResult<Option<Self>> {
        use diesel::OptionalExtension as _;
        schema::job_execution::table
            .filter(schema::job_execution::uuid.eq(uuid))
            .first(conn)
            .optional()
    }

    /// Every execution of a job, in iteration order.
    pub fn of_job(conn: &mut DbConnection, job_id: JobId) -> QueryResult<Vec<Self>> {
        schema::job_execution::table
            .filter(schema::job_execution::job_id.eq(job_id))
            .order(schema::job_execution::iteration.asc())
            .load(conn)
    }

    /// Seconds of its job's time it has used: from its `Running` to its result, or to `now`
    /// while it is in flight.
    pub fn elapsed_secs(&self, now: DateTime) -> i64 {
        self.started.map_or(0, |started| {
            (self.ended.unwrap_or(now).timestamp() - started.timestamp()).max(0)
        })
    }

    /// Whether it is in flight and its runner never said that it runs it. The runner may still run it,
    /// if what it said was lost with its channel.
    pub fn is_unanswered(&self) -> bool {
        self.started.is_none() && self.status.is_in_flight()
    }

    /// Whether it holds every iteration of its job: a job an older server sent whole, under its own
    /// UUID.
    pub fn is_whole_job(&self, job: &QueryJob) -> bool {
        self.uuid == job.uuid
    }

    /// Whether it takes the job's profile, rather than run one of its iterations.
    pub fn is_profile(&self, job: &QueryJob) -> bool {
        job.config
            .profile_iteration()
            .is_some_and(|iteration| usize::try_from(self.iteration) == Ok(iteration))
    }

    /// Whether its budget and the grace period have run out, counted from its start, or from
    /// when it was sent if it never started.
    pub fn is_past_deadline(&self, now: DateTime, grace_period: std::time::Duration) -> bool {
        self.until_deadline(now, grace_period).is_none()
    }

    /// Time left until it is past its deadline, or `None` once it is.
    pub fn until_deadline(
        &self,
        now: DateTime,
        grace_period: std::time::Duration,
    ) -> Option<std::time::Duration> {
        let start = self.started.unwrap_or(self.sent);
        let elapsed = (now.timestamp() - start.timestamp()).max(0);
        let limit = timeout_limit(self.timeout, grace_period);
        u64::try_from(limit - elapsed)
            .ok()
            .map(std::time::Duration::from_secs)
    }

    /// Whether its runner has been silent for [`LONGEST_WAIT`], too long to wait for its result.
    fn is_lost(&self, now: DateTime) -> bool {
        now.timestamp() - self.last_heartbeat.timestamp() >= i64::from(u32::from(LONGEST_WAIT))
    }
}

/// A timeout plus the grace period, in seconds.
pub fn timeout_limit(timeout: Timeout, grace_period: std::time::Duration) -> i64 {
    i64::from(u32::from(timeout))
        .saturating_add(i64::try_from(grace_period.as_secs()).unwrap_or(i64::MAX))
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = job_execution_table)]
pub struct InsertJobExecution {
    pub uuid: JobUuid,
    pub job_id: JobId,
    pub report_id: ReportId,
    pub iteration: i32,
    pub runner_id: RunnerId,
    pub timeout: Timeout,
    pub status: ExecutionStatus,
    pub sent: DateTime,
    pub started: Option<DateTime>,
    pub last_heartbeat: DateTime,
}

#[derive(Debug, Default, diesel::AsChangeset)]
#[diesel(table_name = job_execution_table)]
pub struct UpdateJobExecution {
    pub status: Option<ExecutionStatus>,
    pub output_size: Option<Option<OutputSize>>,
    pub started: Option<Option<DateTime>>,
    pub ended: Option<Option<DateTime>>,
    pub last_heartbeat: Option<DateTime>,
}

impl UpdateJobExecution {
    pub fn start(now: DateTime) -> Self {
        Self {
            status: Some(ExecutionStatus::Running),
            started: Some(Some(now)),
            last_heartbeat: Some(now),
            ..Default::default()
        }
    }

    pub fn heartbeat(now: DateTime) -> Self {
        Self {
            last_heartbeat: Some(now),
            ..Default::default()
        }
    }

    pub fn end(status: ExecutionStatus, now: DateTime) -> Self {
        debug_assert!(!status.is_in_flight(), "end() called with {status:?}");
        Self {
            status: Some(status),
            ended: Some(Some(now)),
            ..Default::default()
        }
    }

    pub fn set_status(status: ExecutionStatus) -> Self {
        Self {
            status: Some(status),
            ..Default::default()
        }
    }

    /// Apply this changeset if the execution is in one of `expected`, and return the rows updated.
    pub fn execute_if_any_status(
        &self,
        conn: &mut DbConnection,
        id: JobExecutionId,
        expected: &[ExecutionStatus],
    ) -> QueryResult<usize> {
        diesel::update(
            schema::job_execution::table
                .filter(schema::job_execution::id.eq(id))
                .filter(schema::job_execution::status.eq_any(expected)),
        )
        .set(self)
        .execute(conn)
    }
}

/// The longest a job whose iterations are done waits for a runner to take its profile, and then for
/// a runner that went silent with it, since its results wait too, and neither runner may exist.
///
/// It is the longest a Free job runs, so a runner that is busy with one when the job's last
/// iteration ends is free in time. A runner that a job of a higher tier takes, or a longer job
/// holds, may not be.
const LONGEST_WAIT: Timeout = Timeout::FREE_MAX;

/// How long after its budget ran out a profile goes on. Its runner ends it within its budget, so 1 that
/// is still in flight after this costs the job's results time for nothing.
const PROFILE_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// How long before `bencher run` gives up on a job its profile's time ends. It covers
/// [`PROFILE_GRACE`], the server's next look at the job, and the next question of `bencher run`,
/// which take 5 seconds each, and the processing of the results.
const RESULTS_MARGIN_SECS: i64 = 20;

/// A job and its executions, read together.
#[derive(Debug, Clone)]
pub struct JobExecutions {
    pub job: QueryJob,
    pub executions: Vec<QueryJobExecution>,
}

/// What a job with nothing in flight does next.
#[derive(Debug, PartialEq, Eq)]
pub enum JobStep {
    /// It waits: for a result, for a runner to take its next execution, or for nothing at all.
    Wait,
    /// Every iteration has its outcome, and the job waits for no profile.
    Complete,
    /// It has iterations left and no time to run them.
    OutOfTime(String),
    /// An execution failed without `allow_failure`, and the job has not yet failed.
    Fail(String),
}

impl JobExecutions {
    pub fn get(conn: &mut DbConnection, job_id: JobId) -> QueryResult<Self> {
        Ok(Self {
            job: schema::job::table
                .filter(schema::job::id.eq(job_id))
                .first(conn)?,
            executions: QueryJobExecution::of_job(conn, job_id)?,
        })
    }

    /// The executions that ran the job's iterations, which are all but the one that takes its
    /// profile.
    pub fn measured(&self) -> impl Iterator<Item = &QueryJobExecution> {
        self.executions
            .iter()
            .filter(|execution| !execution.is_profile(&self.job))
    }

    /// Seconds of the job's timeout its executions have used, finished and in flight.
    pub fn used_secs(&self, now: DateTime) -> i64 {
        self.executions
            .iter()
            .map(|execution| execution.elapsed_secs(now))
            .sum()
    }

    /// Seconds left of the job's timeout.
    fn budget_secs(&self, now: DateTime) -> i64 {
        i64::from(u32::from(self.job.timeout)) - self.used_secs(now)
    }

    /// Seconds to bill: those its executions have used, with a profile in flight counted to its last
    /// heartbeat, where it ends if its runner is lost.
    pub fn billable_secs(&self, now: DateTime) -> i64 {
        self.executions
            .iter()
            .map(|execution| {
                execution.elapsed_secs(if execution.is_profile(&self.job) {
                    execution.last_heartbeat
                } else {
                    now
                })
            })
            .sum()
    }

    /// The code of a job that ends because this execution of it is overrun and its runner silent.
    ///
    /// There is none if the runner was silent before the job's time was up: it was lost, and nobody
    /// knows whether the job had enough time.
    pub fn silent_error_code(&self, execution: &QueryJobExecution) -> Option<JobErrorCode> {
        (self.budget_secs(execution.last_heartbeat) <= 0).then_some(JobErrorCode::JobTimeout)
    }

    /// The budget of the job's next execution, in seconds: what is left of the job's timeout, and
    /// for its profile no more than ends by [`results_due`](Self::results_due).
    pub fn next_budget_secs(&self, now: DateTime) -> i64 {
        let left = self.budget_secs(now);
        if self.is_measured() {
            left.min(self.results_due() - now.timestamp())
        } else {
            left
        }
    }

    /// When the job's results no longer wait for its profile, however long the job was in the queue,
    /// so that `bencher run`, by default, never gives up on a job with its iterations done.
    fn results_due(&self) -> i64 {
        let wait = i64::from(u32::from(self.job.timeout)) * i64::from(JOB_WAIT_TIMEOUTS);
        self.job.created.timestamp() + wait - RESULTS_MARGIN_SECS
    }

    /// Whether the server gives up on this execution of the job, which is in flight: it is overrun, or
    /// it takes the job's profile and its runner is lost.
    pub fn is_overdue(
        &self,
        execution: &QueryJobExecution,
        now: DateTime,
        grace_period: std::time::Duration,
    ) -> bool {
        self.is_overrun(execution, now, grace_period)
            || (execution.is_profile(&self.job) && execution.is_lost(now))
    }

    fn is_overdue_profile(
        &self,
        execution: &QueryJobExecution,
        now: DateTime,
        grace_period: std::time::Duration,
    ) -> bool {
        execution.is_profile(&self.job) && self.is_overdue(execution, now, grace_period)
    }

    /// Whether the execution or the job ran past its timeout and the grace period, which for the
    /// execution that takes the job's profile is at most [`PROFILE_GRACE`].
    pub fn is_overrun(
        &self,
        execution: &QueryJobExecution,
        now: DateTime,
        grace_period: std::time::Duration,
    ) -> bool {
        let execution_grace = if execution.is_profile(&self.job) {
            grace_period.min(PROFILE_GRACE)
        } else {
            grace_period
        };
        self.is_past_deadline(now, grace_period) || execution.is_past_deadline(now, execution_grace)
    }

    /// Whether the job's executions have run past its timeout and the grace period.
    pub fn is_past_deadline(&self, now: DateTime, grace_period: std::time::Duration) -> bool {
        self.used_secs(now) > timeout_limit(self.job.timeout, grace_period)
    }

    pub(super) fn has_in_flight(&self) -> bool {
        self.executions
            .iter()
            .any(|execution| execution.status.is_in_flight())
    }

    /// Whether an older server sent the job whole, as 1 execution.
    pub fn is_sent_whole(&self) -> bool {
        self.executions
            .iter()
            .any(|execution| execution.is_whole_job(&self.job))
    }

    /// Whether every iteration of the job was sent.
    fn is_measured(&self) -> bool {
        self.measured().count() >= self.job.config.iterations()
    }

    fn allow_failure(&self) -> bool {
        self.job.config.allow_failure.unwrap_or_default()
    }

    pub fn step(&self, now: DateTime) -> JobStep {
        if !is_in_progress(self.job.status) || self.executions.is_empty() || self.has_in_flight() {
            return JobStep::Wait;
        }
        if !self.allow_failure()
            && let Some(failed) = self
                .measured()
                .find(|execution| execution.status == ExecutionStatus::Failed)
        {
            return JobStep::Fail(format!("Iteration {} failed", failed.iteration + 1));
        }
        if self.is_sent_whole() {
            return JobStep::Complete;
        }
        if self.is_measured() {
            return if self.awaits_profile(now) {
                JobStep::Wait
            } else {
                JobStep::Complete
            };
        }
        if self.budget_secs(now) <= 0 {
            return JobStep::OutOfTime(format!(
                "Job timed out after {}s, with {} of {} iterations run",
                u32::from(self.job.timeout),
                self.measured().count(),
                self.job.config.iterations()
            ));
        }
        JobStep::Wait
    }

    /// Whether the job, with its iterations done and nothing in flight, waits for a runner to take
    /// its profile.
    fn awaits_profile(&self, now: DateTime) -> bool {
        self.job.config.profile_iteration().is_some()
            && self.profile().is_none()
            && self.not_taken(now).is_none()
    }

    /// The execution that takes the job's profile, once one was sent.
    pub(super) fn profile(&self) -> Option<&QueryJobExecution> {
        self.executions
            .iter()
            .find(|execution| execution.is_profile(&self.job))
    }

    /// Why the job, with its iterations done, no longer waits for its profile, though no runner has
    /// taken it, or `None` while it does.
    ///
    /// The wait is at most the time the profile had when the iterations ended, less what its runner
    /// keeps for the result, so the answer is the same at any time after it.
    pub(super) fn not_taken(&self, now: DateTime) -> Option<MissingProfileReason> {
        if self.job.priority < Priority::Free {
            return Some(MissingProfileReason::Unclaimed);
        }
        if !self
            .measured()
            .any(|execution| execution.status == ExecutionStatus::Completed)
        {
            return Some(MissingProfileReason::IterationsFailed);
        }
        let ended = self.measured_end().unwrap_or(now);
        let time_left = self.next_budget_secs(ended) - i64::from(PROFILE_RESULT_SECS);
        let wait = time_left.min(i64::from(u32::from(LONGEST_WAIT)));
        if time_left <= 0 {
            Some(MissingProfileReason::NoTimeLeft)
        } else if now.timestamp() - ended.timestamp() >= wait {
            Some(MissingProfileReason::NoRunner)
        } else {
            None
        }
    }

    /// When the last of the job's iterations ended.
    pub fn measured_end(&self) -> Option<DateTime> {
        self.measured()
            .filter_map(|execution| execution.ended)
            .max_by_key(DateTime::timestamp)
    }

    /// The status of a job in progress: `Unknown` while an execution is silent and none other is
    /// in flight, as a job of 1 execution has always been; `Running` once one has started; and
    /// `Claimed` before that.
    fn progress_status(&self) -> JobStatus {
        let unknown = self
            .executions
            .iter()
            .any(|execution| execution.status == ExecutionStatus::Unknown);
        let live = self.executions.iter().any(|execution| {
            matches!(
                execution.status,
                ExecutionStatus::Sent | ExecutionStatus::Running
            )
        });
        if unknown && !live {
            JobStatus::Unknown
        } else if self.job.started.is_some() {
            JobStatus::Running
        } else {
            JobStatus::Claimed
        }
    }

    /// The start and end of the job's report, and the billed seconds of its executions: the first
    /// iteration's start, the last iteration's end, and the sum of every execution, the profile's
    /// among them. A job with no execution, which an older server ran whole, keeps its own start and
    /// ends at `now`.
    pub fn clock(&self, now: DateTime) -> (DateTime, DateTime, i64) {
        let start = self
            .measured()
            .filter_map(|execution| execution.started)
            .min_by_key(DateTime::timestamp);
        let end = self.measured_end();
        if let (Some(start), Some(end)) = (start, end) {
            return (start, end, self.used_secs(now));
        }
        let start = self.job.started.unwrap_or(now);
        (start, now, (now.timestamp() - start.timestamp()).max(0))
    }
}

/// A job that has been sent and has no outcome yet.
pub fn is_in_progress(status: JobStatus) -> bool {
    matches!(
        status,
        JobStatus::Claimed | JobStatus::Running | JobStatus::Unknown
    )
}

/// [`end_job_failed`] under the write lock, at the time the lock is taken, so a heartbeat that held
/// the lock never billed the job to a later time than its executions end.
pub async fn end_job_failed_now(
    context: &ApiContext,
    job_id: JobId,
    error: String,
    error_code: Option<JobErrorCode>,
) -> QueryResult<bool> {
    write_transaction!(context, |conn| end_job_failed(
        conn,
        job_id,
        error,
        error_code,
        context.clock.now()
    ))
}

/// What [`cancel_execution`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Canceled {
    /// Nothing: the execution's job already had its outcome.
    Nothing,
    /// The execution and its job.
    Job,
    /// Only the execution, which takes its job's profile, so the job goes on to its outcome.
    Profile,
}

/// End an execution that will give no result, as one past its deadline or canceled by its runner,
/// as `Canceled`, and its job with it, unless the execution takes the job's profile.
///
/// The job then has `error_code` for why it ended, if there is one.
///
/// A profile's execution ends at its last sign of life, so the job, whose results are processed, is
/// never billed for a lost runner's silence.
///
/// The caller holds a write transaction, so its writes commit together.
pub fn cancel_execution(
    conn: &mut DbConnection,
    execution_id: JobExecutionId,
    error_code: Option<JobErrorCode>,
    now: DateTime,
) -> QueryResult<Canceled> {
    let execution = QueryJobExecution::get(conn, execution_id)?;
    let job = schema::job::table
        .filter(schema::job::id.eq(execution.job_id))
        .first(conn)?;
    if !execution.is_profile(&job) {
        let ended = end_job_canceled(conn, job.id, error_code, now)?;
        return Ok(if ended {
            Canceled::Job
        } else {
            Canceled::Nothing
        });
    }
    let ended = UpdateJobExecution::end(ExecutionStatus::Canceled, execution.last_heartbeat)
        .execute_if_any_status(conn, execution_id, &ExecutionStatus::IN_FLIGHT)?;
    sync_job_status(conn, job.id, now)?;
    Ok(if ended > 0 && is_in_progress(job.status) {
        Canceled::Profile
    } else {
        Canceled::Nothing
    })
}

/// [`cancel_execution`] under the write lock, at the time the lock is taken, for an execution that is
/// still there.
pub async fn cancel_execution_now(
    context: &ApiContext,
    execution: JobUuid,
    error_code: Option<JobErrorCode>,
) -> QueryResult<Canceled> {
    write_transaction!(context, |conn| {
        match QueryJobExecution::from_uuid(conn, execution)? {
            Some(execution) => {
                cancel_execution(conn, execution.id, error_code, context.clock.now())
            },
            None => Ok(Canceled::Nothing),
        }
    })
}

/// Every execution that the runner was sent and has not answered.
pub fn unanswered_executions(
    conn: &mut DbConnection,
    runner_id: RunnerId,
) -> QueryResult<Vec<QueryJobExecution>> {
    let mut executions = in_flight_executions(conn)?;
    executions.retain(|execution| execution.runner_id == runner_id && execution.is_unanswered());
    Ok(executions)
}

/// Give an execution that its runner never started back to the queue, and return whether it went.
///
/// The next claim sends the same iteration, or the profile, anew. It does not go back once its runner
/// answered it, as an upload of an artifact does too, nor once it has its outcome.
///
/// Its row is removed, since the count of a job's executions is its next iteration, and a job left with
/// none is `Pending` again. So what holds an execution while the write lock is free finds it again by
/// its UUID, or finds that it is gone.
///
/// It writes twice, so the caller holds a transaction.
pub fn return_execution(
    conn: &mut DbConnection,
    execution: JobUuid,
    now: DateTime,
) -> QueryResult<bool> {
    let Some(execution) = QueryJobExecution::from_uuid(conn, execution)? else {
        return Ok(false);
    };
    if !execution.is_unanswered() || !execution_paths(conn, execution.id)?.is_empty() {
        return Ok(false);
    }
    diesel::delete(schema::job_execution::table.filter(schema::job_execution::id.eq(execution.id)))
        .execute(conn)?;

    let job_id = execution.job_id;
    if let Some(last) = QueryJobExecution::of_job(conn, job_id)?.last() {
        UpdateJob {
            runner_id: Some(Some(last.runner_id)),
            modified: Some(now),
            ..Default::default()
        }
        .execute(conn, job_id)?;
        sync_job_status(conn, job_id, now)?;
    } else {
        UpdateJob::unclaim(now).execute_if_any_status(
            conn,
            job_id,
            &[JobStatus::Claimed, JobStatus::Running, JobStatus::Unknown],
        )?;
    }
    Ok(true)
}

/// Record that a runner ran an execution whose `Running` never arrived, which its result shows. The
/// runner starts what it is sent at once, so the execution counts as started when it was sent.
///
/// It writes twice, so the caller holds a transaction.
pub fn start_unanswered(
    conn: &mut DbConnection,
    execution: JobUuid,
    now: DateTime,
) -> QueryResult<()> {
    let Some(execution) =
        QueryJobExecution::from_uuid(conn, execution)?.filter(QueryJobExecution::is_unanswered)
    else {
        return Ok(());
    };
    UpdateJobExecution {
        status: (execution.status == ExecutionStatus::Sent).then_some(ExecutionStatus::Running),
        started: Some(Some(execution.sent)),
        ..Default::default()
    }
    .execute_if_any_status(conn, execution.id, &[execution.status])?;
    diesel::update(
        schema::job::table
            .filter(schema::job::id.eq(execution.job_id))
            .filter(schema::job::started.is_null()),
    )
    .set(UpdateJob {
        started: Some(Some(execution.sent)),
        modified: Some(now),
        ..Default::default()
    })
    .execute(conn)?;
    sync_job_status(conn, execution.job_id, now)
}

/// Give a job `Canceled` as its outcome, if it has none yet, with the code for why, and end its
/// executions in flight, whose results are then discarded as late. Returns whether this call ended
/// the job.
///
/// The caller holds a write transaction, so the 2 writes commit together.
pub fn end_job_canceled(
    conn: &mut DbConnection,
    job_id: JobId,
    error_code: Option<JobErrorCode>,
    now: DateTime,
) -> QueryResult<bool> {
    let update = UpdateJob {
        error_code: Some(error_code),
        ..UpdateJob::terminate(JobStatus::Canceled, now)
    };
    end_job_with(conn, job_id, &update, now)
}

/// [`end_job_canceled`], but with `Failed`, which records `error` too, in the same transaction, so a
/// restart never finds the job `Failed` without it and its code.
pub fn end_job_failed(
    conn: &mut DbConnection,
    job_id: JobId,
    error: String,
    error_code: Option<JobErrorCode>,
    now: DateTime,
) -> QueryResult<bool> {
    let update = UpdateJob {
        error: Some(Some(error)),
        error_code: Some(error_code),
        ..UpdateJob::terminate(JobStatus::Failed, now)
    };
    end_job_with(conn, job_id, &update, now)
}

fn end_job_with(
    conn: &mut DbConnection,
    job_id: JobId,
    update: &UpdateJob,
    now: DateTime,
) -> QueryResult<bool> {
    let updated = update.execute_if_any_status(
        conn,
        job_id,
        &[JobStatus::Claimed, JobStatus::Running, JobStatus::Unknown],
    )?;
    diesel::update(
        schema::job_execution::table
            .filter(schema::job_execution::job_id.eq(job_id))
            .filter(schema::job_execution::status.eq_any(ExecutionStatus::IN_FLIGHT)),
    )
    .set(UpdateJobExecution::end(ExecutionStatus::Canceled, now))
    .execute(conn)?;
    Ok(updated > 0)
}

/// Bring a job in progress to the status its executions give it.
pub fn sync_job_status(conn: &mut DbConnection, job_id: JobId, now: DateTime) -> QueryResult<()> {
    let job_executions = JobExecutions::get(conn, job_id)?;
    let current = job_executions.job.status;
    if !is_in_progress(current) {
        return Ok(());
    }
    let target = job_executions.progress_status();
    if target != current {
        UpdateJob::set_status(target, now).execute_if_status(conn, job_id, current)?;
    }
    Ok(())
}

/// The bytes that the job's executions stored in total, without any that an older server stored.
pub fn stored_output_bytes(conn: &mut DbConnection, job_id: JobId) -> QueryResult<u64> {
    let sizes: Vec<Option<OutputSize>> = schema::job_execution::table
        .filter(schema::job_execution::job_id.eq(job_id))
        .select(schema::job_execution::output_size)
        .load(conn)?;
    Ok(sizes
        .into_iter()
        .flatten()
        .fold(0, |total, OutputSize(size)| total.saturating_add(size)))
}

/// Every execution in flight, which startup recovery arms a heartbeat timeout for.
///
/// Written as `OR`, not `eq_any`: a bound `IN` list never matches a partial index.
pub fn in_flight_executions(conn: &mut DbConnection) -> QueryResult<Vec<QueryJobExecution>> {
    schema::job_execution::table
        .filter(
            schema::job_execution::status
                .eq(ExecutionStatus::Sent)
                .or(schema::job_execution::status.eq(ExecutionStatus::Running))
                .or(schema::job_execution::status.eq(ExecutionStatus::Unknown)),
        )
        .load(conn)
}

/// Every profile in flight that the server gives up on, as [`JobExecutions::is_overdue`] says.
pub fn overdue_profiles(
    conn: &mut DbConnection,
    now: DateTime,
    grace_period: std::time::Duration,
) -> QueryResult<Vec<QueryJobExecution>> {
    let mut overdue = Vec::new();
    for execution in in_flight_executions(conn)? {
        if JobExecutions::get(conn, execution.job_id)?.is_overdue_profile(
            &execution,
            now,
            grace_period,
        ) {
            overdue.push(execution);
        }
    }
    Ok(overdue)
}

/// [`cancel_execution`] for a profile that is still in flight and overdue under the write lock, at
/// the time the lock is taken.
pub async fn cancel_overdue_profile_now(
    context: &ApiContext,
    execution_id: JobExecutionId,
) -> QueryResult<Canceled> {
    write_transaction!(context, |conn| {
        let now = context.clock.now();
        let execution = QueryJobExecution::get(conn, execution_id)?;
        if execution.status.is_in_flight()
            && JobExecutions::get(conn, execution.job_id)?.is_overdue_profile(
                &execution,
                now,
                context.job_timeout_grace_period,
            )
        {
            cancel_execution(conn, execution_id, None, now)
        } else {
            Ok(Canceled::Nothing)
        }
    })
}

/// Every job in progress with nothing in flight: between its executions, or done with them.
pub fn jobs_between_executions(conn: &mut DbConnection) -> QueryResult<Vec<JobId>> {
    use diesel::dsl::{exists, not};

    schema::job::table
        .filter(
            schema::job::status
                .eq(JobStatus::Claimed)
                .or(schema::job::status.eq(JobStatus::Running)),
        )
        .filter(exists(
            schema::job_execution::table.filter(schema::job_execution::job_id.eq(schema::job::id)),
        ))
        .filter(not(exists(
            schema::job_execution::table
                .filter(schema::job_execution::job_id.eq(schema::job::id))
                .filter(
                    schema::job_execution::status
                        .eq(ExecutionStatus::Sent)
                        .or(schema::job_execution::status.eq(ExecutionStatus::Running))
                        .or(schema::job_execution::status.eq(ExecutionStatus::Unknown)),
                ),
        )))
        .select(schema::job::id)
        .load(conn)
}

/// Those of the jobs that have no outcome yet.
pub fn unfinished_jobs(conn: &mut DbConnection, jobs: &[JobId]) -> QueryResult<Vec<JobId>> {
    schema::job::table
        .filter(schema::job::id.eq_any(jobs))
        .filter(schema::job::status.eq_any([
            JobStatus::Pending,
            JobStatus::Claimed,
            JobStatus::Running,
            JobStatus::Unknown,
        ]))
        .select(schema::job::id)
        .load(conn)
}

/// Mark executions that were sent and never reported running as `Unknown`.
///
/// Such an execution was sent longer ago than the heartbeat timeout: its runner took it and went
/// silent. An `Unknown` execution still takes its runner's result, and its deadline ends its job
/// otherwise.
///
/// Returns the number of executions marked `Unknown`.
pub fn mark_orphaned_sent_executions_unknown(
    log: &Logger,
    conn: &mut DbConnection,
    heartbeat_timeout: std::time::Duration,
    clock: &bencher_json::Clock,
) -> usize {
    let now = clock.now();
    let cutoff =
        now - chrono::Duration::from_std(heartbeat_timeout).unwrap_or(chrono::Duration::MAX);

    let orphaned: Vec<QueryJobExecution> = match schema::job_execution::table
        .filter(schema::job_execution::status.eq(ExecutionStatus::Sent))
        .filter(schema::job_execution::sent.le(cutoff))
        .load(conn)
    {
        Ok(executions) => executions,
        Err(e) => {
            slog::error!(log, "Failed to query orphaned sent executions"; "error" => %e);
            return 0;
        },
    };

    let mut marked = 0;
    for execution in &orphaned {
        slog::warn!(log, "Marking orphaned sent execution as unknown"; "execution_id" => ?execution.id, "job_id" => ?execution.job_id);
        let updated = UpdateJobExecution::set_status(ExecutionStatus::Unknown)
            .execute_if_any_status(conn, execution.id, &[ExecutionStatus::Sent])
            .and_then(|updated| {
                sync_job_status(conn, execution.job_id, now)?;
                Ok(updated)
            });
        match updated {
            Ok(0) => {
                slog::info!(log, "Orphaned execution already changed state"; "execution_id" => ?execution.id);
            },
            Ok(_) => {
                marked += 1;
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
                    bencher_otel::JobStatusKind::Unknown,
                ));
            },
            Err(e) => {
                slog::error!(log, "Failed to mark orphaned execution as unknown"; "execution_id" => ?execution.id, "error" => %e);
            },
        }
    }

    if marked > 0 {
        slog::info!(log, "Marked orphaned sent executions as unknown"; "count" => marked);
    }
    marked
}

#[cfg(test)]
mod tests {
    use bencher_json::JobUuid;
    use diesel::connection::SimpleConnection as _;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::{
        model::{organization::OrganizationId, project::ProjectId, runner::SourceIp, spec::SpecId},
        test_util::{create_job, create_job_fixture, setup_test_db},
    };

    /// `DateTime::TEST` plus `secs`.
    fn at(secs: i64) -> DateTime {
        DateTime::try_from(DateTime::TEST.timestamp() + secs).unwrap()
    }

    fn job(timeout: u32, iter: u32, allow_failure: bool) -> QueryJob {
        QueryJob {
            id: JobId::try_from_raw(1).unwrap(),
            uuid: JobUuid::new(),
            organization_id: OrganizationId::try_from_raw(1).unwrap(),
            project_id: ProjectId::try_from_raw(1).unwrap(),
            report_id: ReportId::try_from_raw(1).unwrap(),
            source_ip: SourceIp::new(std::net::Ipv4Addr::LOCALHOST.into()),
            spec_id: SpecId::try_from_raw(1).unwrap(),
            config: serde_json::from_value(serde_json::json!({
                "registry": "https://registry.example.com",
                "project": "00000000-0000-0000-0000-000000000000",
                "digest": format!("sha256:{}", "0".repeat(64)),
                "timeout": timeout,
                "iter": iter,
                "allow_failure": allow_failure,
            }))
            .unwrap(),
            timeout: Timeout::try_from(timeout).unwrap(),
            priority: Priority::Plus,
            status: JobStatus::Running,
            error: None,
            error_code: None,
            runner_id: Some(RunnerId::try_from_raw(1).unwrap()),
            claimed: Some(DateTime::TEST),
            started: Some(DateTime::TEST),
            completed: None,
            last_heartbeat: Some(DateTime::TEST),
            last_billed_minute: None,
            processing_tries: 0,
            created: DateTime::TEST,
            modified: DateTime::TEST,
        }
    }

    /// An execution of `iteration` that started at `started` and ended at `ended`, in seconds.
    fn execution(
        iteration: i32,
        status: ExecutionStatus,
        started: Option<i64>,
        ended: Option<i64>,
    ) -> QueryJobExecution {
        QueryJobExecution {
            id: JobExecutionId::try_from_raw(iteration + 1).unwrap(),
            uuid: JobUuid::new(),
            job_id: JobId::try_from_raw(1).unwrap(),
            report_id: ReportId::try_from_raw(1).unwrap(),
            iteration,
            runner_id: RunnerId::try_from_raw(1).unwrap(),
            timeout: Timeout::try_from(100).unwrap(),
            status,
            output_size: None,
            sent: at(started.unwrap_or_default()),
            started: started.map(at),
            ended: ended.map(at),
            last_heartbeat: at(started.unwrap_or_default()),
        }
    }

    fn job_executions(job: QueryJob, executions: Vec<QueryJobExecution>) -> JobExecutions {
        JobExecutions { job, executions }
    }

    #[test]
    fn the_job_counts_only_the_time_inside_its_executions() {
        let job_executions = job_executions(
            job(100, 3, false),
            vec![
                execution(0, ExecutionStatus::Completed, Some(0), Some(20)),
                // 100 seconds of another job's executions between them
                execution(1, ExecutionStatus::Completed, Some(120), Some(140)),
                execution(2, ExecutionStatus::Running, Some(200), None),
            ],
        );
        assert_eq!(job_executions.used_secs(at(205)), 45);
        assert_eq!(job_executions.budget_secs(at(205)), 55);
        assert!(!job_executions.is_past_deadline(at(205), std::time::Duration::from_mins(1)));
        // 40 seconds of finished executions, and 121 of the one in flight, pass 100 plus 60.
        assert!(job_executions.is_past_deadline(at(321), std::time::Duration::from_mins(1)));
    }

    #[test]
    fn a_job_with_nothing_in_flight_takes_its_next_step() {
        let completed =
            |iteration| execution(iteration, ExecutionStatus::Completed, Some(0), Some(10));
        let failed = |iteration| execution(iteration, ExecutionStatus::Failed, Some(0), Some(10));
        for (job, executions, now, step) in [
            (job(100, 2, false), vec![completed(0)], 10, JobStep::Wait),
            (
                job(100, 2, false),
                vec![
                    completed(0),
                    execution(1, ExecutionStatus::Running, Some(10), None),
                ],
                10,
                JobStep::Wait,
            ),
            (
                job(100, 2, false),
                vec![completed(0), completed(1)],
                20,
                JobStep::Complete,
            ),
            (
                job(15, 3, false),
                vec![completed(0), completed(1)],
                20,
                JobStep::OutOfTime(
                    "Job timed out after 15s, with 2 of 3 iterations run".to_owned(),
                ),
            ),
            (
                job(100, 2, false),
                vec![failed(0)],
                10,
                JobStep::Fail("Iteration 1 failed".to_owned()),
            ),
            (job(100, 2, true), vec![failed(0)], 10, JobStep::Wait),
            (
                job(100, 2, true),
                vec![failed(0), completed(1)],
                20,
                JobStep::Complete,
            ),
        ] {
            let job_executions = job_executions(job, executions);
            assert_eq!(job_executions.step(at(now)), step, "{job_executions:?}");
        }
    }

    /// The job, asked for a profile.
    fn profiled(mut job: QueryJob) -> QueryJob {
        job.config.profile = Some(true);
        job
    }

    /// Kills: a wait past the job's own time or past 5 minutes, no wait at all, and a wait for the
    /// profile of a job with no time left, of an unclaimed project, or sent whole.
    #[test]
    fn a_measured_job_waits_for_its_profile_and_completes_without_it() {
        let completed = |iteration, ended| {
            execution(iteration, ExecutionStatus::Completed, Some(0), Some(ended))
        };
        let unclaimed = QueryJob {
            priority: Priority::Unclaimed,
            ..profiled(job(100, 1, false))
        };
        let whole = {
            let job = profiled(job(100, 1, false));
            let mut execution = completed(0, 10);
            execution.uuid = job.uuid;
            (job, execution)
        };
        for (job, executions, now, step) in [
            (
                profiled(job(100, 2, false)),
                vec![completed(0, 10)],
                10,
                JobStep::Wait,
            ),
            (
                profiled(job(100, 1, false)),
                vec![completed(0, 10)],
                10,
                JobStep::Wait,
            ),
            // As long as its 90 seconds left, less the 1 that a runner keeps for the result.
            (
                profiled(job(100, 1, false)),
                vec![completed(0, 10)],
                98,
                JobStep::Wait,
            ),
            (
                profiled(job(100, 1, false)),
                vec![completed(0, 10)],
                99,
                JobStep::Complete,
            ),
            // And 5 minutes at most.
            (
                profiled(job(3600, 1, false)),
                vec![completed(0, 10)],
                309,
                JobStep::Wait,
            ),
            (
                profiled(job(3600, 1, false)),
                vec![completed(0, 10)],
                310,
                JobStep::Complete,
            ),
            (
                profiled(job(10, 1, false)),
                vec![completed(0, 10)],
                10,
                JobStep::Complete,
            ),
            (unclaimed, vec![completed(0, 10)], 10, JobStep::Complete),
            (whole.0, vec![whole.1], 10, JobStep::Complete),
        ] {
            let job_executions = job_executions(job, executions);
            assert_eq!(job_executions.step(at(now)), step, "{job_executions:?}");
        }
    }

    /// The results of a job that was long in the queue wait for its profile only until just before
    /// `bencher run` gives up on them, and its profile's budget ends then too.
    ///
    /// Kills: a wait and a budget that go by the job's timeout alone.
    #[test]
    fn a_job_long_in_the_queue_has_less_time_for_its_profile() {
        let completed = execution(0, ExecutionStatus::Completed, Some(0), Some(10));
        let queued = |secs: i64| {
            job_executions(
                QueryJob {
                    created: at(-secs),
                    ..profiled(job(100, 1, false))
                },
                vec![completed.clone()],
            )
        };
        // `bencher run` waits until 200 seconds after the submit.
        let job = queued(150);
        assert_eq!(job.next_budget_secs(at(10)), 20);
        assert_eq!(job.step(at(28)), JobStep::Wait);
        assert_eq!(job.step(at(29)), JobStep::Complete);
        assert_eq!(job.not_taken(at(29)), Some(MissingProfileReason::NoRunner));
        let job = queued(170);
        assert_eq!(job.step(at(10)), JobStep::Complete);
        for now in [10, 10_000] {
            assert_eq!(
                job.not_taken(at(now)),
                Some(MissingProfileReason::NoTimeLeft)
            );
        }
    }

    /// Kills: a profile sent with no more time than its runner keeps for the result, which bills the
    /// job and fails for a reason that is not the lack of time.
    #[test]
    fn a_profile_needs_more_time_than_its_result() {
        // The job's timeout, and the seconds its iteration took, with no time in the queue.
        for (timeout, used, not_taken) in [
            (10, 0, Some(MissingProfileReason::NoTimeLeft)),
            (11, 0, None),
            (11, 1, Some(MissingProfileReason::NoTimeLeft)),
            (100, 98, None),
            (100, 99, Some(MissingProfileReason::NoTimeLeft)),
        ] {
            let job = job_executions(
                profiled(job(timeout, 1, false)),
                vec![execution(
                    0,
                    ExecutionStatus::Completed,
                    Some(0),
                    Some(used),
                )],
            );
            assert_eq!(job.not_taken(at(used)), not_taken, "{used}s of {timeout}s");
        }
    }

    /// The queue takes nothing from an iteration, whose budget is what is left of the job's timeout.
    #[test]
    fn a_job_long_in_the_queue_keeps_its_iterations_time() {
        let job = QueryJob {
            created: at(-10_000),
            ..profiled(job(100, 2, false))
        };
        let completed = execution(0, ExecutionStatus::Completed, Some(0), Some(10));
        assert_eq!(
            job_executions(job, vec![completed]).next_budget_secs(at(10)),
            90
        );
    }

    /// The server gives up on a silent profile 5 minutes after its last heartbeat, on any profile 5
    /// seconds after its budget ran out, and on an iteration only after the grace period.
    ///
    /// Kills: an iteration given up on as a profile is, a profile given up on within its budget or
    /// left to run through the grace period, and 2 rules for the end of a profile's budget.
    #[test]
    fn a_profile_is_given_up_on_before_an_iteration() {
        let grace_period = std::time::Duration::from_mins(1);
        let iteration = profiled(job(4000, 2, false));
        let profile = profiled(job(4000, 1, false));
        // The execution's budget, its last heartbeat, and the first second it is given up on.
        for (job, timeout, last_heartbeat, given_up) in [
            (&profile, 1000, 0, 300),
            (&profile, 1000, 500, 800),
            (&profile, 100, 50, 106),
            (&profile, 100, 100, 106),
            (&profile, 100, 104, 106),
            (&iteration, 1000, 0, 1061),
            (&iteration, 100, 50, 161),
        ] {
            let execution = QueryJobExecution {
                timeout: Timeout::try_from(timeout).unwrap(),
                last_heartbeat: at(last_heartbeat),
                ..execution(1, ExecutionStatus::Running, Some(0), None)
            };
            let job_executions = job_executions(job.clone(), vec![execution.clone()]);
            let overdue = |now| job_executions.is_overdue(&execution, at(now), grace_period);
            assert_eq!(
                (overdue(given_up - 1), overdue(given_up)),
                (false, true),
                "{timeout}s, last heard at {last_heartbeat}s"
            );
        }
    }

    /// Kills: a profile of a failed job or of one with every iteration failed, and one whose own end
    /// fails its job, starts another, or runs it out of time.
    #[test]
    fn a_failure_costs_a_profile_and_a_profile_costs_nothing() {
        let completed = |iteration, ended| {
            execution(iteration, ExecutionStatus::Completed, Some(0), Some(ended))
        };
        let ended = |iteration, status| execution(iteration, status, Some(10), Some(20));
        for (job, executions, now, step) in [
            (
                profiled(job(100, 1, false)),
                vec![execution(0, ExecutionStatus::Failed, Some(0), Some(10))],
                10,
                JobStep::Fail("Iteration 1 failed".to_owned()),
            ),
            (
                profiled(job(100, 1, true)),
                vec![execution(0, ExecutionStatus::Failed, Some(0), Some(10))],
                10,
                JobStep::Complete,
            ),
            (
                profiled(job(100, 2, true)),
                vec![
                    execution(0, ExecutionStatus::Failed, Some(0), Some(10)),
                    completed(1, 10),
                ],
                10,
                JobStep::Wait,
            ),
            (
                profiled(job(100, 1, false)),
                vec![
                    completed(0, 10),
                    execution(1, ExecutionStatus::Running, Some(10), None),
                ],
                500,
                JobStep::Wait,
            ),
            (
                profiled(job(100, 1, false)),
                vec![completed(0, 10), ended(1, ExecutionStatus::Completed)],
                20,
                JobStep::Complete,
            ),
            (
                profiled(job(100, 1, false)),
                vec![completed(0, 10), ended(1, ExecutionStatus::Failed)],
                20,
                JobStep::Complete,
            ),
            (
                profiled(job(15, 1, false)),
                vec![completed(0, 10), ended(1, ExecutionStatus::Canceled)],
                20,
                JobStep::Complete,
            ),
        ] {
            let job_executions = job_executions(job, executions);
            assert_eq!(job_executions.step(at(now)), step, "{job_executions:?}");
        }
    }

    /// A job an older server sent whole completes with its 1 execution, whatever its `iter`.
    #[test]
    fn a_job_sent_whole_completes_with_its_one_execution() {
        let job = job(100, 3, false);
        let mut whole = execution(0, ExecutionStatus::Completed, Some(0), Some(10));
        whole.uuid = job.uuid;
        assert_eq!(
            job_executions(job, vec![whole]).step(at(10)),
            JobStep::Complete
        );
    }

    #[test]
    fn a_job_is_unknown_only_while_nothing_else_is_live() {
        let unknown = execution(0, ExecutionStatus::Unknown, Some(0), None);
        let running = execution(1, ExecutionStatus::Running, Some(0), None);
        let completed = execution(1, ExecutionStatus::Completed, Some(0), Some(10));
        assert_eq!(
            job_executions(job(100, 2, false), vec![unknown.clone(), running]).progress_status(),
            JobStatus::Running
        );
        assert_eq!(
            job_executions(job(100, 2, false), vec![unknown, completed.clone()]).progress_status(),
            JobStatus::Unknown
        );
        assert_eq!(
            job_executions(job(100, 2, false), vec![completed]).progress_status(),
            JobStatus::Running
        );
    }

    #[test]
    fn the_report_spans_the_first_start_to_the_last_end() {
        let job_executions = job_executions(
            job(100, 2, false),
            vec![
                execution(0, ExecutionStatus::Completed, Some(30), Some(50)),
                execution(1, ExecutionStatus::Completed, Some(10), Some(40)),
            ],
        );
        let (start, end, secs) = job_executions.clock(at(1000));
        assert_eq!(
            (start.timestamp(), end.timestamp(), secs),
            (at(10).timestamp(), at(50).timestamp(), 50)
        );
    }

    /// Kills: a report that ends with the profile, and seconds that leave the profile out.
    #[test]
    fn the_report_ends_with_the_last_iteration_and_the_seconds_count_the_profile() {
        let job_executions = job_executions(
            profiled(job(100, 1, false)),
            vec![
                execution(0, ExecutionStatus::Completed, Some(10), Some(40)),
                execution(1, ExecutionStatus::Completed, Some(50), Some(70)),
            ],
        );
        let (start, end, secs) = job_executions.clock(at(1000));
        assert_eq!(
            (start.timestamp(), end.timestamp(), secs),
            (at(10).timestamp(), at(40).timestamp(), 50)
        );
    }

    #[test]
    fn a_silent_execution_has_its_own_budget_and_the_grace_period() {
        let grace_period = std::time::Duration::from_mins(1);
        let started = execution(0, ExecutionStatus::Unknown, Some(10), None);
        assert_eq!(
            started.until_deadline(at(20), grace_period),
            Some(std::time::Duration::from_secs(150))
        );
        assert!(!started.is_past_deadline(at(170), grace_period));
        assert!(started.is_past_deadline(at(171), grace_period));
        // One that never started counts from when it was sent.
        let mut sent = execution(0, ExecutionStatus::Unknown, None, None);
        sent.sent = at(5);
        assert!(sent.is_past_deadline(at(166), grace_period));
    }

    /// Kills: a job that is still to run, or runs, and counts as ended, and the other way around.
    #[test]
    fn a_job_is_unfinished_until_it_has_its_outcome() {
        let mut conn = setup_test_db();
        let fixture = create_job_fixture(&mut conn);
        let jobs: Vec<(JobStatus, JobId)> = [
            JobStatus::Pending,
            JobStatus::Claimed,
            JobStatus::Running,
            JobStatus::Unknown,
            JobStatus::Completed,
            JobStatus::Processed,
            JobStatus::Failed,
            JobStatus::Canceled,
        ]
        .into_iter()
        .map(|status| (status, create_job(&mut conn, fixture, status)))
        .collect();
        for (status, job_id) in jobs {
            let unfinished = unfinished_jobs(&mut conn, &[job_id]).unwrap();
            assert_eq!(unfinished.contains(&job_id), !status.has_run(), "{status}");
        }
    }

    /// The migration gives each job in flight 1 execution under the job's own UUID, which its
    /// runner echoes, and which holds every iteration of the job.
    #[test]
    fn migration_gives_each_job_in_flight_its_whole_job_execution() {
        use diesel_migrations::MigrationHarness as _;

        let mut conn = setup_test_db();
        let fixture = create_job_fixture(&mut conn);
        diesel::sql_query(
            "INSERT INTO runner (uuid, name, slug, key_hash, created, modified)
                VALUES ('00000000-0000-0000-0000-000000000070', 'Runner', 'runner', 'hash', 0, 0)",
        )
        .execute(&mut conn)
        .unwrap();

        conn.batch_execute("PRAGMA foreign_keys = OFF").unwrap();
        // Every later migration goes first, back to the shape this one found.
        while conn
            .revert_last_migration(crate::MIGRATIONS)
            .unwrap()
            .to_string()
            != "20261216110000"
        {}
        let jobs: Vec<(JobStatus, JobId)> = [
            JobStatus::Pending,
            JobStatus::Claimed,
            JobStatus::Running,
            JobStatus::Unknown,
            JobStatus::Processed,
        ]
        .into_iter()
        .map(|status| (status, create_job(&mut conn, fixture, status)))
        .collect();
        diesel::sql_query(
            "UPDATE job SET config = json_set(config, '$.iter', 3), claimed = 1000, last_heartbeat = 1010,
                runner_id = (SELECT id FROM runner), started = CASE status WHEN 1 THEN NULL ELSE 1005 END
                WHERE status != 0",
        )
        .execute(&mut conn)
        .unwrap();
        conn.run_pending_migrations(crate::MIGRATIONS).unwrap();
        conn.batch_execute("PRAGMA foreign_keys = ON").unwrap();

        for (status, job_id) in jobs {
            let job = QueryJob::get(&mut conn, job_id).unwrap();
            let executions = QueryJobExecution::of_job(&mut conn, job_id).unwrap();
            let expected = match status {
                JobStatus::Claimed => Some((ExecutionStatus::Sent, None)),
                JobStatus::Running => Some((ExecutionStatus::Running, Some(1005))),
                JobStatus::Unknown => Some((ExecutionStatus::Unknown, Some(1005))),
                JobStatus::Pending
                | JobStatus::Completed
                | JobStatus::Processed
                | JobStatus::Failed
                | JobStatus::Canceled => None,
            };
            let Some((execution_status, started)) = expected else {
                assert!(executions.is_empty(), "{status}");
                continue;
            };
            let [execution] = executions.as_slice() else {
                panic!("{status}: {executions:?}");
            };
            assert_eq!(
                (
                    execution.uuid,
                    execution.iteration,
                    execution.status,
                    execution.sent.timestamp(),
                    execution.started.map(|started| started.timestamp()),
                    execution.last_heartbeat.timestamp(),
                    u32::from(execution.timeout),
                ),
                (job.uuid, 0, execution_status, 1000, started, 1010, 3600),
                "{status}"
            );
            assert!(execution.is_whole_job(&job), "{status}");
        }
    }
}
