//! How far the setup of a project has come, read from the rows that hold each fact.

use std::cmp::Reverse;

use bencher_github_client::{GitHubActions, GitHubHost};
use bencher_json::{
    Boundary, BranchName, CliErrorCode, DateTime, ErrorCode, GitHash, GitHubActionsIssuer,
    GitHubRepositoryId, JobStatus, JsonSetupNext, ModelTest, OAuthDevice, RepositoryUrl, Timeout,
    VersionUuid,
    project::{
        alert::AlertStatus,
        ci::{JsonSetupCi, SetupCiAccess, SetupCiJob, SetupCiReason},
        console::{ConsoleJobStatus, JsonConsoleJob},
        github::LinkedRepositoryStatus,
        report::ParseOutcome,
        setup::{
            JsonProjectSteps, JsonSetupClosed, JsonSetupKey, JsonSetupLimit, JsonSetupRun,
            JsonSetupStep, JsonSetupSteps, SetupChange, SetupProvider, SetupStepName,
            SetupStepReason, SetupStepState,
        },
    },
    runner::JobErrorCode,
};
use chrono::Duration;
use diesel::{
    Connection as _, ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _,
    OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
    connection::DefaultLoadingMode,
    dsl::{auto_type, exists, min},
    result::QueryResult,
};
use dropshot::HttpError;

use super::{
    ProjectId, QueryProject,
    branch::head_version::HeadVersionId,
    ci_access::QueryCiAccess,
    github_link::GitHubLinking,
    key::{ProjectKeyId, QueryProjectKey},
    linked_repository::QueryLinkedRepository,
    project_setup::{
        ApprovedRepository, ProjectRepository, QueryProjectSetup, SetupApproval, SetupBefore,
        SetupProgress, SetupRefusal, SetupRequest, SetupSubject, github_name,
    },
    report::{QueryReport, ReportId},
    threshold::model::QueryModel,
};
use crate::{
    context::DbConnection,
    error::issue_error,
    macros::sql::lower,
    model::{
        runner::{JobId, job::StoredErrorCode},
        stored_json::StoredJson,
    },
    schema::{self, job as job_table},
};

/// The most reports of a project, the newest first, that a run of its setup is looked for in.
const MAX_REPORTS: i64 = 1024;
/// How many of the newest pull request reports say whether the repository's jobs detach.
const DETACHED_REPORTS: i64 = 64;
/// How many of the newest jobs that failed, and of those that were canceled, are looked at for one
/// that ran out of its time.
const ENDED_JOBS: i64 = 64;
/// How long a setup hears nothing before somebody should look after the agent.
const QUIET: Duration = Duration::minutes(5);

/// Reads the steps of a project's setup, from stored rows alone.
#[derive(Clone, Copy)]
pub struct SetupStepsReader<'r> {
    pub github: &'r GitHubActions,
    /// None on a server that gives no repository CI access.
    pub issuer: Option<&'r GitHubActionsIssuer>,
    pub linking: GitHubLinking,
    /// Whether the user can manage the project. Nobody else learns of a refused request, of the
    /// setup's key, or of a repository that waits.
    pub manages: bool,
    pub now: DateTime,
}

