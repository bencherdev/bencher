use std::{future::Future, pin::Pin};

#[cfg(feature = "plus")]
use bencher_client::types::JsonNewRunJob;
use bencher_client::types::{
    Adapter, BenchmarkPrefix, JsonAverage, JsonFold, JsonNewRun, JsonReportSettings,
    JsonReportThresholds, MeasureFilter,
};
use bencher_comment::{GitHubApi, ReportComment};
use bencher_json::{
    BmfVersion, DateTime, JsonProject, JsonReport, ProjectResourceId, ProjectSlug, ReportUuid,
    TestbedNameId, project::report::Iteration,
};
#[cfg(feature = "plus")]
use bencher_json::{
    JobUuid, JsonJob, JsonNewCallback,
    runner::{CounterEvent, JsonIterationOutput, JsonNewJobGitHub, MissingProfileReason},
    sanitize_json, unclaimed_artifacts,
};
use url::Url;

use crate::{
    CliError,
    bencher::backend::{NoAccess, PubBackend},
    cli_eprintln, cli_eprintln_quietable, cli_println, cli_println_quietable,
    parser::run::{CliRun, CliRunOutput},
};

#[cfg(feature = "plus")]
mod artifact;
mod branch;
mod ci;
mod error;
mod format;
#[cfg(feature = "plus")]
mod job;
#[cfg(feature = "plus")]
mod license;
mod project;
pub mod runner;
mod sub_adapter;

#[cfg(feature = "plus")]
use artifact::Artifacts;
use branch::Branch;
#[cfg(feature = "plus")]
use ci::JobFailure;
use ci::{Ci, CiCheck, PostedReport, SectionReports, run_context};
pub use error::RunError;
use format::Format;
#[cfg(feature = "plus")]
use job::{
    AttachJob, CALLBACK_SKIPPED, FinishedJob, Job, JobOutcome, JobWait, StartedWait, SubmitJob,
    callback_skipped, client_callback, client_github, post_notice,
};
use project::resolve_project;
use runner::Runner;
use sub_adapter::SubAdapter;

use crate::bencher::SubCmd;

use super::project::report::{
    DeclaredBmfVersion, Thresholds, is_project_missing, measure_filter, project_bmf_version,
};

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is an independent user flag"
)]
pub struct Run {
    project: Option<ProjectResourceId>,
    branch: Branch,
    testbed: Option<TestbedNameId>,
    #[cfg(feature = "plus")]
    spec_reset: bool,
    adapter: Adapter,
    sub_adapter: SubAdapter,
    average: Option<JsonAverage>,
    iter: Iteration,
    fold: Option<JsonFold>,
    measures: Option<MeasureFilter>,
    benchmark_prefix: Option<BenchmarkPrefix>,
    backdate: Option<DateTime>,
    allow_failure: bool,
    thresholds: Thresholds,
    error_on_alert: bool,
    format: Format,
    log: bool,
    ci: Option<Ci>,
    runner: Option<Runner>,
    #[expect(
        clippy::struct_field_names,
        reason = "dry_run is the canonical name for this flag"
    )]
    dry_run: bool,
    #[cfg(feature = "plus")]
    job: Option<Job>,
    /// The output files to store with the report
    #[cfg(feature = "plus")]
    artifacts: Vec<bencher_json::ArtifactPath>,
    backend: PubBackend,
}

impl TryFrom<CliRun> for Run {
    type Error = CliError;

    fn try_from(run: CliRun) -> Result<Self, Self::Error> {
        let no_access = no_access(&run);
        let CliRun {
            project,
            branch,
            testbed,
            #[cfg(feature = "plus")]
            spec_reset,
            adapter,
            average,
            iter,
            fold,
            measure,
            benchmark_prefix,
            backdate,
            allow_failure,
            thresholds,
            error_on_alert,
            output: CliRunOutput { format, quiet },
            ci,
            cmd,
            #[cfg(feature = "plus")]
            artifact,
            dry_run,
            #[cfg(feature = "plus")]
            job,
            backend,
        } = run;
        #[cfg(feature = "plus")]
        let build_time = cmd.build_time;
        #[cfg(feature = "plus")]
        let job = Job::new(job, project.project.as_ref(), build_time)?;
        #[cfg(feature = "plus")]
        let artifacts = artifact_paths(artifact, job.as_ref())?;
        #[cfg(feature = "plus")]
        if build_time && job.is_none() && cmd.command.is_none() {
            return Err(RunError::BuildTimeNoCommandOrImage.into());
        }
        #[cfg(not(feature = "plus"))]
        if cmd.build_time && cmd.command.is_none() {
            return Err(RunError::BuildTimeNoCommandOrImage.into());
        }
        let sub_adapter: SubAdapter = (&cmd).into();
        #[cfg(feature = "plus")]
        let runner = match job {
            Some(Job::Submit(_)) if cmd.has_local_input() => match cmd.try_into() {
                Ok(runner) => Some(runner),
                Err(RunError::NoCommand) => None,
                Err(e) => return Err(e.into()),
            },
            Some(Job::Submit(_) | Job::Attach(_)) => None,
            None => Some(cmd.try_into()?),
        };
        #[cfg(not(feature = "plus"))]
        let runner = Some(cmd.try_into()?);

        // The server derives the target project from the job image repository
        // (`[{registry}/]{project}[/{name}]:{tag}`) when `--project` is not specified.
        // Mirror that derivation here to relax the `--project` requirements.
        #[cfg(feature = "plus")]
        let image_project = job.as_ref().and_then(Job::image_project);
        #[cfg(not(feature = "plus"))]
        let image_project: Option<ProjectResourceId> = None;

        let ci: Option<Ci> = ci.try_into().map_err(RunError::Ci)?;
        // The attach continues the detached run whose callback started its workflow, and tags its
        // comment as that run would have.
        #[cfg(feature = "plus")]
        let (ci, sub_adapter) = match (ci, &job) {
            (Some(mut ci), Some(Job::Attach(_))) => {
                let sub_adapter = ci
                    .read_dispatch(!quiet)
                    .map_or(sub_adapter, SubAdapter::from);
                (Some(ci), sub_adapter)
            },
            (ci, _) => (ci, sub_adapter),
        };

        let project = resolve_project(project, backend.key.as_ref(), image_project.is_some())?;
        let job_project = project.as_ref().or(image_project.as_ref());
        let backend = PubBackend::for_job(backend, job_project, no_access)?;

        Ok(Self {
            project,
            branch: branch.try_into().map_err(RunError::Branch)?,
            testbed,
            #[cfg(feature = "plus")]
            spec_reset,
            adapter: adapter.into(),
            sub_adapter,
            average: average.map(Into::into),
            iter,
            fold: fold.map(Into::into),
            measures: measure_filter(measure),
            benchmark_prefix: benchmark_prefix.map(Into::into),
            backdate,
            allow_failure,
            thresholds: thresholds.try_into().map_err(RunError::Thresholds)?,
            error_on_alert,
            format: format.into(),
            log: !quiet,
            ci,
            runner,
            dry_run,
            #[cfg(feature = "plus")]
            job,
            #[cfg(feature = "plus")]
            artifacts,
            backend: backend.log(false),
        })
    }
}

/// Only a run that sends a report can make a project, which a dry run and an attach do not.
fn no_access(run: &CliRun) -> NoAccess {
    #[cfg(feature = "plus")]
    let is_attach = run.job.job.is_some();
    #[cfg(not(feature = "plus"))]
    let is_attach = false;
    if run.dry_run || is_attach {
        NoAccess::GoesOn
    } else {
        NoAccess::Stops
    }
}

