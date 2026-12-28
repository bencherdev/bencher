//! A remote job that asks for its profile, end to end: the API in this process, `runner up`, and a real
//! VM for each execution. Whatever happens to the job, its runner, or its server, the job gives the results
//! that it gives without the profile.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use bencher_api_tests::{LogCapture, TestServer, TestServerOptions, TestUser};
use bencher_json::{
    Clock, DateTime, JobStatus, JobUuid, JsonJob, JsonRunnerKey, ParameterSet, ReportUuid,
    SpecUuid, runner::MissingProfileReason,
};
use bencher_output_protocol::pprof::test_reader::Profile;
use bencher_schema::{
    context::{ArtifactLimit, ArtifactLimits},
    model::runner::settle_between_executions,
    schema,
};
use camino::{Utf8Path, Utf8PathBuf};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream, tcp},
    task::JoinSet,
};

use super::remote::{
    HEARTBEAT_TIMEOUT, JOB_WAIT, JobRequest, NO_UPDATES, PROFILE_RUN, create_runner, download,
    ended, get_job, get_report, insert_spec, push_image, runner_up, streams, submit,
};
use super::scenarios::{StreamedOutput, kill_pid, records_with};

/// How long the machine may stall at any moment without a change of the outcome.
const STALL_SECS: i64 = 3;
/// Long enough for a VM to be in the middle of its command.
const INTO_THE_COMMAND: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy)]
pub(super) struct ProfiledJob {
    pub iterations: usize,
    /// In seconds.
    pub timeout: u32,
    pub event: Option<Event>,
    pub outcome: Outcome,
    /// How the command ends where its profile is taken, if it fails there.
    pub exit_code: Option<i32>,
}

/// What happens to a job, its runner, or its server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Event {
    /// The first iteration fails on a runner that then takes no other.
    FirstFailsOnAnotherRunner,
    /// The job's project is not claimed.
    Unclaimed,
    /// The plan has no room for the profile.
    LimitReached,
    /// The profile's bytes cross the network too slowly.
    SlowUpload,
    /// The server restarts while the profile is taken.
    ServerRestarted,
    /// The runner is killed while it takes the profile.
    RunnerKilled,
}

/// What becomes of the job's profile.
#[derive(Debug, Clone, Copy)]
pub(super) enum Outcome {
    /// It is stored, and passes the check.
    Profile(fn(&Profile) -> Result<()>),
    Missing {
        reason: MissingProfileReason,
        /// A part of what the reason says more.
        error: &'static str,
        /// How many VMs tried to take it.
        runs: usize,
    },
}

impl ProfiledJob {
    /// A job of 1 iteration with time enough, to which nothing happens.
    pub(super) fn giving(outcome: Outcome) -> Self {
        Self {
            iterations: 1,
            timeout: 120,
            event: None,
            outcome,
            exit_code: None,
        }
    }

    /// The same for a job that waits until its profile's time is over. That is 12 seconds: `bencher run`
    /// waits for twice the timeout, and the server keeps the last 20 seconds of that for the results.
    pub(super) fn outwaiting_its_profile(outcome: Outcome) -> Self {
        Self {
            timeout: 16,
            ..Self::giving(outcome)
        }
    }
}

pub(super) fn run_profiled_job(
    job: ProfiledJob,
    image_path: &Utf8Path,
    runner_bin: &Utf8Path,
) -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(profiled_job(job, image_path, runner_bin))
}

async fn profiled_job(
    job: ProfiledJob,
    image_path: &Utf8Path,
    runner_bin: &Utf8Path,
) -> Result<()> {
    let lab = Lab::new(job, image_path, runner_bin).await?;
    let state = lab.state.clone();
    drop(std::fs::remove_dir_all(&state));
    let ran = Box::pin(async {
        let (lab, profiled) = Box::pin(lab.run(true)).await?;
        lab.check_profile(&profiled)
            .await
            .and_then(|()| profiled.check_measured(job))
            .with_context(|| profiled.output.clone())?;
        if job.event == Some(Event::RunnerKilled) {
            // The next runner reclaims what the one that was killed left behind.
            let (_lab, plain) = Box::pin(lab.run(false)).await?;
            plain
                .check_measured(job)
                .with_context(|| plain.output.clone())?;
        }
        Ok(())
    })
    .await;
    drop(std::fs::remove_dir_all(&state));
    ran
}