impl SetupStepsReader<'_> {
    pub fn read(
        &self,
        conn: &mut DbConnection,
        query_project: &QueryProject,
    ) -> Result<JsonProjectSteps, HttpError> {
        // 1 snapshot, since a report ends between 2 reads, and what it reached would be missing
        conn.transaction(|conn| self.read_now(conn, query_project))
            .map_err(|error| match error {
                ReadError::Api(error) => error,
                ReadError::Database(error) => failed(query_project, error),
            })
    }

    /// What comes once a person has approved the project, by the rows from before that. An approval
    /// that makes the project has none yet. `is_given` says whether it gives its repository CI access.
    pub fn after(
        &self,
        conn: &mut DbConnection,
        query_project: Option<&QueryProject>,
        approval: SetupApproval,
        is_given: bool,
    ) -> Result<JsonSetupNext, HttpError> {
        let Some(query_project) = query_project else {
            let repository = approval.repository.as_ref();
            let repository = repository.map(ApprovedRepository::to_project_repository);
            let access = if is_given {
                SetupCiAccess::Granted
            } else {
                SetupCiAccess::Key
            };
            let has_key = has_key_step(access, repository.as_ref(), None);
            return Ok(self.next(repository.as_ref(), has_key, false));
        };
        conn.transaction(|conn| self.after_now(conn, query_project, approval, is_given))
            .map_err(|error| failed(query_project, error))
    }

    fn after_now(
        &self,
        conn: &mut DbConnection,
        query_project: &QueryProject,
        approval: SetupApproval,
        is_given: bool,
    ) -> QueryResult<JsonSetupNext> {
        let (host, issuer, now) = (self.github.host(), self.github.issuer(), self.now);
        let project_id = query_project.id;
        let before = SetupBefore::read(conn, host, issuer, project_id, now)?;
        let setup =
            QueryProjectSetup::approved(conn, host, issuer, project_id, approval, before, now)?;
        let subject = setup.subject(host);
        let repository = subject.repository();
        let own = repository.and_then(|repository| repository.to_setup_repository(host));
        let (access, reason) = if is_given {
            let link = QueryLinkedRepository::get(conn, project_id)?;
            if link.is_some_and(|link| link.is_suspended()) {
                (SetupCiAccess::None, Some(SetupCiReason::Suspended))
            } else {
                (SetupCiAccess::Granted, None)
            }
        } else {
            let (setup, own) = (Some(&setup), own.as_ref());
            let (issuer, linking) = (self.issuer, self.linking);
            let ci = QueryCiAccess::of_setup(conn, project_id, setup, own, issuer, linking, now)?;
            (ci.access, ci.reason)
        };
        let key = SetupKey::of(conn, &setup.progress, now)?;
        let newest = self.own_access(conn, project_id, repository)?;
        let has_key = has_key_step(access, repository, key.as_ref());
        let has_ci_access = has_ci_access_step(access, reason, key.as_ref(), newest.as_ref());
        Ok(self.next(repository, has_key, has_ci_access))
    }

    /// The steps after the approval, in the order of [`Facts::steps`].
    fn next(
        &self,
        repository: Option<&ProjectRepository>,
        has_key: bool,
        has_ci_access: bool,
    ) -> JsonSetupNext {
        let steps = [
            (SetupStepName::Key, has_key),
            (SetupStepName::CiAccess, has_ci_access),
            (SetupStepName::RepositoryLinked, self.can_link(repository)),
            (SetupStepName::Baseline, true),
            (SetupStepName::PullRequest, true),
            (SetupStepName::Checked, true),
        ];
        JsonSetupNext {
            provider: provider(self.github.host(), repository.map(|own| &own.url)),
            steps: steps
                .into_iter()
                .filter_map(|(step, is_there)| is_there.then_some(step))
                .collect(),
        }
    }

    /// The project's newest CI access, if it is of the setup's own repository.
    fn own_access(
        &self,
        conn: &mut DbConnection,
        project_id: ProjectId,
        own: Option<&ProjectRepository>,
    ) -> QueryResult<Option<QueryCiAccess>> {
        let (host, issuer) = (self.github.host(), self.github.issuer());
        Ok(QueryCiAccess::newest(conn, project_id)?.filter(|access| {
            own.zip(ProjectRepository::of_access(host, issuer, access))
                .is_some_and(|(own, other)| own.is(&other))
        }))
    }

    /// Whether the GitHub App can be linked to the repository.
    fn can_link(&self, repository: Option<&ProjectRepository>) -> bool {
        self.linking == GitHubLinking::Available
            && repository.is_some_and(|own| github_name(self.github.host(), &own.url).is_some())
    }

    fn read_now(
        &self,
        conn: &mut DbConnection,
        query_project: &QueryProject,
    ) -> Result<JsonProjectSteps, ReadError> {
        let Some(setup) = QueryProjectSetup::get(conn, query_project.id)? else {
            return Ok(JsonProjectSteps { setup: None });
        };
        let host = self.github.host();
        let subject = setup.subject(host);
        let own = subject
            .repository()
            .and_then(|repository| repository.to_setup_repository(host));
        let ci = QueryCiAccess::setup(
            conn,
            query_project.id,
            own.as_ref(),
            self.issuer,
            self.linking,
            self.now,
        )?;
        let facts = Facts::read(self, conn, query_project, &setup, &subject, ci)?;
        let setup = facts.into_json(conn)?;
        Ok(JsonProjectSteps { setup: Some(setup) })
    }
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error("{0}")]
    Database(#[from] diesel::result::Error),
    #[error("{0}")]
    Api(#[from] HttpError),
}

/// What the steps of a setup are computed from.
struct Facts<'f> {
    reader: &'f SetupStepsReader<'f>,
    setup: &'f QueryProjectSetup,
    subject: &'f SetupSubject<'f>,
    provider: SetupProvider,
    server_github: bool,
    ci: JsonSetupCi,
    /// The project's link, if it is of the own repository.
    link: Option<QueryLinkedRepository>,
    /// When another project of the organization linked the own repository, whose link is connected.
    linked_elsewhere: Option<DateTime>,
    /// The project's newest CI access, if it is of the own repository.
    access: Option<QueryCiAccess>,
    /// The setup's key, while it works.
    key: Option<SetupKey>,
    /// When CI last sent a report, if the credential was not the setup's key and still works.
    other_credential: Option<DateTime>,
    /// The newest run of the base branch.
    base: Option<Attempt>,
    /// The newest run of a pull request.
    pull_request: Option<Attempt>,
    /// The run that reached the baseline, if its report is left.
    baseline: Option<Attempt>,
    /// The run of the pull request that was compared, if its report is left.
    checked: Option<Compared>,
    /// The newest run whose job ran out of its time.
    limit: Option<JsonSetupLimit>,
}

impl<'f> Facts<'f> {
    fn read(
        reader: &'f SetupStepsReader<'f>,
        conn: &mut DbConnection,
        query_project: &QueryProject,
        setup: &'f QueryProjectSetup,
        subject: &'f SetupSubject<'f>,
        ci: JsonSetupCi,
    ) -> QueryResult<Self> {
        let host = reader.github.host();
        let progress = &setup.progress;
        let repository = subject.repository();
        let link = QueryLinkedRepository::get(conn, query_project.id)?.filter(|link| {
            repository
                .zip(ProjectRepository::of_link(host, link))
                .is_some_and(|(own, other)| own.is(&other))
        });
        let access = reader.own_access(conn, query_project.id, repository)?;
        let key = SetupKey::of(conn, progress, reader.now)?;

        let mut facts = Self {
            reader,
            setup,
            subject,
            provider: provider(host, repository.map(|own| &own.url)),
            server_github: repository.is_some_and(|own| github_name(host, &own.url).is_some()),
            ci,
            link,
            linked_elsewhere: None,
            access,
            key,
            other_credential: None,
            base: None,
            pull_request: None,
            baseline: Attempt::of(conn, progress.baseline_report_id)?,
            checked: Compared::of(conn, progress.checked_report_id)?,
            limit: None,
        };
        if facts.has_link_step() && facts.link.is_none() {
            facts.linked_elsewhere = facts.read_linked_elsewhere(conn, query_project)?;
        }
        // Nothing takes Checked back, so no run is looked for after it
        if progress.checked.is_none() {
            facts.read_attempts(conn, query_project.id)?;
            if reader.manages {
                facts.limit = facts.read_limit(conn, query_project.id)?;
            }
        }
        Ok(facts)
    }