/// The output files a run declares, each once, which a job attached with `--job` refuses, since
/// it declared its own when it was submitted.
#[cfg(feature = "plus")]
fn artifact_paths(
    artifact: Vec<camino::Utf8PathBuf>,
    job: Option<&Job>,
) -> Result<Vec<bencher_json::ArtifactPath>, RunError> {
    if !artifact.is_empty() && matches!(job, Some(Job::Attach(_))) {
        return Err(RunError::AttachArtifacts);
    }
    let mut declared = Vec::with_capacity(artifact.len());
    for path in artifact {
        let path: bencher_json::ArtifactPath =
            path.as_str().parse().map_err(RunError::ArtifactPath)?;
        if !declared.contains(&path) {
            declared.push(path);
        }
    }
    Ok(declared)
}

impl SubCmd for Run {
    async fn exec(&self) -> Result<(), CliError> {
        self.exec_inner().await.map_err(Into::into)
    }
}

impl Run {
    async fn exec_inner(&self) -> Result<(), RunError> {
        // The attach takes over the check its detached run started before anything can fail,
        // so that an error from here on fails that check too.
        #[cfg(feature = "plus")]
        let mut ci_check = self.ci.as_ref().and_then(Ci::adopted_check);
        #[cfg(not(feature = "plus"))]
        let mut ci_check = None;

        let result = self.check_and_run(&mut ci_check).await;
        // Every path that posts results consumes the handle,
        // so an unconsumed handle means the check was never completed.
        // Best-effort: mark it as failed rather than leave it in progress forever.
        // Today only error paths leave the handle unconsumed. Any future path
        // that returns `Ok` without posting results will mark the check as
        // failed here, which is still better than an eternally pending check.
        if let (Some(ci), Some(check)) = (&self.ci, ci_check.take()) {
            ci.fail(&check, self.log).await;
        }
        result
    }

    async fn check_and_run(&self, ci_check: &mut Option<CiCheck>) -> Result<(), RunError> {
        let mismatch = self
            .backend
            .check_version()
            .await
            .map_err(RunError::ApiVersion)?;
        if let Some(mismatch) = &mismatch {
            cli_eprintln_quietable!(self.log, "Warning: {mismatch}");
        }
        #[cfg(feature = "plus")]
        {
            let server_version = mismatch
                .as_ref()
                .map_or(crate::CLI_VERSION, |mismatch| mismatch.api_version.as_str());
            self.check_server_posts(server_version)?;
            self.check_server_profiles(server_version)?;
        }
        #[cfg(feature = "plus")]
        let server_posts = self.server_posts();
        #[cfg(not(feature = "plus"))]
        let server_posts = false;

        if let Some(ci) = &self.ci {
            ci.safety_check(self.log)?;
        }

        // Start the in-progress CI check before the benchmark runs,
        // so a rerun immediately clears the stale conclusion left by a previous run.
        // Dry runs never post results, so they never start a check, and neither does a run whose
        // check the server posts.
        if let Some(ci) = &self.ci
            && ci_check.is_none()
            && !self.dry_run
            && !server_posts
        {
            let project = if ci.needs_project() {
                self.project().await
            } else {
                None
            };
            *ci_check = ci
                .start(project.as_ref(), &self.sub_adapter.into(), self.log)
                .await;
        }

        // A job that has to stop for its credential does so before the time of the benchmark. A dry
        // run may need none.
        #[cfg(feature = "plus")]
        if !self.dry_run {
            self.backend.exchange().await.map_err(RunError::Exchange)?;
        }

        self.run_and_report(ci_check).await
    }

    /// The server posts a run's check and comment with its GitHub App, from the release that
    /// posts, and refuses a run on any GitHub but its own.
    #[cfg(feature = "plus")]
    fn check_server_posts(&self, server_version: &str) -> Result<(), RunError> {
        if !self.server_posts() {
            Ok(())
        } else if !is_at_least(server_version, &POSTING_VERSION) {
            Err(RunError::DetachNeedsPostingServer(
                server_version.to_owned(),
            ))
        } else {
            Ok(())
        }
    }

    /// A server before the first that knows `profile` drops it in silence.
    #[cfg(feature = "plus")]
    fn check_server_profiles(&self, server_version: &str) -> Result<(), RunError> {
        if self.submit_job().is_some_and(|job| job.profile)
            && !is_at_least(server_version, &PROFILE_VERSION)
        {
            return Err(RunError::ProfileNeedsServer(server_version.to_owned()));
        }
        Ok(())
    }

    /// A detached run on GitHub Actions gets its check and comment from the server.
    #[cfg(feature = "plus")]
    fn server_posts(&self) -> bool {
        self.ci.is_some() && self.submit_job().is_some_and(|job| job.detach)
    }

    /// Best-effort: look up the Project, which the CI check names.
    /// The Project is only knowable before the benchmarks run if `--project` is set,
    /// so the check of an on-the-fly Project goes without it until the run completes.
    async fn project(&self) -> Option<JsonProject> {
        let project = self.project.clone()?;
        let json_project: JsonProject = self
            .backend
            .send_with(|client| {
                let project = project.clone();
                async move { client.project_get().project(project).send().await }
            })
            .await
            .inspect_err(|err| {
                // Expected on the very first run of an on-the-fly Project,
                // which is only created once the Report is posted.
                cli_eprintln_quietable!(
                    self.log,
                    "Could not resolve the Project for the CI check: {err}"
                );
            })
            .ok()?;
        Some(json_project)
    }

    async fn run_and_report(&self, ci_check: &mut Option<CiCheck>) -> Result<(), RunError> {
        #[cfg(feature = "plus")]
        if let Some(Job::Attach(AttachJob {
            project,
            uuid,
            wait,
        })) = &self.job
        {
            return self
                .wait_for_job(project, *uuid, *wait, Skipped::default(), ci_check)
                .await;
        }

        #[cfg(feature = "plus")]
        let callback = self.callback();
        #[cfg(feature = "plus")]
        let github = self.job_github()?;

        // A remote job's runner uploads its declared files itself.
        #[cfg(feature = "plus")]
        let mut artifacts = Artifacts::new(
            if self.submit_job().is_some() {
                Vec::new()
            } else {
                self.artifacts.clone()
            },
            self.iter,
        )?;
        let Some(json_new_run) = self
            .generate_report(
                #[cfg(feature = "plus")]
                &mut artifacts,
            )
            .await?
        else {
            return Ok(());
        };
        #[cfg(feature = "plus")]
        let mut json_new_run = json_new_run;
        #[cfg(feature = "plus")]
        if let (Some(job), Some(github)) = (&mut json_new_run.job, &github) {
            job.github = Some(client_github(github)?);
        }

        cli_println_quietable!(self.log, "\nBencher New Report:");
        cli_println_quietable!(
            self.log,
            "{}",
            Self::new_report_echo(
                &json_new_run,
                #[cfg(feature = "plus")]
                callback,
            )?
        );

        // If performing a dry run, don't actually send the report
        if self.dry_run {
            return Ok(());
        }

        #[cfg(feature = "plus")]
        if let (Some(job), Some(callback)) = (&mut json_new_run.job, callback) {
            job.callback = Some(client_callback(callback)?);
        }
        let sender = run_sender(json_new_run);
        let (json_report, unread_warnings): (JsonReport, u32) = self
            .backend
            .send_with_unread(sender)
            .await
            .map_err(RunError::SendReport)?;
        #[cfg(feature = "plus")]
        for warning in json_report
            .license
            .as_ref()
            .map_or_default(license::license_warnings)
        {
            cli_eprintln_quietable!(self.log, "{warning}");
        }
        #[cfg(feature = "plus")]
        let skipped = self.skipped(&json_report.project).await;

        #[cfg(feature = "plus")]
        if let (Some(job_uuid), Some(job)) = (json_report.job, self.submit_job()) {
            if job.detach {
                let reporter = callback
                    .map(|_| Reporter::Callback)
                    .or(github.map(|_| Reporter::Server));
                return self
                    .detached(json_report, unread_warnings, job_uuid, reporter)
                    .await;
            }
            let project = ProjectResourceId::Slug(json_report.project.slug);
            return self
                .wait_for_job(&project, job_uuid, job.wait, skipped, ci_check)
                .await;
        }

        // The report is stored first, and then its artifacts.
        #[cfg(feature = "plus")]
        let uploaded = self
            .upload_artifacts(artifacts, skipped, &json_report)
            .await;
        let result = self
            .display_and_check_alerts(json_report, unread_warnings, ci_check)
            .await;
        #[cfg(feature = "plus")]
        let result = self.report_artifacts(&uploaded).and(result);
        result
    }