/// A project with an image, and 2 runners that have never run.
struct Lab {
    job: ProfiledJob,
    server: TestServer,
    front: Front,
    clock: LabClock,
    log: LogCapture,
    user: TestUser,
    slug: String,
    digest: String,
    spec: SpecUuid,
    first: JsonRunnerKey,
    second: JsonRunnerKey,
    runner_bin: Utf8PathBuf,
    state: Utf8PathBuf,
}

/// What a job left.
struct Ran {
    job: JsonJob,
    report: ReportUuid,
    /// How many seconds the server's clock ran from its submit until it was processed.
    took: i64,
    measured: Measured,
    /// What its runners printed and logged.
    output: String,
}

/// What a job measured, less the counts of its guest.
#[derive(Debug, PartialEq)]
struct Measured {
    status: JobStatus,
    /// Each iteration's exit code, stdout, and stderr.
    runs: Vec<(i32, Option<String>, Option<String>)>,
    /// Each stored value, by its iteration.
    values: Vec<(i32, f64)>,
}

impl Ran {
    /// The job measured what it always does: its command prints the same results in every iteration, but
    /// for the first one where that has to fail.
    fn check_measured(&self, job: ProfiledJob) -> Result<()> {
        let failed = usize::from(job.event == Some(Event::FirstFailsOnAnotherRunner));
        let results = "{\"bench\": {\"latency\": {\"value\": 1.0}}}\n";
        let error = "Benchmark exited with non-zero exit code: 1";
        let mut runs = vec![(1, None, Some(error.to_owned())); failed];
        runs.resize(job.iterations, (0, Some(results.to_owned()), None));
        let expected = Measured {
            status: JobStatus::Processed,
            runs,
            values: (failed..job.iterations)
                .map(|iteration| Ok((i32::try_from(iteration)?, 1.0)))
                .collect::<Result<_>>()?,
        };
        ensure!(
            self.measured == expected,
            "the job measured {:?}, not {expected:?}",
            self.measured
        );
        Ok(())
    }
}

impl Lab {
    async fn new(job: ProfiledJob, image_path: &Utf8Path, runner_bin: &Utf8Path) -> Result<Self> {
        let log = LogCapture::default();
        let clock = LabClock::start();
        let server = TestServer::new_with_options(server_options(job, &log, &clock)?).await;
        let front = Front::start(&server, job.event == Some(Event::SlowUpload)).await?;
        let user = server.signup("Profiled", "profiled@example.com").await;
        let org = server.create_org(&user, "Profiled").await;
        let project = server.create_v0_project(&user, &org, "Profiled").await;
        let slug: &str = project.slug.as_ref();
        let digest = push_image(
            &server,
            &server.oci_push_token(&user, &project),
            slug,
            image_path,
        )
        .await
        .context("Failed to push the image")?;
        let spec = insert_spec(&server)?;
        let first = create_runner(&server, &user, "First", &spec).await?;
        let second = create_runner(&server, &user, "Second", &spec).await?;
        if job.event == Some(Event::Unclaimed) {
            diesel::delete(schema::organization_role::table).execute(&mut server.db_conn())?;
        }
        Ok(Self {
            job,
            slug: slug.to_owned(),
            state: super::work_dir().join("profiled-state"),
            runner_bin: runner_bin.to_owned(),
            server,
            front,
            clock,
            log,
            user,
            digest,
            spec,
            first,
            second,
        })
    }