    /// When another project of the organization linked the own repository, if one has and its link
    /// is connected. So the GitHub App holds the repository.
    fn read_linked_elsewhere(
        &self,
        conn: &mut DbConnection,
        query_project: &QueryProject,
    ) -> QueryResult<Option<DateTime>> {
        let Some(own) = self.subject.repository() else {
            return Ok(None);
        };
        let linked = schema::linked_repository::table
            .inner_join(schema::project::table)
            .filter(schema::linked_repository::status.eq(LinkedRepositoryStatus::Connected))
            .filter(schema::project::organization_id.eq(query_project.organization_id))
            .filter(schema::project::deleted.is_null())
            .select(min(schema::linked_repository::linked));
        if let Some(id) = own.id {
            return linked
                .filter(schema::linked_repository::repository_id.eq(id))
                .first(conn);
        }
        let Some(name) = github_name(self.reader.github.host(), &own.url) else {
            return Ok(None);
        };
        linked
            .filter(
                lower(schema::linked_repository::full_name)
                    .eq(name.to_string().to_ascii_lowercase()),
            )
            .first(conn)
    }

    /// Find the newest runs of the setup in 1 pass over the project's newest reports, which stops
    /// once it has what the steps need.
    fn read_attempts(&mut self, conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<()> {
        let github = self.reader.github;
        let has_used_key = self.key_used().is_some();
        let mut wants_ci = self.has_key_step() && !has_used_key;
        let (mut ci, mut base, mut pull_request) = (None, None, None);
        let reports = step_reports()
            .filter(schema::report::project_id.eq(project_id))
            .filter(schema::report::created.ge(self.setup.progress.started))
            .order((schema::report::created.desc(), schema::report::id.desc()))
            .limit(MAX_REPORTS)
            .select(StepReport::as_select())
            .load_iter::<StepReport, DefaultLoadingMode>(conn)?;
        for report in reports {
            let report = report?;
            let StepReport {
                report: query_report,
                branch,
                start_point,
                access,
                ..
            } = &report;
            if !self
                .subject
                .is_sender(github, query_report, access.as_ref())
            {
                continue;
            }
            if wants_ci && report.is_ci() {
                wants_ci = false;
                ci = Some(query_report.clone());
            }
            if self.subject.is_base_branch(branch, *start_point) {
                base = base.or(Some(report));
            } else if query_report.pull_request.is_some() {
                pull_request = pull_request.or(Some(report));
            }
            // A run of a pull request is of CI, so the newest one of CI has come too
            if base.is_some() && pull_request.is_some() {
                break;
            }
        }
        if let Some(ci) = ci
            && works(conn, &ci, self.reader.now)?
        {
            self.other_credential = Some(ci.created);
        }
        self.base = base.map(|report| Attempt::read(conn, report)).transpose()?;
        self.pull_request = pull_request
            .map(|report| Attempt::read(conn, report))
            .transpose()?;
        Ok(())
    }

    /// The newest run of the setup whose job ran out of its time. A later run that had enough does
    /// not hide it, since a person makes the run shorter to get there.
    fn read_limit(
        &self,
        conn: &mut DbConnection,
        project_id: ProjectId,
    ) -> QueryResult<Option<JsonSetupLimit>> {
        let mut ended = Vec::new();
        for status in [JobStatus::Failed, JobStatus::Canceled] {
            let jobs: Vec<EndedJob> = schema::job::table
                .filter(schema::job::project_id.eq(project_id))
                .filter(schema::job::status.eq(status))
                .filter(schema::job::created.ge(self.setup.progress.started))
                .order((schema::job::created.desc(), schema::job::id.desc()))
                .limit(ENDED_JOBS)
                .select(EndedJob::as_select())
                .load(conn)?;
            ended.extend(jobs);
        }
        ended.retain(|job| job.error_code == Some(JobErrorCode::JobTimeout));
        ended.sort_by_key(|job| Reverse((job.created.timestamp(), job.id)));
        for EndedJob {
            report_id, timeout, ..
        } in ended
        {
            let (report, version) = schema::report::table
                .inner_join(schema::version::table)
                .filter(schema::report::id.eq(report_id))
                .select((QueryReport::as_select(), schema::version::uuid))
                .first::<(QueryReport, VersionUuid)>(conn)?;
            if self.subject.sent(conn, self.reader.github, &report)? {
                return Ok(Some(JsonSetupLimit { version, timeout }));
            }
        }
        Ok(None)
    }

    /// When a report first came with the setup's key, if the key still works.
    fn key_used(&self) -> Option<DateTime> {
        self.key.as_ref().and(self.setup.progress.key_used)
    }

    fn has_key_step(&self) -> bool {
        has_key_step(self.ci.access, self.subject.repository(), self.key.as_ref())
    }

    fn has_ci_access_step(&self) -> bool {
        let (key, access) = (self.key.as_ref(), self.access.as_ref());
        has_ci_access_step(self.ci.access, self.ci.reason, key, access)
    }

    fn has_link_step(&self) -> bool {
        self.reader.can_link(self.subject.repository())
    }

    /// Whether the person who approved the setup can push to its repository. Their link proves it,
    /// whatever they said.
    fn push(&self) -> Option<bool> {
        let is_linked_by_approver = self
            .link
            .as_ref()
            .is_some_and(|link| link.user_id == self.setup.user_id);
        is_linked_by_approver
            .then_some(true)
            .or_else(|| self.subject.push())
    }

    /// The newest refused request, and the step that it fails, while nothing newer has come.
    fn refusal(&self) -> Option<(SetupStepName, &SetupRefusal)> {
        let progress = &self.setup.progress;
        let StoredJson(refusal) = progress.refusal.as_ref().filter(|_| self.reader.manages)?;
        let has_newer_run = [&self.base, &self.pull_request]
            .into_iter()
            .flatten()
            .any(|attempt| is_after(attempt.report.created, refusal.at));
        let is_exchange = refusal.request == SetupRequest::Exchange;
        let has_newer_exchange = is_exchange
            && self
                .access
                .as_ref()
                .and_then(|access| access.last_used)
                .is_some_and(|last_used| is_after(last_used, refusal.at));
        if has_newer_run || has_newer_exchange {
            return None;
        }
        // Only CI exchanges, and its first run can be the baseline's too
        let step = if is_exchange || progress.baseline.is_some() {
            SetupStepName::PullRequest
        } else {
            SetupStepName::Baseline
        };
        Some((step, refusal))
    }

    fn steps(&self) -> Vec<JsonSetupStep> {
        let baseline = self.baseline_step();
        let pull_request = self.pull_request_step(&baseline);
        let checked = self.checked_step(&pull_request);
        let mut steps = vec![JsonSetupStep {
            time: Some(self.setup.approved),
            ..step(SetupStepName::Approved, SetupStepState::Done)
        }];
        steps.extend(self.has_key_step().then(|| self.key_step()));
        steps.extend(
            self.has_ci_access_step()
                .then(|| step(SetupStepName::CiAccess, SetupStepState::Person)),
        );
        steps.extend(self.has_link_step().then(|| self.link_step()));
        steps.extend([baseline, pull_request, checked]);

        // A state with no time of its own holds since the last step before it was done
        let mut done = None;
        for step in &mut steps {
            if step.state != SetupStepState::Todo {
                step.time = step.time.or(done);
            }
            if step.state == SetupStepState::Done {
                done = step.time;
            }
        }
        steps
    }

    fn key_step(&self) -> JsonSetupStep {
        let done = |time| JsonSetupStep {
            time: Some(time),
            ..step(SetupStepName::Key, SetupStepState::Done)
        };
        let key = self.key.as_ref();
        if let Some(used) = self.key_used().or(self.other_credential) {
            return done(used);
        }
        if let Some(SetupKey { key, .. }) = key
            && self.is_replaced(key)
        {
            return JsonSetupStep {
                reason: Some(SetupStepReason::Replaced),
                ..done(key.creation)
            };
        }
        if let Some(checked) = self.setup.progress.checked {
            return done(checked);
        }
        if let Some(SetupKey { key, .. }) = key {
            return JsonSetupStep {
                reason: Some(SetupStepReason::Created),
                time: Some(key.creation),
                ..step(SetupStepName::Key, SetupStepState::Active)
            };
        }
        JsonSetupStep {
            reason: Some(SetupStepReason::NotCreated),
            ..step(SetupStepName::Key, SetupStepState::Person)
        }
    }

    /// Whether the CI access came in place of the key, which no report names. It stays so once that
    /// access has ended.
    fn is_replaced(&self, key: &QueryProjectKey) -> bool {
        match self.ci.access {
            SetupCiAccess::Granted => true,
            SetupCiAccess::Key => false,
            SetupCiAccess::None => self
                .access
                .as_ref()
                .is_some_and(|access| is_after(access.created, key.creation)),
        }
    }

    fn link_step(&self) -> JsonSetupStep {
        use SetupStepReason::{Administrator, Disconnected, Installed, NeedsPush, NotLinked};
        use SetupStepState::{Done, Person, Todo, Waiting};

        let setup = self.setup;
        let (state, reason, time) = if let Some(link) = &self.link {
            if link.is_connected() {
                (Done, None, Some(link.linked))
            } else if link.is_suspended() {
                (Waiting, Some(Disconnected), None)
            } else {
                (Person, Some(Disconnected), None)
            }
        } else if self.ci.reason == Some(SetupCiReason::OtherRepository) {
            (Todo, None, None)
        } else if let Some(installed) = setup.installed.or(self.linked_elsewhere) {
            (Person, Some(Installed), Some(installed))
        } else if let Some(install_requested) = setup.install_requested {
            (Waiting, Some(Administrator), Some(install_requested))
        } else if self.push() == Some(false) {
            (Waiting, Some(NeedsPush), None)
        } else {
            (Person, Some(NotLinked), None)
        };
        JsonSetupStep {
            reason,
            time,
            ..step(SetupStepName::RepositoryLinked, state)
        }
    }

    fn baseline_step(&self) -> JsonSetupStep {
        let name = SetupStepName::Baseline;
        let progress = &self.setup.progress;
        if progress.baseline.is_some() || progress.checked.is_some() {
            return JsonSetupStep {
                time: progress.baseline.or(progress.checked),
                run: self.baseline.as_ref().map(|attempt| self.run(attempt)),
                ..step(name, SetupStepState::Done)
            };
        }
        if let Some(step) = self.unfinished(name, self.base.as_ref()) {
            return step;
        }
        let is_in_pull_request = self.base.is_none() && self.pull_request.is_some();
        JsonSetupStep {
            reason: is_in_pull_request.then_some(SetupStepReason::InPullRequest),
            time: (!is_in_pull_request).then_some(progress.started),
            ..step(name, SetupStepState::Active)
        }
    }

    fn pull_request_step(&self, baseline: &JsonSetupStep) -> JsonSetupStep {
        let name = SetupStepName::PullRequest;
        if let Some(checked) = self.setup.progress.checked {
            let attempt = self.checked.as_ref().map(|compared| &compared.attempt);
            return JsonSetupStep {
                time: Some(attempt.map_or(checked, |attempt| attempt.report.created)),
                run: attempt.map(|attempt| self.run(attempt)),
                ..step(name, SetupStepState::Done)
            };
        }
        if let Some(step) = self.unfinished(name, self.pull_request.as_ref()) {
            return step;
        }
        if let Some(attempt) = &self.pull_request {
            return JsonSetupStep {
                time: Some(attempt.ended()),
                run: Some(self.run(attempt)),
                ..step(name, SetupStepState::Done)
            };
        }
        if self.push() == Some(false) {
            return JsonSetupStep {
                reason: Some(SetupStepReason::FromFork),
                ..step(name, SetupStepState::Waiting)
            };
        }
        if baseline.state != SetupStepState::Done {
            return step(name, SetupStepState::Todo);
        }
        JsonSetupStep {
            time: baseline.time,
            ..step(name, SetupStepState::Active)
        }
    }

    fn checked_step(&self, pull_request: &JsonSetupStep) -> JsonSetupStep {
        let name = SetupStepName::Checked;
        if let Some(checked) = self.setup.progress.checked {
            return JsonSetupStep {
                time: Some(checked),
                run: self.checked.as_ref().map(|compared| JsonSetupRun {
                    alerts: Some(compared.alerts),
                    boundary: compared.boundary,
                    ..self.run(&compared.attempt)
                }),
                ..step(name, SetupStepState::Done)
            };
        }
        if pull_request.state == SetupStepState::Done {
            return JsonSetupStep {
                reason: Some(SetupStepReason::NotCompared),
                time: pull_request.time,
                ..step(name, SetupStepState::Active)
            };
        }
        if self.push() == Some(false) {
            return JsonSetupStep {
                reason: Some(SetupStepReason::AfterMerge),
                ..step(name, SetupStepState::Waiting)
            };
        }
        step(name, SetupStepState::Todo)
    }

    /// The step while its newest run has not ended, or once that run or a refused request has
    /// failed it.
    fn unfinished(&self, name: SetupStepName, attempt: Option<&Attempt>) -> Option<JsonSetupStep> {
        let run = |attempt| Some(self.run(attempt));
        if let Some(attempt) = attempt
            && attempt.end == AttemptEnd::None
        {
            let is_in_pull_request =
                name == SetupStepName::Baseline && attempt.report.pull_request.is_some();
            return Some(JsonSetupStep {
                reason: is_in_pull_request.then_some(SetupStepReason::InPullRequest),
                time: Some(attempt.began()),
                run: run(attempt),
                ..step(name, SetupStepState::Active)
            });
        }
        let failed = step(name, SetupStepState::Failed);
        if let Some((_, refusal)) = self.refusal().filter(|(refused, _)| *refused == name) {
            return Some(JsonSetupStep {
                time: Some(refusal.at),
                error: Some(refusal.code.clone()),
                ..failed
            });
        }
        let attempt = attempt?;
        let (reason, error) = match attempt.end {
            AttemptEnd::None | AttemptEnd::Measured => return None,
            AttemptEnd::Failed(error) => (None, Some(error.code())),
            AttemptEnd::NoResults => (Some(SetupStepReason::NoResults), None),
        };
        Some(JsonSetupStep {
            reason,
            time: Some(attempt.ended()),
            run: run(attempt),
            error,
            ..failed
        })
    }

    fn run(&self, attempt: &Attempt) -> JsonSetupRun {
        let Attempt {
            report,
            version,
            hash,
            branch,
            job,
            ..
        } = attempt;
        JsonSetupRun {
            report: report.uuid,
            version: *version,
            branch: branch.clone(),
            hash: hash.clone(),
            pull_request: report.pull_request,
            url: self.pull_request_url(report),
            job: job.and_then(StepJob::to_json),
            alerts: None,
            boundary: None,
        }
    }

    /// The page of the report's pull request in the own repository. A run can say anything of its
    /// repository, so the link is never to the one that it names.
    fn pull_request_url(&self, report: &QueryReport) -> Option<url::Url> {
        let own = self
            .subject
            .repository()
            .filter(|_| self.shows_repository())?;
        let number = report.pull_request?;
        let host = self.reader.github.host();
        if self.subject.names_other(host, report.repository.as_ref()) {
            return None;
        }
        let page = match self.provider {
            SetupProvider::GitHub => "pull",
            SetupProvider::GitLab => "-/merge_requests",
            SetupProvider::Other => return None,
        };
        format!("{}/{page}/{number}", own.url).parse().ok()
    }

    /// Whether the user may see the setup's own repository, which waits while another one holds the
    /// project.
    fn shows_repository(&self) -> bool {
        self.reader.manages || self.setup.wanted.is_none()
    }

    /// What the workflows of the repository still have to change, which only stored facts tell, so
    /// that each change ends once a job shows it.
    fn change(
        &self,
        conn: &mut DbConnection,
        pull_request: SetupStepState,
    ) -> QueryResult<Option<SetupChange>> {
        if !self.reader.manages {
            return Ok(None);
        }
        // A key wins over the CI access, so a job that signed in without one has dropped it
        let is_dropped = |key: &SetupKey| {
            self.access
                .as_ref()
                .and_then(|access| access.last_used)
                .is_some_and(|last_used| {
                    key.last_report
                        .is_none_or(|last_report| is_after(last_used, last_report))
                })
        };
        if self.ci.access == SetupCiAccess::Granted
            && self.key.as_ref().is_some_and(|key| !is_dropped(key))
        {
            return Ok(Some(SetupChange::DropKey));
        }
        let checked = self.checked.as_ref().map(|compared| &compared.attempt);
        let compared = checked.or(self.pull_request.as_ref());
        let waits_for_job = pull_request == SetupStepState::Done
            && self.ci.job == SetupCiJob::Detach
            && compared.is_some_and(|attempt| attempt.job.is_some());
        let Some(link) = self.link.as_ref().filter(|_| waits_for_job) else {
            return Ok(None);
        };
        let setup = self.setup;
        // From the reports to their posts: a repository can have a great many posts
        let newest = schema::report::table
            .filter(schema::report::project_id.eq(setup.project_id))
            .filter(schema::report::pull_request.is_not_null())
            .filter(schema::report::created.ge(setup.progress.started))
            .order(schema::report::created.desc())
            .limit(DETACHED_REPORTS)
            .select(schema::report::id);
        let jobs: Vec<JobId> = schema::job::table
            .filter(schema::job::report_id.eq_any(newest))
            .select(schema::job::id)
            .load(conn)?;
        let posts: Vec<GitHubRepositoryId> = schema::job_github::table
            .filter(schema::job_github::job_id.eq_any(jobs))
            .select(schema::job_github::repository_id)
            .load(conn)?;
        let is_detached = posts.contains(&link.repository_id);
        Ok((!is_detached).then_some(SetupChange::Detach))
    }

    /// When the setup last heard from its agent, from CI, or from a person who changed it. A run, an
    /// exchange, and a grant have their own times. So have the baseline and Checked, which stay when their
    /// reports go, and Checked ends a refusal.
    fn last_request(&self) -> DateTime {
        let setup = self.setup;
        let progress = &setup.progress;
        let refused = progress
            .refusal
            .as_ref()
            .map(|StoredJson(refusal)| refusal.at);
        let access = self.access.as_ref();
        let given = access.map(|access| access.created);
        let used = access.and_then(|access| access.last_used);
        // A run that reached a step had ended by then, and its time stays when its report goes
        let reached = [progress.baseline, progress.checked];
        let runs = [&self.base, &self.pull_request]
            .into_iter()
            .flatten()
            .map(Attempt::ended);
        [progress.last_request, refused, given, used]
            .into_iter()
            .chain(reached)
            .flatten()
            .chain([progress.started])
            .chain(runs)
            .fold(setup.approved, |newest, time| {
                if is_after(time, newest) { time } else { newest }
            })
    }

    /// Whether nothing has come for a while from an agent that somebody waits for.
    fn is_quiet(&self, steps: &[JsonSetupStep], last_request: DateTime) -> bool {
        let is_running = steps
            .iter()
            .filter_map(|step| step.run.as_ref()?.job.as_ref())
            .any(|job| {
                matches!(
                    job.status,
                    ConsoleJobStatus::Queued | ConsoleJobStatus::Running
                )
            });
        // The baseline is there, and the pull request of the fork waits for its merge
        let waits_for_merge = self.setup.progress.baseline.is_some()
            && steps
                .iter()
                .any(|step| step.reason == Some(SetupStepReason::FromFork));
        !self.setup.is_over()
            && !is_running
            && !waits_for_merge
            && (last_request + QUIET).timestamp() <= self.reader.now.timestamp()
    }

    fn into_json(self, conn: &mut DbConnection) -> QueryResult<JsonSetupSteps> {
        let setup = self.setup;
        let steps = self.steps();
        let pull_request = steps
            .iter()
            .find(|step| step.step == SetupStepName::PullRequest)
            .map_or(SetupStepState::Todo, |step| step.state);
        let change = self.change(conn, pull_request)?;
        let device: Option<Option<OAuthDevice>> = setup
            .grant_id
            .map(|grant_id| {
                schema::oauth_grant::table
                    .filter(schema::oauth_grant::id.eq(grant_id))
                    .select(schema::oauth_grant::device)
                    .first(conn)
            })
            .transpose()?;
        let closed = setup
            .progress
            .closed
            .zip(setup.progress.closed_by)
            .map(|(at, closed_by)| {
                schema::user::table
                    .filter(schema::user::id.eq(closed_by))
                    .select(schema::user::name)
                    .first(conn)
                    .map(|user| JsonSetupClosed { at, user })
            })
            .transpose()?;
        let last_request = self.last_request();
        let quiet = self.is_quiet(&steps, last_request);
        let push = self.push();
        let shows_repository = self.shows_repository();
        let Self {
            reader: SetupStepsReader { manages, now, .. },
            subject,
            provider,
            server_github,
            ci,
            key,
            limit,
            ..
        } = self;
        Ok(JsonSetupSteps {
            now: *now,
            repository: subject
                .repository()
                .filter(|_| shows_repository)
                .map(|repository| repository.url.clone()),
            provider,
            server_github,
            default_branch: subject.default_branch().cloned(),
            push,
            device: device.flatten(),
            ci: if *manages {
                ci
            } else {
                JsonSetupCi {
                    reason: None,
                    repository: None,
                    ..ci
                }
            },
            wanted: setup
                .wanted
                .as_ref()
                .filter(|_| *manages)
                .map(|StoredJson(wanted)| wanted.repository.clone()),
            steps,
            last_request,
            quiet,
            key: key.filter(|_| *manages).map(SetupKey::into_json),
            limit,
            change,
            checked: setup.progress.checked,
            closed,
        })
    }
}

/// Whether the setup has the step for a key. One with no repository yet asks for none: the CI of its
/// repository may need none.
fn has_key_step(
    access: SetupCiAccess,
    repository: Option<&ProjectRepository>,
    key: Option<&SetupKey>,
) -> bool {
    key.is_some() || (access == SetupCiAccess::Key && repository.is_some())
}

/// Whether the setup has the step for a person who gives CI access again. A project that another
/// repository holds waits for its change in this step, whatever key its CI has.
fn has_ci_access_step(
    access: SetupCiAccess,
    reason: Option<SetupCiReason>,
    key: Option<&SetupKey>,
    newest: Option<&QueryCiAccess>,
) -> bool {
    access == SetupCiAccess::None
        && (reason == Some(SetupCiReason::OtherRepository) || !is_key_in_use(key, newest))
}

/// Whether CI uses the setup's key now, and not the CI access that it had or was given since.
fn is_key_in_use(key: Option<&SetupKey>, access: Option<&QueryCiAccess>) -> bool {
    let Some(last_report) = key.and_then(|key| key.last_report) else {
        return false;
    };
    access.is_none_or(|access| {
        is_after(last_report, access.created)
            && access
                .last_used
                .is_none_or(|last_used| is_after(last_report, last_used))
    })
}

fn failed(query_project: &QueryProject, error: diesel::result::Error) -> HttpError {
    let message = format!(
        "Failed to read the setup steps of project ({})",
        query_project.uuid
    );
    issue_error(&message, &message, error)
}

fn step(step: SetupStepName, state: SetupStepState) -> JsonSetupStep {
    JsonSetupStep {
        step,
        state,
        reason: None,
        time: None,
        run: None,
        error: None,
    }
}

/// Whether `time` is after `other`. The database stores whole seconds.
fn is_after(time: DateTime, other: DateTime) -> bool {
    other.timestamp() < time.timestamp()
}

/// Where the repository is, by its host.
fn provider(host: &GitHubHost, repository: Option<&RepositoryUrl>) -> SetupProvider {
    let Some(repository) = repository else {
        return SetupProvider::Other;
    };
    if github_name(host, repository).is_some() {
        return SetupProvider::GitHub;
    }
    let url: Option<url::Url> = repository.to_string().parse().ok();
    match url.as_ref().and_then(url::Url::host_str) {
        Some("github.com") => SetupProvider::GitHub,
        Some(host) if host.split('.').any(|label| label == "gitlab") => SetupProvider::GitLab,
        Some(_) | None => SetupProvider::Other,
    }
}

/// Whether the credential that sent the report still works, if it was a key of the project or a
/// person's own one. A report does not say which of a person's credentials it was.
fn works(conn: &mut DbConnection, report: &QueryReport, now: DateTime) -> QueryResult<bool> {
    if let Some(key_id) = report.project_key_id {
        return Ok(live_key(conn, key_id, now)?.is_some());
    }
    Ok(report.ci_access_id.is_none() && report.user_id.is_some())
}

fn live_key(
    conn: &mut DbConnection,
    key_id: ProjectKeyId,
    now: DateTime,
) -> QueryResult<Option<QueryProjectKey>> {
    let key: QueryProjectKey = schema::project_key::table.find(key_id).first(conn)?;
    Ok(Some(key).filter(|key| key.is_live(now)))
}

/// The project key that the setup made, and when a report last came with it.
struct SetupKey {
    key: QueryProjectKey,
    last_report: Option<DateTime>,
}

impl SetupKey {
    /// The key of the setup with this progress, if it has one that still works.
    fn of(
        conn: &mut DbConnection,
        progress: &SetupProgress,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        progress
            .project_key_id
            .map(|key_id| Self::read(conn, key_id, progress.key_used, now))
            .transpose()
            .map(Option::flatten)
    }