    /// What the run, local or remote, goes on without, since an unclaimed project stores no
    /// artifacts. If there is any, says so, with the link that claims the project.
    #[cfg(feature = "plus")]
    async fn skipped(&self, project: &JsonProject) -> Skipped {
        if project.claimed.is_some() {
            return Skipped::default();
        }
        let skipped = Skipped {
            artifacts: !self.artifacts.is_empty(),
            profile: self.submit_job().is_some_and(|job| job.profile),
        };
        let what = match skipped {
            Skipped {
                artifacts: true,
                profile: true,
            } => "artifacts and the profile",
            Skipped {
                artifacts: true,
                profile: false,
            } => "artifacts",
            Skipped {
                artifacts: false,
                profile: true,
            } => "the profile",
            Skipped {
                artifacts: false,
                profile: false,
            } => return skipped,
        };
        cli_eprintln!(
            "Skipping {what}: {}",
            unclaimed_artifacts(
                &project.slug,
                project.organization,
                self.backend.console_url().await
            )
        );
        skipped
    }

    #[cfg(feature = "plus")]
    async fn upload_artifacts(
        &self,
        artifacts: Artifacts,
        skipped: Skipped,
        json_report: &JsonReport,
    ) -> artifact::Uploaded {
        if skipped.artifacts {
            return artifact::Uploaded::default();
        }
        artifacts
            .upload(
                &self.backend,
                &ProjectResourceId::Slug(json_report.project.slug.clone()),
                json_report.uuid,
            )
            .await
    }

    /// Lists each stored artifact, and names each that failed and why. A failure fails the run,
    /// unless `--allow-failure` is set.
    #[cfg(feature = "plus")]
    fn report_artifacts(&self, uploaded: &artifact::Uploaded) -> Result<(), RunError> {
        let stored = uploaded.stored_lines(self.iter);
        if !stored.is_empty() {
            let lines = format!("\nBencher Artifacts:\n{}", stored.join("\n"));
            if matches!(self.format, Format::Human) {
                cli_println_quietable!(self.log, "{lines}");
            } else {
                cli_eprintln_quietable!(self.log, "{lines}");
            }
        }
        for line in uploaded.failed_lines() {
            cli_eprintln!("{line}");
        }
        if uploaded.failed.is_empty() || self.allow_failure {
            Ok(())
        } else {
            Err(RunError::Artifacts(uploaded.failed.len()))
        }
    }

    /// A detached run posts nothing: it reads the job once to say how its results will be reported.
    #[cfg(feature = "plus")]
    async fn detached(
        &self,
        json_report: JsonReport,
        unread_warnings: u32,
        job_uuid: JobUuid,
        reporter: Option<Reporter>,
    ) -> Result<(), RunError> {
        cli_eprintln_quietable!(self.log, "Remote job submitted successfully: {job_uuid}");
        match reporter {
            Some(Reporter::Callback) => self.callback_notice(&json_report, job_uuid).await,
            Some(Reporter::Server) => self.print_post_state(&json_report, job_uuid).await,
            None => {},
        }
        let console_url = self.console_url().await?;
        self.display_report(console_url, json_report, unread_warnings, true)
            .map(drop)
    }

    async fn generate_report(
        &self,
        #[cfg(feature = "plus")] artifacts: &mut Artifacts,
    ) -> Result<Option<JsonNewRun>, RunError> {
        self.generate_report_with(
            self.bmf_version().await?,
            #[cfg(feature = "plus")]
            artifacts,
        )
        .await
    }

    /// The report, with its results and thresholds built at the version it declares.
    #[cfg(test)]
    async fn generate_report_at(
        &self,
        declared: DeclaredBmfVersion,
    ) -> Result<Option<JsonNewRun>, RunError> {
        self.generate_report_with(
            declared,
            #[cfg(feature = "plus")]
            &mut Artifacts::new(Vec::new(), self.iter)?,
        )
        .await
    }

    /// The report, with its results and thresholds built at the version it declares, and each
    /// iteration's copy of the declared artifacts.
    async fn generate_report_with(
        &self,
        declared: DeclaredBmfVersion,
        #[cfg(feature = "plus")] artifacts: &mut Artifacts,
    ) -> Result<Option<JsonNewRun>, RunError> {
        let thresholds = self.thresholds.at(declared)?;
        let bmf_version = declared.version();
        #[cfg(feature = "plus")]
        if let Some(job) = self.submit_job() {
            return Ok(Some(self.generate_remote_report(
                job,
                bmf_version,
                thresholds,
            )));
        }

        self.generate_local_report(
            bmf_version,
            thresholds,
            #[cfg(feature = "plus")]
            artifacts,
        )
        .await
    }

    async fn generate_local_report(
        &self,
        bmf_version: BmfVersion,
        thresholds: Option<JsonReportThresholds>,
        #[cfg(feature = "plus")] artifacts: &mut Artifacts,
    ) -> Result<Option<JsonNewRun>, RunError> {
        let runner = self.runner.as_ref().ok_or(RunError::NoRunner)?;
        let start_time = DateTime::now();
        let iter = self.iter.as_usize();
        let mut results = Vec::with_capacity(iter);
        for iteration in 0..iter {
            let outputs = runner.run(self.log, bmf_version).await?;
            #[cfg(feature = "plus")]
            artifacts.collect(iteration);
            #[cfg(not(feature = "plus"))]
            let _iteration = iteration;
            for output in outputs {
                if output.is_success() {
                    results.push(output.result());
                } else if self.allow_failure {
                    cli_eprintln_quietable!(self.log, "Skipping failure:\n{output}");
                } else {
                    return Err(RunError::ExitStatus {
                        runner: Box::new(runner.clone()),
                        output,
                    });
                }
            }
        }

        cli_println_quietable!(self.log, "\nBenchmark Harness Results:");
        for result in &results {
            cli_println_quietable!(self.log, "{result}");
        }

        let end_time = DateTime::now();
        // If a backdate is set then use it as the start time and calculate the end time from there,
        // or end at the start time when the end time is out of range
        let (start_time, end_time) = if let Some(backdate) = self.backdate {
            let elapsed = end_time.into_inner() - start_time.into_inner();
            let end_time = backdate
                .into_inner()
                .checked_add_signed(elapsed)
                .map_or(backdate, DateTime::from);
            (backdate, end_time)
        } else {
            (start_time, end_time)
        };

        let (branch, hash, start_point) = self.branch.clone().into();
        Ok(Some(JsonNewRun {
            project: self.project.clone().map(Into::into),
            idempotency_key: Some(uuid::Uuid::new_v4().into()),
            branch,
            hash,
            start_point,
            testbed: self.testbed.clone().map(Into::into),
            spec_reset: self.spec_reset(),
            thresholds,
            start_time: start_time.into_inner(),
            end_time: end_time.into_inner(),
            results,
            bmf_version: Some(bmf_version.into()),
            settings: Some(JsonReportSettings {
                adapter: Some(self.adapter),
                average: self.average,
                fold: self.fold,
                measures: self.measures.clone(),
                benchmark_prefix: self.benchmark_prefix.clone(),
            }),
            context: Some(run_context(self.ci.as_ref()).into()),
            job: None,
        }))
    }