    /// Runs the job to its end with its event, which only a job that takes a profile has if it is of the
    /// profile.
    ///
    /// The server's clock stands still until the profile is sent. The profile has only what is left of the
    /// job's time by then, and on a slow machine the iterations and the calibration of a new runner, which
    /// come first, could leave too little for the event to come before the end.
    async fn run(mut self, profile: bool) -> Result<(Self, Ran)> {
        if profile {
            self.clock.stop();
        }
        let event = self.job.event;
        let fails = event == Some(Event::FirstFailsOnAnotherRunner);
        let (job, report) = submit(
            &self.server,
            (event != Some(Event::Unclaimed)).then_some(&self.user),
            &self.slug,
            &self.digest,
            &self.spec,
            JobRequest {
                iterations: self.job.iterations,
                timeout: self.job.timeout,
                file_paths: &[],
                artifact_paths: &[],
                env: if fails { &[("FAIL", "1")] } else { &[] },
                allow_failure: fails,
                profile,
            },
        )
        .await?;
        let submitted = self.clock.now();

        let mut logs = Vec::new();
        let mut up = self.start(&self.first)?;
        if fails {
            self.until(job, "the first iteration is sent", |executions| {
                !executions.is_empty()
            })
            .await?;
            self.set_takes_jobs(&self.first, false)?;
            self.until(job, "the first iteration ended", |executions| {
                executions
                    .first()
                    .is_some_and(|execution| execution.ended.is_some())
            })
            .await?;
            logs.push(up.stop(libc::SIGTERM)?);
            diesel::sql_query(
                "UPDATE job SET config = json_remove(config, '$.env') WHERE uuid = ?",
            )
            .bind::<diesel::sql_types::Text, _>(job.to_string())
            .execute(&mut self.server.db_conn())?;
            up = self.start(&self.second)?;
        }
        if profile {
            let sent = self.profile_sent(job).await;
            self.clock.go_on();
            if let Err(e) = sent {
                bail!("{e}\n{}", up.stop(libc::SIGKILL)?);
            }
        }
        if profile && matches!(event, Some(Event::ServerRestarted | Event::RunnerKilled)) {
            let started = Instant::now();
            while !up.streamed.has_logged(PROFILE_RUN) {
                if started.elapsed() > JOB_WAIT {
                    bail!("no profile was taken\n{}", up.stop(libc::SIGKILL)?);
                }
                tokio::time::sleep(POLL).await;
            }
            tokio::time::sleep(INTO_THE_COMMAND).await;
            if event == Some(Event::ServerRestarted) {
                self = Box::pin(self.restart()).await?;
            } else {
                kill_pid(up.child.id(), libc::SIGKILL);
            }
        }

        let ended = self.wait_for(job).await;
        let took = self.clock.now().timestamp() - submitted.timestamp();
        logs.push(up.stop(libc::SIGTERM)?);
        self.set_takes_jobs(&self.first, true)?;
        let output = logs.join("\n");
        let ended = ended.with_context(|| output.clone())?;
        let measured = self.measured(&ended, report)?;
        Ok((
            self,
            Ran {
                job: ended,
                report,
                took,
                measured,
                output,
            },
        ))
    }

    fn start(&self, runner: &JsonRunnerKey) -> Result<Up> {
        let mut child = runner_up(&self.runner_bin, &self.front.url(), runner, &self.state)
            .spawn()
            .context("Failed to start `runner up`")?;
        let streamed = StreamedOutput::start(&mut child);
        Ok(Up { child, streamed })
    }

    /// Whether the runner still takes jobs of the spec.
    fn set_takes_jobs(&self, runner: &JsonRunnerKey, takes: bool) -> Result<()> {
        let conn = &mut self.server.db_conn();
        diesel::sql_query(
            "DELETE FROM runner_spec WHERE runner_id = (SELECT id FROM runner WHERE uuid = ?)",
        )
        .bind::<diesel::sql_types::Text, _>(runner.uuid.to_string())
        .execute(conn)?;
        if takes {
            diesel::sql_query(
                "INSERT INTO runner_spec (runner_id, spec_id)
                    SELECT runner.id, spec.id FROM runner, spec WHERE runner.uuid = ? AND spec.uuid = ?",
            )
            .bind::<diesel::sql_types::Text, _>(runner.uuid.to_string())
            .bind::<diesel::sql_types::Text, _>(self.spec.to_string())
            .execute(conn)?;
        }
        Ok(())
    }