    /// The key, if it still works. A report came with it at `used`, whether or not one is left.
    fn read(
        conn: &mut DbConnection,
        key_id: ProjectKeyId,
        used: Option<DateTime>,
        now: DateTime,
    ) -> QueryResult<Option<Self>> {
        let Some(key) = live_key(conn, key_id, now)? else {
            return Ok(None);
        };
        let last_report = schema::report::table
            .filter(schema::report::project_key_id.eq(key_id))
            .order(schema::report::id.desc())
            .select(schema::report::created)
            .first(conn)
            .optional()?
            .or(used);
        Ok(Some(Self { key, last_report }))
    }

    fn into_json(self) -> JsonSetupKey {
        let Self { key, last_report } = self;
        JsonSetupKey {
            uuid: key.uuid,
            creation: key.creation,
            last_report,
        }
    }
}

#[auto_type]
fn step_reports() -> _ {
    schema::report::table
        .inner_join(
            schema::head::table.inner_join(
                schema::branch::table.on(schema::head::branch_id.eq(schema::branch::id)),
            ),
        )
        .inner_join(schema::version::table)
        .left_join(schema::ci_access::table)
}

/// A report with what tells whose run it is, and on which branch.
#[derive(diesel::Queryable, diesel::Selectable)]
#[diesel(table_name = schema::report)]
struct StepReport {
    #[diesel(embed)]
    report: QueryReport,
    #[diesel(select_expression = schema::version::uuid)]
    version: VersionUuid,
    #[diesel(select_expression = schema::version::hash)]
    hash: Option<GitHash>,
    #[diesel(select_expression = schema::branch::name)]
    branch: BranchName,
    #[diesel(select_expression = schema::head::start_point_id)]
    start_point: Option<HeadVersionId>,
    /// The CI access that sent it.
    #[diesel(embed)]
    access: Option<QueryCiAccess>,
}

impl StepReport {
    /// Whether CI sent it, and no person from their own machine.
    fn is_ci(&self) -> bool {
        let QueryReport {
            project_key_id,
            ci_access_id,
            repository,
            pull_request,
            ..
        } = &self.report;
        project_key_id.is_some()
            || ci_access_id.is_some()
            || repository.is_some()
            || pull_request.is_some()
    }
}

/// A run of the setup, and how it ended.
struct Attempt {
    report: QueryReport,
    version: VersionUuid,
    hash: Option<GitHash>,
    branch: BranchName,
    /// None for a run that sent its results itself.
    job: Option<StepJob>,
    end: AttemptEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttemptEnd {
    /// It has not ended. The results of a job can still fail, and go, until the last of them is in.
    None,
    Failed(CliErrorCode),
    /// It ended well and holds no metric.
    NoResults,
    Measured,
}

impl Attempt {
    /// The run of a report that the setup names, if the report is left.
    fn of(conn: &mut DbConnection, report_id: Option<ReportId>) -> QueryResult<Option<Self>> {
        let Some(report_id) = report_id else {
            return Ok(None);
        };
        step_reports()
            .filter(schema::report::id.eq(report_id))
            .select(StepReport::as_select())
            .first(conn)
            .optional()?
            .map(|report| Self::read(conn, report))
            .transpose()
    }