    #[cfg(feature = "plus")]
    fn generate_remote_report(
        &self,
        job: &SubmitJob,
        bmf_version: BmfVersion,
        thresholds: Option<JsonReportThresholds>,
    ) -> JsonNewRun {
        let cmd = self.runner.as_ref().and_then(Runner::cmd_args);
        let file_paths = self
            .runner
            .as_ref()
            .and_then(Runner::file_paths)
            .map(|paths| paths.into_iter().map(Into::into).collect());
        let file_size = self.runner.as_ref().is_some_and(Runner::file_size);

        let now = DateTime::now();
        let (branch, hash, start_point) = self.branch.clone().into();
        JsonNewRun {
            project: self.project.clone().map(Into::into),
            idempotency_key: Some(uuid::Uuid::new_v4().into()),
            branch,
            hash,
            start_point,
            testbed: self.testbed.clone().map(Into::into),
            spec_reset: self.spec_reset(),
            thresholds,
            start_time: now.into_inner(),
            end_time: now.into_inner(),
            results: Vec::new(),
            bmf_version: Some(bmf_version.into()),
            settings: Some(JsonReportSettings {
                adapter: Some(self.adapter),
                average: self.average,
                fold: self.fold,
                measures: self.measures.clone(),
                benchmark_prefix: self.benchmark_prefix.clone(),
            }),
            context: Some(run_context(self.ci.as_ref()).into()),
            job: Some(JsonNewRunJob {
                image: job.image.clone().into(),
                spec: job.spec.clone().map(Into::into),
                entrypoint: job.entrypoint.clone().map(|ep| vec![ep]),
                cmd,
                env: job.env.clone(),
                timeout: job.timeout.map(Into::into),
                file_paths,
                build_time: job.build_time.then_some(true),
                file_size: file_size.then_some(true),
                profile: job.profile.then_some(true),
                iter: Some(self.iter.into()),
                allow_failure: self.allow_failure.then_some(true),
                backdate: self.backdate.map(DateTime::into_inner),
                callback: None,
                github: None,
                artifact_paths: (!self.artifacts.is_empty())
                    .then(|| self.artifacts.iter().cloned().map(Into::into).collect()),
            }),
        }
    }

    /// The version an explicit JSON adapter declares, else the project's, read before the
    /// benchmarks run. A run without a project declares version 1. A run that may not create its
    /// project stops here when the project does not exist.
    async fn bmf_version(&self) -> Result<DeclaredBmfVersion, RunError> {
        let declared = DeclaredBmfVersion::from_adapter(Some(self.adapter));
        let Some(project) = &self.project else {
            // The server takes the project from the image then.
            #[cfg(feature = "plus")]
            if let Some(project) = self.job.as_ref().and_then(Job::image_project)
                && self.project_must_exist().await
                && is_project_missing(&self.backend, &project).await
            {
                return Err(RunError::CiProjectMissing(project));
            }
            return Ok(declared.unwrap_or(DeclaredBmfVersion::of_project(None)));
        };
        let must_exist = self.project_must_exist().await;
        if let Some(declared) = declared {
            if must_exist && is_project_missing(&self.backend, project).await {
                return Err(RunError::CiProjectMissing(project.clone()));
            }
            return Ok(declared);
        }
        let bmf_version = project_bmf_version(&self.backend, project)
            .await
            .map_err(RunError::BmfVersion)?;
        if must_exist && bmf_version.is_none() {
            return Err(RunError::CiProjectMissing(project.clone()));
        }
        Ok(DeclaredBmfVersion::of_project(bmf_version))
    }

    /// Whether the run may not create its project: in a GitHub Actions job of a private repository,
    /// with no credential.
    async fn project_must_exist(&self) -> bool {
        !self.dry_run && !self.backend.has_credential().await && ci::is_private_repository()
    }

    /// The new report as printed, with the callback, which can hold secrets, through `sanitize_json`.
    fn new_report_echo(
        json_new_run: &JsonNewRun,
        #[cfg(feature = "plus")] callback: Option<&JsonNewCallback>,
    ) -> Result<String, RunError> {
        #[cfg(feature = "plus")]
        if let Some(callback) = callback {
            let mut echo = serde_json::to_value(json_new_run).map_err(RunError::SerializeReport)?;
            if let Some(job) = echo
                .get_mut("job")
                .and_then(serde_json::Value::as_object_mut)
            {
                job.insert("callback".to_owned(), sanitize_json(callback));
            }
            return serde_json::to_string_pretty(&echo).map_err(RunError::SerializeReport);
        }
        serde_json::to_string_pretty(json_new_run).map_err(RunError::SerializeReport)
    }

    fn spec_reset(&self) -> Option<bool> {
        #[cfg(feature = "plus")]
        {
            self.spec_reset.then_some(true)
        }
        #[cfg(not(feature = "plus"))]
        {
            None
        }
    }

    #[cfg(feature = "plus")]
    fn submit_job(&self) -> Option<&SubmitJob> {
        if let Some(Job::Submit(job)) = &self.job {
            Some(job)
        } else {
            None
        }
    }

    #[cfg(feature = "plus")]
    fn callback(&self) -> Option<&JsonNewCallback> {
        self.submit_job()?.callback.as_deref()
    }

    /// The pull request context the server posts a detached run's check and comment for.
    #[cfg(feature = "plus")]
    fn job_github(&self) -> Result<Option<JsonNewJobGitHub>, RunError> {
        if let Some(ci) = &self.ci
            && self.server_posts()
        {
            ci.job_github(self.log).map_err(RunError::Ci)
        } else {
            Ok(None)
        }
    }

    /// Read the detached job once, and say so if the server skipped its callback.
    /// The job was submitted either way, so a failed read prints nothing.
    #[cfg(feature = "plus")]
    async fn callback_notice(&self, json_report: &JsonReport, job_uuid: JobUuid) {
        let project = ProjectResourceId::Slug(json_report.project.slug.clone());
        if let Ok(json_job) = self.get_job(&project, job_uuid).await
            && callback_skipped(&json_job)
        {
            cli_eprintln_quietable!(self.log, "{CALLBACK_SKIPPED}");
        }
    }

    /// Read the detached job once, and say how the server's post of its check and comment stands.
    /// The job runs either way, so a failed read prints nothing.
    #[cfg(feature = "plus")]
    async fn print_post_state(&self, json_report: &JsonReport, job_uuid: JobUuid) {
        let project = ProjectResourceId::Slug(json_report.project.slug.clone());
        if let Ok(json_job) = self.get_job(&project, job_uuid).await
            && let Some(notice) = post_notice(&json_job)
        {
            cli_eprintln_quietable!(self.log, "{notice}");
        }
    }