    /// Restarts the server as the API restarts, on the same database.
    async fn restart(self) -> Result<Self> {
        let Self {
            job,
            server,
            clock,
            log,
            ..
        } = self;
        self.front.lead_nowhere();
        let server = server.restart(server_options(job, &log, &clock)?).await;
        self.front.lead_to(&server)?;
        bencher_config::spawn_job_recovery(&log.logger(), server.context()).await?;
        Ok(Self {
            server,
            clock,
            log,
            ..self
        })
    }

    async fn until<F>(&self, job: JobUuid, what: &str, is: F) -> Result<()>
    where
        F: Fn(&[Execution]) -> bool,
    {
        let started = Instant::now();
        while !is(&self.executions(job)?) {
            if started.elapsed() > JOB_WAIT {
                bail!("never: {what}");
            }
            tokio::time::sleep(POLL).await;
        }
        Ok(())
    }

    /// Waits until the job's profile is sent, or the job ended without one.
    async fn profile_sent(&self, job: JobUuid) -> Result<()> {
        let started = Instant::now();
        while self.executions(job)?.len() <= self.job.iterations
            && !ended(&get_job(&self.server, &self.user, &self.slug, job).await?)
        {
            if started.elapsed() > JOB_WAIT {
                bail!("the profile was never sent");
            }
            tokio::time::sleep(POLL).await;
        }
        Ok(())
    }

    /// Waits for the job's end with the server's look at its jobs, which the test server has not.
    async fn wait_for(&self, job: JobUuid) -> Result<JsonJob> {
        let started = Instant::now();
        loop {
            let json_job = get_job(&self.server, &self.user, &self.slug, job).await?;
            if ended(&json_job) {
                return Ok(json_job);
            }
            if started.elapsed() > JOB_WAIT {
                bail!("the job was still {} after {JOB_WAIT:?}", json_job.status);
            }
            tokio::time::sleep(POLL).await;
            settle_between_executions(&self.log.logger(), self.server.context()).await?;
        }
    }

    /// How many seconds `bencher run` waits for the job.
    fn wait_secs(&self) -> i64 {
        i64::from(self.job.timeout) * i64::from(bencher_json::runner::JOB_WAIT_TIMEOUTS)
    }

    fn executions(&self, job: JobUuid) -> Result<Vec<Execution>> {
        Ok(schema::job_execution::table
            .inner_join(schema::job::table)
            .inner_join(schema::runner::table)
            .filter(schema::job::uuid.eq(job.to_string()))
            .order(schema::job_execution::iteration)
            .select((
                schema::runner::uuid,
                schema::job_execution::timeout,
                schema::job_execution::started,
                schema::job_execution::ended,
            ))
            .load::<(String, i32, Option<i64>, Option<i64>)>(&mut self.server.db_conn())?
            .into_iter()
            .map(|(runner, timeout, started, ended)| Execution {
                runner,
                timeout: i64::from(timeout),
                started,
                ended,
            })
            .collect())
    }

    fn measured(&self, job: &JsonJob, report: ReportUuid) -> Result<Measured> {
        let values: Vec<(i32, f64, ParameterSet)> = schema::metric::table
            .inner_join(
                schema::report_benchmark::table
                    .inner_join(schema::report::table)
                    .inner_join(schema::variant::table),
            )
            .filter(schema::report::uuid.eq(report.to_string()))
            .order((schema::report_benchmark::iteration, schema::metric::value))
            .select((
                schema::report_benchmark::iteration,
                schema::metric::value,
                schema::variant::parameters,
            ))
            .load(&mut self.server.db_conn())?;
        Ok(Measured {
            status: job.status,
            runs: job
                .output
                .iter()
                .flat_map(|output| &output.results)
                .map(|run| (run.exit_code, run.stdout.clone(), run.stderr.clone()))
                .collect(),
            values: values
                .into_iter()
                .filter(|(.., parameters)| !parameters.canonical().contains("bencher.source"))
                .map(|(iteration, value, _parameters)| (iteration, value))
                .collect(),
        })
    }