    fn read(conn: &mut DbConnection, report: StepReport) -> QueryResult<Self> {
        let StepReport {
            report,
            version,
            hash,
            branch,
            start_point: _,
            access: _,
        } = report;
        let job = StepJob::of(conn, report.id)?;
        let status = job.as_ref().map(|job| job.status);
        let end = match (status, report.parse_outcome) {
            (
                Some(
                    JobStatus::Pending
                    | JobStatus::Claimed
                    | JobStatus::Running
                    | JobStatus::Unknown
                    | JobStatus::Completed,
                ),
                _,
            )
            | (None, None) => AttemptEnd::None,
            (Some(status @ (JobStatus::Failed | JobStatus::Canceled)), _) => {
                AttemptEnd::Failed(match job.as_ref().and_then(|job| job.error_code) {
                    Some(JobErrorCode::ImagePullRefused) => CliErrorCode::ImagePullRefused,
                    Some(JobErrorCode::JobTimeout) => CliErrorCode::JobTimeout,
                    None if status == JobStatus::Canceled => CliErrorCode::JobCanceled,
                    None => CliErrorCode::JobFailed,
                })
            },
            (None, Some(ParseOutcome::Failed)) => {
                AttemptEnd::Failed(CliErrorCode::Api(ErrorCode::AdapterFailed))
            },
            (Some(JobStatus::Processed), _)
            | (None, Some(ParseOutcome::Parsed | ParseOutcome::Empty)) => {
                if has_metric(conn, report.id)? {
                    AttemptEnd::Measured
                } else {
                    AttemptEnd::NoResults
                }
            },
        };
        Ok(Self {
            report,
            version,
            hash,
            branch,
            job,
            end,
        })
    }