    #[cfg(feature = "plus")]
    async fn wait_for_job(
        &self,
        project: &ProjectResourceId,
        job_uuid: JobUuid,
        wait: JobWait,
        skipped: Skipped,
        ci_check: &mut Option<CiCheck>,
    ) -> Result<(), RunError> {
        cli_eprintln_quietable!(self.log, "Waiting for remote job {job_uuid} to complete...");
        cli_eprintln_quietable!(
            self.log,
            "Note: If you interrupt (Ctrl+C), the remote job will continue running."
        );

        let mut wait = wait.start();
        let FinishedJob {
            report,
            outcome,
            error_code,
            is_sandboxed,
            output,
        } = wait
            .until_finished(self.log, || self.get_job(project, job_uuid))
            .await?;
        self.log_job_output(output.as_ref());
        let failed_artifacts = artifact::failed_in(output.as_ref());
        let missing_profile = output
            .as_ref()
            .and_then(|output| output.missing_profile.clone());
        let profile_exit_code = output.as_ref().and_then(|output| output.profile_exit_code);
        let missing_counts = output
            .as_ref()
            .filter(|_| is_sandboxed)
            .and_then(|output| missing_counts(&output.results));
        let iterations = output.as_ref().map_or(0, |output| output.results.len());
        let unread = output.is_none() && !self.backend.has_credential().await;
        let error = output.and_then(|output| output.error);
        let (err, failure) = match outcome {
            JobOutcome::Processed => {
                let (report, unread_warnings) = self
                    .fetch_report(&wait, project, report)
                    .await
                    .map_err(RunError::FetchReport)?;
                // A job attached with `--job` was not submitted here, so only its profile, or why it has
                // none, tells that it asked for one.
                let asked_for_profile = if let Some(missing) = &missing_profile {
                    missing.reason != MissingProfileReason::Unclaimed
                } else {
                    let submitted = self.submit_job().is_some_and(|job| job.profile);
                    let is_stored = report
                        .artifacts
                        .iter()
                        .flatten()
                        .any(|artifact| artifact.profile.unwrap_or_default());
                    (submitted && !skipped.profile) || is_stored
                };
                let uploaded = if skipped.artifacts {
                    artifact::Uploaded::default()
                } else {
                    artifact::Uploaded::of_job(
                        &self.artifacts,
                        iterations,
                        report.artifacts.clone().unwrap_or_default(),
                        failed_artifacts,
                    )
                };
                let result = self
                    .display_and_check_alerts(report, unread_warnings, ci_check)
                    .await;
                let artifacts = self.report_artifacts(&uploaded);
                // The profile explains the results and gates nothing, so the run stands without it.
                if let Some(missing_profile) = missing_profile
                    && !skipped.profile
                {
                    cli_eprintln!("No profile: {missing_profile}");
                }
                if let Some(exit_code) = profile_exit_code {
                    let ended = exit_code_text(exit_code);
                    cli_eprintln!("The command failed while it was profiled: {ended}");
                }
                if let Some(missing_counts) = missing_counts
                    && asked_for_profile
                {
                    cli_eprintln!("{missing_counts}");
                }
                return artifacts.and(result);
            },
            JobOutcome::Failed => (
                RunError::job_failed(error_code, error, unread),
                JobFailure::Failed,
            ),
            JobOutcome::Canceled => (
                RunError::job_canceled(error_code, error),
                JobFailure::Canceled,
            ),
        };
        self.best_effort_display_report(&wait, project, report, failure, ci_check)
            .await;
        Err(err)
    }

    #[cfg(feature = "plus")]
    async fn get_job(
        &self,
        project: &ProjectResourceId,
        job_uuid: JobUuid,
    ) -> Result<JsonJob, crate::BackendError> {
        self.backend
            .send_with(|client| {
                let project = project.clone();
                async move {
                    client
                        .proj_job_get()
                        .project(project)
                        .job(job_uuid)
                        .send()
                        .await
                }
            })
            .await
    }

    async fn display_and_check_alerts(
        &self,
        json_report: JsonReport,
        unread_warnings: u32,
        ci_check: &mut Option<CiCheck>,
    ) -> Result<(), RunError> {
        self.post_results(
            json_report,
            unread_warnings,
            #[cfg(feature = "plus")]
            None,
            ci_check,
        )
        .await
    }

    /// Display the report and post it to CI, with the failure of a job that ended without results.
    async fn post_results(
        &self,
        json_report: JsonReport,
        unread_warnings: u32,
        #[cfg(feature = "plus")] failure: Option<JobFailure>,
        ci_check: &mut Option<CiCheck>,
    ) -> Result<(), RunError> {
        let alerts_count = usize::try_from(json_report.counts.alerts.total).unwrap_or(usize::MAX);
        let (project, report) = (json_report.project.uuid, json_report.uuid);
        let console_url = self.console_url().await?;
        let report_comment =
            self.display_report(console_url.clone(), json_report, unread_warnings, false)?;
        if let Some(ci) = &self.ci {
            let report = PostedReport {
                comment: &report_comment,
                project,
                report,
                sub_adapter: self.sub_adapter.into(),
                console_url,
            };
            ci.run(
                ci_check.take(),
                &report,
                self,
                #[cfg(feature = "plus")]
                failure,
                self.log,
            )
            .await?;
        }
        if self.error_on_alert && alerts_count > 0 {
            Err(RunError::Alerts(alerts_count))
        } else {
            Ok(())
        }
    }

    #[cfg(feature = "plus")]
    fn log_job_output(&self, output: Option<&bencher_json::runner::JsonJobOutput>) {
        let Some(output) = output else {
            return;
        };
        for result in &output.results {
            if let Some(stdout) = &result.stdout
                && !stdout.is_empty()
            {
                cli_eprintln_quietable!(self.log, "\nJob stdout:\n{stdout}");
            }
            if let Some(stderr) = &result.stderr
                && !stderr.is_empty()
            {
                cli_eprintln_quietable!(self.log, "\nJob stderr:\n{stderr}");
            }
        }
    }

    #[cfg(feature = "plus")]
    async fn fetch_report(
        &self,
        wait: &StartedWait,
        project: &ProjectResourceId,
        report_uuid: ReportUuid,
    ) -> Result<(JsonReport, u32), crate::BackendError> {
        wait.until_not_limited(|| {
            self.backend.send_with_unread(|client| {
                let project = project.clone();
                async move {
                    client
                        .proj_report_get()
                        .project(project)
                        .report(report_uuid)
                        .send()
                        .await
                }
            })
        })
        .await
    }

    #[cfg(feature = "plus")]
    async fn best_effort_display_report(
        &self,
        wait: &StartedWait,
        project: &ProjectResourceId,
        report_uuid: ReportUuid,
        failure: JobFailure,
        ci_check: &mut Option<CiCheck>,
    ) {
        match self.fetch_report(wait, project, report_uuid).await {
            Ok((report, unread_warnings)) => {
                if let Err(err) = self
                    .post_results(report, unread_warnings, Some(failure), ci_check)
                    .await
                {
                    cli_eprintln_quietable!(self.log, "Warning: failed to display report: {err}");
                }
            },
            Err(err) => {
                cli_eprintln_quietable!(self.log, "Warning: could not fetch report: {err}");
            },
        }
    }

    async fn console_url(&self) -> Result<Url, RunError> {
        self.backend
            .get_console_url()
            .await
            .map_err(RunError::ConsoleUrl)
    }

    fn display_report(
        &self,
        console_url: Url,
        json_report: JsonReport,
        unread_warnings: u32,
        pending: bool,
    ) -> Result<ReportComment, RunError> {
        let report_comment = self
            .report_comment(
                console_url,
                json_report,
                pending,
                ci::github_api_url(false).as_deref(),
            )
            .with_unread_warnings(unread_warnings);

        let report_str = match self.format {
            Format::Human => report_comment.human(),
            Format::Json => report_comment.json().map_err(RunError::SerializeReport)?,
            Format::Html => report_comment.html(false, None),
        };
        let newline_prefix = if self.log { "\n" } else { "" };
        cli_println!("{newline_prefix}{report_str}");
        // The human output holds this line; the other formats keep their shape on stdout.
        if !matches!(self.format, Format::Human)
            && let Some(unread) = report_comment.unread_warnings_line()
        {
            cli_eprintln!("{unread}");
        }
        Ok(report_comment)
    }

    fn report_comment(
        &self,
        console_url: Url,
        json_report: JsonReport,
        pending: bool,
        github_api_url: Option<&str>,
    ) -> ReportComment {
        let github_api = self
            .ci
            .as_ref()
            .map_or(GitHubApi::Other, |ci| ci.github_api(github_api_url));
        ReportComment::new(
            console_url,
            json_report,
            self.sub_adapter.into(),
            self.source(),
        )
        .with_pending(pending)
        .with_github_api(github_api)
    }

    fn source(&self) -> String {
        self.ci
            .as_ref()
            .map_or_else(|| "cli".to_owned(), Ci::source)
    }
}