    /// The profile, or why there is none, is there, in time, and only 1 VM at most took it.
    async fn check_profile(&self, ran: &Ran) -> Result<()> {
        let ProfiledJob {
            iterations,
            timeout: _,
            event,
            outcome,
            exit_code,
        } = self.job;
        let output = ran.job.output.as_ref().context("the job has no output")?;
        ensure!(
            output.profile_exit_code == exit_code,
            "the output says that the profiled command ended with {:?}, not {exit_code:?}",
            output.profile_exit_code
        );
        let missing = output.missing_profile.as_ref();
        let report = get_report(&self.server, &self.user, &self.slug, ran.report).await?;
        let artifacts = report.artifacts.unwrap_or_default();
        let runs = match outcome {
            Outcome::Profile(check) => {
                ensure!(missing.is_none(), "the profile is missing: {missing:?}");
                let [artifact] = artifacts.as_slice() else {
                    bail!("expected the profile alone: {artifacts:?}");
                };
                ensure!(
                    artifact.profile == Some(true)
                        && artifact.path.as_ref() == "profile.pprof"
                        && usize::try_from(artifact.iteration.0) == Ok(iterations),
                    "{artifact:?}"
                );
                let bytes =
                    download(&self.server, &self.user, &self.slug, ran.report, artifact).await?;
                let profile = Profile::read(&bytes).context("The profile is no pprof file")?;
                check(&profile)?;
                super::profile::assert_exit_code(&profile, exit_code.unwrap_or_default())?;
                1
            },
            Outcome::Missing {
                reason,
                error,
                runs,
            } => {
                ensure!(artifacts.is_empty(), "artifacts: {artifacts:?}");
                ensure!(
                    missing.is_some_and(|missing| missing.reason == reason
                        && missing.error.as_deref().unwrap_or_default().contains(error)),
                    "missing for {missing:?}, not {reason:?}: {error}"
                );
                runs
            },
        };
        let taken = records_with(&ran.output, PROFILE_RUN).count();
        ensure!(taken == runs, "{taken} VMs took the profile, not {runs}");
        ensure!(
            ran.took < self.wait_secs(),
            "the results came after {}s, and `bencher run` waits {}s",
            ran.took,
            self.wait_secs()
        );

        let executions = self.executions(ran.job.uuid)?;
        ensure!(executions.len() == iterations + runs, "{executions:?}");
        if let Some(profile) = executions.get(iterations) {
            let took = profile
                .ended
                .zip(profile.started)
                .map(|(end, start)| end - start);
            ensure!(
                took.is_some_and(|took| took <= profile.timeout + STALL_SECS),
                "the profile outlasted its budget: {profile:?}"
            );
        }
        let first = self.first.uuid.to_string();
        let on_first = executions
            .iter()
            .filter(|execution| execution.runner == first)
            .count();
        let expected = if event == Some(Event::FirstFailsOnAnotherRunner) {
            1
        } else {
            executions.len()
        };
        ensure!(
            on_first == expected,
            "{on_first} on the first: {executions:?}"
        );
        Ok(())
    }
}

#[derive(Debug)]
struct Execution {
    runner: String,
    timeout: i64,
    started: Option<i64>,
    ended: Option<i64>,
}

/// A `runner up`.
struct Up {
    child: std::process::Child,
    streamed: StreamedOutput,
}

impl Up {
    /// Stops the runner, and returns its logs.
    fn stop(self, signal: libc::c_int) -> Result<String> {
        let Self {
            mut child,
            streamed,
        } = self;
        kill_pid(child.id(), signal);
        child.wait()?;
        let (stdout, stderr) = streamed.join();
        Ok(streams(&stdout, &stderr))
    }
}

/// The server's clock, which can stand still, and then goes on from where it stood.
#[derive(Clone)]
struct LabClock(Arc<Mutex<Time>>);

#[derive(Clone, Copy)]
struct Time {
    shown: DateTime,
    /// When it showed that, from where it runs, or `None` while it stands still.
    since: Option<DateTime>,
}