    /// When a runner started it, or else when it came.
    fn began(&self) -> DateTime {
        self.job
            .as_ref()
            .and_then(|job| job.started)
            .unwrap_or(self.report.created)
    }

    fn ended(&self) -> DateTime {
        self.job
            .as_ref()
            .and_then(|job| job.completed)
            .unwrap_or(self.report.created)
    }
}

/// The run of a pull request that was compared, with what the comparison found.
struct Compared {
    attempt: Attempt,
    /// Those that are active now.
    alerts: u32,
    boundary: Option<Boundary>,
}

impl Compared {
    fn of(conn: &mut DbConnection, report_id: Option<ReportId>) -> QueryResult<Option<Self>> {
        let Some(attempt) = Attempt::of(conn, report_id)? else {
            return Ok(None);
        };
        let alerts = active_alerts(conn, attempt.report.id)?;
        let boundary = shared_boundary(conn, &attempt.report)?;
        Ok(Some(Self {
            attempt,
            alerts,
            boundary,
        }))
    }
}

fn active_alerts(conn: &mut DbConnection, report_id: ReportId) -> QueryResult<u32> {
    let alerts: i64 = schema::alert::table
        .filter(schema::alert::report_id.eq(report_id))
        .filter(schema::alert::status.eq(AlertStatus::Active))
        .count()
        .get_result(conn)?;
    Ok(u32::try_from(alerts).unwrap_or(u32::MAX))
}

/// The boundary of the thresholds of the report's branch and testbed, if each is a percentage test
/// and all have the same one.
fn shared_boundary(conn: &mut DbConnection, report: &QueryReport) -> QueryResult<Option<Boundary>> {
    let models: Vec<Option<QueryModel>> = schema::threshold::table
        .left_join(
            schema::model::table.on(schema::threshold::model_id.eq(schema::model::id.nullable())),
        )
        .inner_join(
            schema::head::table.on(schema::head::branch_id.eq(schema::threshold::branch_id)),
        )
        .filter(schema::head::id.eq(report.head_id))
        .filter(schema::threshold::testbed_id.eq(report.testbed_id))
        .select(Option::<QueryModel>::as_select())
        .load(conn)?;
    let mut boundary = None;
    for model in models {
        let Some(model) = model.filter(|model| model.test == ModelTest::Percentage) else {
            return Ok(None);
        };
        for limit in [model.lower_boundary, model.upper_boundary]
            .into_iter()
            .flatten()
        {
            if boundary.is_some_and(|boundary| boundary != limit) {
                return Ok(None);
            }
            boundary = Some(limit);
        }
    }
    Ok(boundary)
}

fn has_metric(conn: &mut DbConnection, report_id: ReportId) -> QueryResult<bool> {
    diesel::select(exists(
        schema::report_benchmark::table
            .inner_join(schema::metric::table)
            .filter(schema::report_benchmark::report_id.eq(report_id)),
    ))
    .get_result(conn)
}

/// A bare metal job that failed or was canceled.
#[derive(Debug, Clone, Copy, diesel::Queryable, diesel::Selectable)]
#[diesel(table_name = job_table)]
struct EndedJob {
    id: JobId,
    report_id: ReportId,
    timeout: Timeout,
    #[diesel(deserialize_as = StoredErrorCode)]
    error_code: Option<JobErrorCode>,
    created: DateTime,
}

/// The bare metal job of a run.
#[derive(Debug, Clone, Copy, diesel::Queryable, diesel::Selectable)]
#[diesel(table_name = job_table)]
struct StepJob {
    status: JobStatus,
    #[diesel(deserialize_as = StoredErrorCode)]
    error_code: Option<JobErrorCode>,
    created: DateTime,
    started: Option<DateTime>,
    completed: Option<DateTime>,
}

impl StepJob {
    fn of(conn: &mut DbConnection, report_id: ReportId) -> QueryResult<Option<Self>> {
        schema::job::table
            .filter(schema::job::report_id.eq(report_id))
            .select(Self::as_select())
            .first(conn)
            .optional()
    }

    fn to_json(self) -> Option<JsonConsoleJob> {
        let Self {
            status,
            error_code: _,
            created,
            started,
            completed,
        } = self;
        JsonConsoleJob::unfinished(status, created, started, completed)
    }
}