impl SectionReports for Run {
    async fn section_report(
        &self,
        console_url: &Url,
        project: &ProjectSlug,
        report: ReportUuid,
        sub_adapter: bencher_comment::SubAdapter,
    ) -> Option<ReportComment> {
        let json_report: JsonReport = self
            .backend
            .send_once(|client| {
                let project = ProjectResourceId::Slug(project.clone());
                async move {
                    client
                        .proj_report_get()
                        .project(project)
                        .report(report)
                        .send()
                        .await
                }
            })
            .await
            .ok()?;
        Some(ReportComment::new(
            console_url.clone(),
            json_report,
            sub_adapter,
            self.source(),
        ))
    }
}

/// Who reports a detached job's results once it finishes.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Copy)]
enum Reporter {
    Callback,
    /// The server, which posts the check and comment.
    Server,
}

/// The first server version that posts the check and comment of a detached run, and refuses one
/// on a GitHub that is not its own.
#[cfg(feature = "plus")]
const POSTING_VERSION: semver::Version = semver::Version::new(0, 6, 18);

/// What a run of an unclaimed project goes on without.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Copy, Default)]
struct Skipped {
    artifacts: bool,
    profile: bool,
}

/// The first server version that knows the `profile` of a job.
#[cfg(feature = "plus")]
const PROFILE_VERSION: semver::Version = semver::Version::new(0, 6, 22);

/// The first server version that exchanges the token of a GitHub Actions job for a CI token.
#[cfg(feature = "plus")]
pub const CI_ACCESS_VERSION: semver::Version = semver::Version::new(0, 6, 25);

/// An exit code, with the signal that it stands for, if it does.
#[cfg(feature = "plus")]
fn exit_code_text(exit_code: i32) -> String {
    if (129..=192).contains(&exit_code) {
        format!("exit code {exit_code} (signal {})", exit_code - 128)
    } else {
        format!("exit code {exit_code}")
    }
}

/// Says which iterations of a processed job in a sandbox have results and no instruction count, if any.
/// One that failed under `--allow-failure` has neither. The job does not say why, so both reasons are
/// named.
#[cfg(feature = "plus")]
fn missing_counts(results: &[JsonIterationOutput]) -> Option<String> {
    let (counted, uncounted): (Vec<_>, Vec<_>) = results
        .iter()
        .filter(|run| run.exit_code == 0)
        .partition(|run| {
            run.counters
                .iter()
                .flatten()
                .any(|counter| counter.event == CounterEvent::Instructions)
        });
    if uncounted.is_empty() {
        return None;
    }
    let which = if counted.is_empty() {
        String::new()
    } else {
        format!(
            " for {} of {} iterations with results",
            uncounted.len(),
            counted.len() + uncounted.len()
        )
    };
    Some(format!(
        "No instruction count{which}: the runner may not have measured an empty sandbox of this size \
         yet, so run it again. A runner that you manage may have no CPU counters."
    ))
}

#[cfg(feature = "plus")]
pub fn is_at_least(server_version: &str, first: &semver::Version) -> bool {
    semver::Version::parse(server_version).is_ok_and(|version| version >= *first)
}

type ReportResult = Pin<
    Box<
        dyn Future<
                Output = Result<
                    progenitor_client::ResponseValue<bencher_client::types::JsonReport>,
                    bencher_client::Error<bencher_client::types::Error>,
                >,
            > + Send,
    >,
>;
fn run_sender(
    json_new_run: JsonNewRun,
) -> Box<dyn Fn(bencher_client::Client) -> ReportResult + Send> {
    Box::new(move |client: bencher_client::Client| {
        let json_new_run = json_new_run.clone();
        Box::pin(async move { client.run_post().body(json_new_run.clone()).send().await })
    })
}

#[cfg(test)]
mod tests {
    mod project_key {
        use clap::Parser as _;

        use super::super::Run;
        use crate::CliError;
        use crate::bencher::sub::RunError;
        use crate::parser::run::CliRun;

        const PROJECT_KEY: &str = "bencher_run_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";

        fn parse_run(args: &[&str]) -> CliRun {
            CliRun::try_parse_from(std::iter::once("run").chain(args.iter().copied()))
                .expect("Failed to parse args")
        }

        #[test]
        fn without_project_errors() {
            let result = Run::try_from(parse_run(&["--key", PROJECT_KEY, "bencher", "mock"]));
            assert!(
                matches!(
                    result,
                    Err(CliError::Run(RunError::ProjectKeyRequiresProject))
                ),
                "{result:?}"
            );
        }

        #[test]
        fn with_project() {
            Run::try_from(parse_run(&[
                "--key",
                PROJECT_KEY,
                "--project",
                "my-project",
                "bencher",
                "mock",
            ]))
            .expect("project key with `--project` should be accepted");
        }

        #[cfg(feature = "plus")]
        #[test]
        fn with_qualified_image_project() {
            Run::try_from(parse_run(&[
                "--key",
                PROJECT_KEY,
                "--image",
                "localhost/my-project:v1",
            ]))
            .expect("project key with an image-derived project should be accepted");
        }

        #[cfg(feature = "plus")]
        #[test]
        fn with_unqualified_image_project() {
            Run::try_from(parse_run(&[
                "--key",
                PROJECT_KEY,
                "--image",
                "my-project:v1",
            ]))
            .expect("project key with an image-derived project should be accepted");
        }

        #[cfg(feature = "plus")]
        #[test]
        fn with_named_image_project() {
            Run::try_from(parse_run(&[
                "--key",
                PROJECT_KEY,
                "--image",
                "my-project/client:pr-42",
            ]))
            .expect(
                "project key with a project derived from a named repository should be accepted",
            );
        }

        #[cfg(feature = "plus")]
        #[test]
        fn with_image_without_project_repository_errors() {
            // A repository deeper than `{project}/{name}` is not in the Bencher registry,
            // so no project can be derived
            let result = Run::try_from(parse_run(&[
                "--key",
                PROJECT_KEY,
                "--image",
                "ghcr.io/owner/group/repo:v1",
            ]));
            assert!(
                matches!(
                    result,
                    Err(CliError::Run(RunError::ProjectKeyRequiresProject))
                ),
                "{result:?}"
            );
        }
    }

    #[cfg(feature = "plus")]
    mod attach {
        use bencher_json::{JobUuid, PollTimeout, ProjectResourceId, Timeout};
        use clap::Parser as _;

        use super::super::{AttachJob, Job, JobWait, Run};
        use crate::parser::run::CliRun;

        const JOB: &str = "8d2b6c4e-5f3a-4b1c-9e7d-0a1b2c3d4e5f";

        fn parse_run(args: &[&str]) -> CliRun {
            CliRun::try_parse_from(std::iter::once("run").chain(args.iter().copied()))
                .expect("Failed to parse args")
        }

        #[test]
        fn attach_job() {
            let run = Run::try_from(parse_run(&[
                "--project",
                "my-project",
                "--job",
                JOB,
                "--job-timeout",
                "7",
                "--job-poll-interval",
                "3",
            ]))
            .expect("`--job` with `--project` should be accepted");
            let Some(Job::Attach(AttachJob {
                project,
                uuid,
                wait,
            })) = run.job
            else {
                panic!("{:?}", run.job);
            };
            assert_eq!(project, "my-project".parse::<ProjectResourceId>().unwrap());
            assert_eq!(uuid, JOB.parse::<JobUuid>().unwrap());
            assert_eq!(
                wait,
                JobWait::attach(
                    PollTimeout::try_from(3).unwrap(),
                    Some(Timeout::try_from(7).unwrap())
                )
            );
            // The attach neither runs a command nor reads stdin.
            assert!(run.runner.is_none());
        }