impl LabClock {
    fn start() -> Self {
        let now = DateTime::now();
        Self(Arc::new(Mutex::new(Time {
            shown: now,
            since: Some(now),
        })))
    }

    fn now(&self) -> DateTime {
        let Time { shown, since } = *self.time();
        since.map_or(shown, |since| {
            shown + (DateTime::now().into_inner() - since.into_inner())
        })
    }

    fn stop(&self) {
        let shown = self.now();
        *self.time() = Time { shown, since: None };
    }

    fn go_on(&self) {
        self.time().since = Some(DateTime::now());
    }

    fn time(&self) -> MutexGuard<'_, Time> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn server_options(
    job: ProfiledJob,
    log: &LogCapture,
    clock: &LabClock,
) -> Result<TestServerOptions> {
    let clock = clock.clone();
    let full = ArtifactLimit {
        per_run: 100,
        total: 100,
    };
    Ok(TestServerOptions {
        clock: Some(Clock::Custom(Arc::new(move || clock.now()))),
        heartbeat_timeout: Some(HEARTBEAT_TIMEOUT),
        log: Some(log.logger()),
        runner_update_base_url: Some(NO_UPDATES.parse()?),
        artifact_limits: (job.event == Some(Event::LimitReached)).then_some(ArtifactLimits {
            free: full,
            pro: full,
        }),
        ..TestServerOptions::default()
    })
}

/// What stands between the runners and the server: 1 address that outlives a restart of the server, and
/// a network that can be slow.
struct Front {
    address: SocketAddr,
    /// None while the server restarts.
    server: Arc<Mutex<Option<SocketAddr>>>,
    _tasks: JoinSet<()>,
}

impl Front {
    async fn start(server: &TestServer, slow_uploads: bool) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = Arc::new(Mutex::new(Some(address_of(server)?)));
        let leads_to = Arc::clone(&server);
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let mut relays = JoinSet::new();
            while let Ok((client, _)) = listener.accept().await {
                let server = *leads_to.lock().unwrap_or_else(PoisonError::into_inner);
                // With no server, the client's connection closes.
                if let Some(server) = server
                    && let Ok(server) = TcpStream::connect(server).await
                {
                    relays.spawn(relay(client, server, slow_uploads));
                }
            }
        });
        Ok(Self {
            address,
            server,
            _tasks: tasks,
        })
    }

    fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    fn lead_to(&self, server: &TestServer) -> Result<()> {
        *self.server.lock().unwrap_or_else(PoisonError::into_inner) = Some(address_of(server)?);
        Ok(())
    }

    /// Another program may get the port of a server that stops.
    fn lead_nowhere(&self) {
        *self.server.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

fn address_of(server: &TestServer) -> Result<SocketAddr> {
    let address = server
        .url
        .trim_start_matches("http://")
        .trim_end_matches('/');
    address
        .replace("localhost", "127.0.0.1")
        .parse()
        .with_context(|| format!("no address in {address}"))
}

async fn relay(client: TcpStream, server: TcpStream, slow_uploads: bool) {
    let (from_client, to_client) = client.into_split();
    let (from_server, to_server) = server.into_split();
    tokio::join!(
        pass_on(from_client, to_server, slow_uploads),
        pass_on(from_server, to_client, false)
    );
}

/// Passes the bytes on until either side is gone, and with `slow_uploads` a chunk of a file so slowly
/// that it never arrives.
async fn pass_on(mut from: tcp::OwnedReadHalf, mut to: tcp::OwnedWriteHalf, slow_uploads: bool) {
    let mut buffer = vec![0; 64 * 1024];
    let mut is_slow = false;
    while let Ok(read) = from.read(&mut buffer).await {
        let bytes = buffer.get(..read).unwrap_or_default();
        if bytes.is_empty() {
            break;
        }
        is_slow |= slow_uploads && bytes.starts_with(b"PATCH ");
        for part in bytes.chunks(if is_slow { 32 } else { bytes.len() }) {
            if is_slow {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            if to.write_all(part).await.is_err() {
                return;
            }
        }
    }
    drop(to.shutdown().await);
}