        #[test]
        fn submit_job_wait() {
            let run = Run::try_from(parse_run(&[
                "--project",
                "my-project",
                "--image",
                "alpine:3.18",
                "--job-timeout",
                "7",
                "--job-poll-interval",
                "3",
            ]))
            .expect("`--image` should be accepted");
            let Some(Job::Submit(job)) = run.job else {
                panic!("{:?}", run.job);
            };
            assert_eq!(
                job.wait,
                JobWait::submitted(
                    PollTimeout::try_from(3).unwrap(),
                    Some(Timeout::try_from(7).unwrap())
                )
            );
        }
    }

    mod github_link {
        use bencher_json::JsonReport;
        use clap::Parser as _;

        use super::super::Run;
        use crate::parser::run::CliRun;

        const LINE: &str = "Link this project to GitHub</a>";

        fn run(args: &[&str]) -> Run {
            let args = ["--project", "project"]
                .iter()
                .chain(args)
                .chain(&["bencher", "mock"])
                .copied()
                .collect::<Vec<_>>();
            Run::try_from(CliRun::try_parse_from(std::iter::once("run").chain(args)).unwrap())
                .unwrap()
        }

        /// A report of a claimed project with no linked repository.
        fn unlinked_report() -> JsonReport {
            const UUID: &str = "4f6d1b2a-3c5e-4d7f-8a9b-0c1d2e3f4a5b";
            const TIME: &str = "2026-01-01T00:00:00Z";
            serde_json::from_value(serde_json::json!({
                "uuid": UUID,
                "project": {
                    "uuid": UUID,
                    "organization": UUID,
                    "name": "Project",
                    "slug": "project",
                    "github_link": "unlinked",
                    "visibility": "public",
                    "bmf_version": 0,
                    "created": TIME,
                    "modified": TIME,
                    "claimed": TIME
                },
                "branch": {
                    "uuid": UUID,
                    "project": UUID,
                    "name": "main",
                    "slug": "main",
                    "head": { "uuid": UUID, "version": { "number": 1 }, "created": TIME },
                    "created": TIME,
                    "modified": TIME
                },
                "testbed": {
                    "uuid": UUID,
                    "project": UUID,
                    "name": "base",
                    "slug": "base",
                    "created": TIME,
                    "modified": TIME
                },
                "start_time": TIME,
                "end_time": TIME,
                "adapter": "magic",
                "results": [],
                "created": TIME
            }))
            .unwrap()
        }

        // Kills a comment that asks to link on GitHub Enterprise Server or on any API but
        // github.com's, a prefix match on github.com's API URL, a comment that asks outside of a
        // CI, and a run whose comment never learns its GitHub API.
        #[test]
        fn only_github_com_s_api_asks_to_link_in_the_comment() {
            let github_actions = run(&["--github-actions", "token"]);
            let no_ci = run(&[]);
            for (run, api_url, asks) in [
                (&github_actions, None, true),
                (&github_actions, Some("https://api.github.com"), true),
                (&github_actions, Some("https://api.github.com/"), true),
                (
                    &github_actions,
                    Some("https://github.example.com/api/v3"),
                    false,
                ),
                (
                    &github_actions,
                    Some("https://api.github.com/api/v3"),
                    false,
                ),
                (&github_actions, Some("http://api.github.com"), false),
                (&no_ci, None, false),
            ] {
                let comment = run.report_comment(
                    "http://localhost:3000".parse().unwrap(),
                    unlinked_report(),
                    false,
                    api_url,
                );
                let html = comment.html(false, None);
                assert_eq!(html.contains(LINE), asks, "{api_url:?}: {html}");
                assert!(
                    comment.human().contains("Link this project to GitHub: "),
                    "{api_url:?}"
                );
            }
        }
    }

    // Kills a signal that no system has, and the first or the last one left out.
    #[cfg(feature = "plus")]
    #[test]
    fn an_exit_code_names_only_a_signal_that_there_is() {
        for (exit_code, text) in [
            (1, "exit code 1"),
            (128, "exit code 128"),
            (129, "exit code 129 (signal 1)"),
            (192, "exit code 192 (signal 64)"),
            (193, "exit code 193"),
        ] {
            assert_eq!(super::exit_code_text(exit_code), text);
        }
    }

    #[cfg(feature = "plus")]
    mod server_posts {
        use clap::Parser as _;

        use super::super::Run;
        use crate::bencher::sub::RunError;
        use crate::parser::run::CliRun;

        fn run(args: &[&str]) -> Run {
            let args = ["--project", "my-project", "--image", "alpine:3.18"]
                .iter()
                .chain(args)
                .copied()
                .collect::<Vec<_>>();
            Run::try_from(CliRun::try_parse_from(std::iter::once("run").chain(args)).unwrap())
                .unwrap()
        }

        // Kills a refusal before the server's version is known, a gate on any version but the
        // first that posts, a gate on a run that waits, and a refusal for the wrong cause.
        #[test]
        fn a_detached_run_needs_a_server_that_posts() {
            let detached = run(&["--detach", "--github-actions", "token"]);
            let waiting = run(&["--github-actions", "token"]);
            for (run, version, refused) in [
                (&detached, "0.6.17", true),
                (&detached, "0.6.18-rc.1", true),
                (&detached, "not-a-version", true),
                (&detached, "0.6.18", false),
                (&detached, "0.6.19", false),
                (&detached, "0.7.0", false),
                (&waiting, "0.6.15", false),
            ] {
                let checked = run.check_server_posts(version);
                match &checked {
                    Ok(()) => assert!(!refused, "{version}"),
                    Err(RunError::DetachNeedsPostingServer(server)) => {
                        assert!(refused, "{version}");
                        assert_eq!(server, version);
                    },
                    Err(err) => panic!("{version}: {err}"),
                }
            }
        }
    }

    #[cfg(feature = "plus")]
    mod counts {
        use bencher_json::runner::JsonIterationOutput;

        use super::super::missing_counts;

        /// Kills: a line for a run whose iterations with results all have counts, one that names an
        /// iteration that failed, one that takes another count for the instructions, and one that does
        /// not tell some iterations from all.
        #[test]
        fn missing_counts_name_only_iterations_with_results() {
            let run = |exit_code: i32, counters: serde_json::Value| -> JsonIterationOutput {
                serde_json::from_value(
                    serde_json::json!({ "exit_code": exit_code, "counters": counters }),
                )
                .unwrap()
            };
            let count = |event: &str| {
                serde_json::json!([
                    { "event": event, "ring": "user", "value": 1, "raw": 2, "baseline": 1 },
                ])
            };
            let counted = || run(0, count("instructions"));
            let only_cycles = || run(0, count("cycles"));
            let uncounted = || run(0, serde_json::Value::Null);
            let failed = || run(1, serde_json::Value::Null);
            for (results, which) in [
                (vec![], None),
                (vec![failed()], None),
                (vec![failed(), counted()], None),
                (vec![uncounted()], Some("")),
                (vec![only_cycles()], Some("")),
                (vec![uncounted(), uncounted(), failed()], Some("")),
                (
                    vec![uncounted(), counted(), failed(), counted()],
                    Some(" for 1 of 3 iterations with results"),
                ),
            ] {
                let said = missing_counts(&results);
                let said = said.as_deref().map(|said| {
                    said.strip_prefix("No instruction count")
                        .and_then(|said| said.split_once(':'))
                        .map(|(which, _why)| which)
                        .unwrap()
                });
                assert_eq!(said, which, "{results:?}");
            }
        }
    }

    #[cfg(feature = "plus")]
    mod callback {
        use bencher_json::JsonNewCallback;
        use clap::Parser as _;

        use super::super::{Run, client_callback};
        use crate::CliError;
        use crate::bencher::sub::RunError;
        use crate::parser::run::CliRun;

        const URL: &str = "https://user-marker:pass-marker@receiver.example:8443/path-marker/hooks?query=query-marker#fragment-marker";
        const MARKERS: [&str; 7] = [
            "user-marker",
            "pass-marker",
            "path-marker",
            "query-marker",
            "fragment-marker",
            "token-marker",
            "key-marker",
        ];

        fn parse_run(args: &[&str]) -> CliRun {
            CliRun::try_parse_from(std::iter::once("run").chain(args.iter().copied()))
                .expect("Failed to parse args")
        }

        fn callback_run(args: &[&str]) -> Result<Run, CliError> {
            let args = [
                "--project",
                "my-project",
                "--image",
                "alpine:3.18",
                "--detach",
            ]
            .iter()
            .chain(args)
            .copied()
            .collect::<Vec<_>>();
            Run::try_from(parse_run(&args))
        }

        fn secret_run() -> Run {
            callback_run(&[
                "--callback-url",
                URL,
                "--callback-header",
                "Authorization: Bearer token-marker",
                "--callback-header",
                "X-Key: first-marker",
                "--callback-header",
                "x-key: key-marker",
            ])
            .unwrap()
        }

        fn assert_no_marker(printed: &str) {
            for marker in MARKERS.iter().chain(&["first-marker"]) {
                assert!(!printed.contains(marker), "{marker} in {printed}");
            }
        }

        #[test]
        fn invalid_callback_fails_before_submitting() {
            for (args, expected) in [
                (
                    &["--callback-url", "http://receiver.example/hooks"][..],
                    "callback URL must use https",
                ),
                (
                    &[
                        "--callback-url",
                        "https://receiver.example/hooks",
                        "--callback-body",
                        r#"{"job":"{{ job.id }}"}"#,
                    ][..],
                    r#"callback body placeholder "{{ job.id }}" names an unknown value"#,
                ),
                (
                    &[
                        "--callback-url",
                        "https://receiver.example/hooks",
                        "--callback-header",
                        "X Token: value-marker",
                    ][..],
                    "invalid name for callback header 1",
                ),
                (
                    &[
                        "--callback-url",
                        "https://receiver.example/hooks",
                        "--callback-header",
                        "Host: receiver.example",
                    ][..],
                    "callback header host is set by the HTTP client",
                ),
            ] {
                let Err(CliError::Run(RunError::Callback(err))) = callback_run(args) else {
                    panic!("{args:?} must fail validation");
                };
                let err = err.to_string();
                assert!(err.contains(expected), "{err}");
                assert!(!err.contains("value-marker"), "{err}");
            }
        }

        #[test]
        fn malformed_callback_header_names_the_flag_not_the_value() {
            let result = callback_run(&[
                "--callback-url",
                "https://receiver.example/hooks",
                "--callback-header",
                "X-Key: key",
                "--callback-header",
                "Authorization Bearer token-marker",
            ]);
            let Err(CliError::Run(err @ RunError::CallbackHeader(2))) = result else {
                panic!("{result:?}");
            };
            let err = err.to_string();
            assert!(err.contains("`--callback-header` 2"), "{err}");
            assert_no_marker(&err);
        }

        #[test]
        fn empty_callback_header_value_is_sent_empty() {
            for header in ["X-Empty:", "X-Empty:   "] {
                let run = callback_run(&[
                    "--callback-url",
                    "https://receiver.example/hooks",
                    "--callback-header",
                    header,
                ])
                .unwrap();
                let sent = client_callback(run.callback().unwrap()).unwrap();
                assert_eq!(
                    serde_json::to_value(&sent).unwrap()["headers"],
                    serde_json::json!({ "x-empty": "" }),
                    "{header}"
                );
            }
        }

        #[test]
        fn callback_takes_the_headers_in_flag_order() {
            let callback = secret_run().callback().cloned().unwrap();
            let expected = JsonNewCallback::new(
                URL,
                [
                    ("authorization", "Bearer token-marker"),
                    ("x-key", "key-marker"),
                ]
                .map(|(name, value)| (name.to_owned(), value.to_owned())),
                None,
            )
            .unwrap();
            assert_eq!(callback, expected);
        }
    }

    mod backdate {
        use bencher_json::BmfVersion;
        use clap::Parser as _;

        use super::super::{DeclaredBmfVersion, Run};
        use crate::parser::run::CliRun;

        /// Kills: an end time that is not checked against the range of a time.
        #[tokio::test]
        async fn local_run_backdated_to_the_last_time_ends_at_its_start() {
            let args = ["run", "--project", "my-project", "--file", "Cargo.toml"];
            let mut run = Run::try_from(CliRun::try_parse_from(args).unwrap()).unwrap();
            let backdate = chrono::DateTime::<chrono::Utc>::MAX_UTC;
            run.backdate = Some(backdate.into());
            let json_new_run = run
                .generate_report_at(DeclaredBmfVersion::Project(BmfVersion::V0))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (json_new_run.start_time, json_new_run.end_time),
                (backdate, backdate)
            );
        }
    }

    mod measures {
        use bencher_json::BmfVersion;
        use clap::Parser as _;

        use super::super::{DeclaredBmfVersion, Run};
        use crate::parser::run::CliRun;

        /// Kills: a `--measure` list that the parse discards, and a local run whose request
        /// sends no list.
        #[tokio::test]
        async fn local_run_sends_the_listed_measures() {
            assert_eq!(
                sent_measures(&["--file", "Cargo.toml"]).await,
                serde_json::json!(["latency", "Wall Clock"])
            );
        }

        /// Kills: a `--measure` list that the parse discards, and a remote run whose request
        /// sends no list.
        #[cfg(feature = "plus")]
        #[tokio::test]
        async fn image_run_sends_the_listed_measures() {
            assert_eq!(
                sent_measures(&["--image", "alpine:3.18"]).await,
                serde_json::json!(["latency", "Wall Clock"])
            );
        }

        /// The measures the request of a run with `args` lists to keep.
        async fn sent_measures(args: &[&str]) -> serde_json::Value {
            let args = [
                "run",
                "--project",
                "my-project",
                "--measure",
                "latency",
                "--measure",
                "Wall Clock",
            ]
            .iter()
            .chain(args)
            .copied();
            let run = Run::try_from(CliRun::try_parse_from(args).unwrap()).unwrap();
            let json_new_run = run
                .generate_report_at(DeclaredBmfVersion::Project(BmfVersion::V0))
                .await
                .unwrap()
                .unwrap();
            serde_json::to_value(json_new_run).unwrap()["settings"]["measures"].clone()
        }
    }

    mod benchmark_prefix {
        use bencher_json::BmfVersion;
        use clap::Parser as _;

        use super::super::{DeclaredBmfVersion, Run};
        use crate::parser::run::CliRun;

        /// Kills: a `--benchmark-prefix` that the parse discards or trims, and a local run whose
        /// request sends no prefix.
        #[tokio::test]
        async fn local_run_sends_the_benchmark_prefix() {
            assert_eq!(
                sent_prefix(&["--file", "Cargo.toml"]).await,
                serde_json::json!("api ")
            );
        }

        /// Kills: a `--benchmark-prefix` that the parse discards or trims, and a remote run whose
        /// request sends no prefix.
        #[cfg(feature = "plus")]
        #[tokio::test]
        async fn image_run_sends_the_benchmark_prefix() {
            assert_eq!(
                sent_prefix(&["--image", "alpine:3.18"]).await,
                serde_json::json!("api ")
            );
        }

        /// The benchmark prefix the request of a run with `args` sends.
        async fn sent_prefix(args: &[&str]) -> serde_json::Value {
            let args = [
                "run",
                "--project",
                "my-project",
                "--benchmark-prefix",
                "api ",
            ]
            .iter()
            .chain(args)
            .copied();
            let run = Run::try_from(CliRun::try_parse_from(args).unwrap()).unwrap();
            let json_new_run = run
                .generate_report_at(DeclaredBmfVersion::Project(BmfVersion::V1))
                .await
                .unwrap()
                .unwrap();
            serde_json::to_value(json_new_run).unwrap()["settings"]["benchmark_prefix"].clone()
        }
    }
}
