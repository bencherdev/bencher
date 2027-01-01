use std::{
    collections::{BTreeMap, HashMap},
    mem,
    pin::pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bencher_json::Clock;
use diesel::r2d2::{ConnectionManager, Pool, PooledConnection};
use slog::Logger;
use tokio::{sync::Notify, task::JoinHandle, time::Instant};
use tokio_util::sync::CancellationToken;

use super::{Database, DbConnection, immediate_transaction};
use crate::model::project::{
    ProjectId,
    report::ReportId,
    threshold::{
        changepoint_pending::{LinesPage, PendingProjects, PendingReport, QueuePosition},
        changepoint_scan::{Scan, ScanError, WatchedLine},
    },
};

/// The most reports of a project the task reads from its queue at once. A line that several of them
/// queued is scanned once.
const BATCH: i64 = 64;

/// The most metrics in a batch of more than 1 report. Each page reads all that are left of its
/// reports.
const BATCH_METRICS: i64 = 1 << 20;

/// The most lines of a project the task scans in a turn, and so the most in a page. The task holds
/// 1 page at a time, and 1 page of a report as it adds it.
const TURN_LINES: usize = 256;

/// How long a project starts pages in a turn, and how long it starts scans of a page once the page
/// is read. The last of each can end later.
const TURN: Duration = Duration::from_secs(1);

/// Owns the task that scans each line a changepoint model watches after a report touches it.
#[derive(Clone)]
pub struct Changepoints {
    wake: Arc<Notify>,
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
}

/// When a report handed its lines over: a moment of this process, after the time the report had
/// already waited in the queue when the task read it.
#[derive(Debug, Clone, Copy)]
struct HandedOver {
    at: Instant,
    waited: Duration,
}

impl HandedOver {
    /// A report that had already waited this long when the task read it.
    fn waited(waited: Duration) -> Self {
        Self {
            at: Instant::now(),
            waited,
        }
    }

    fn elapsed(self) -> Duration {
        self.waited.saturating_add(self.at.elapsed())
    }
}

impl Changepoints {
    /// Start the task, which scans the lines of the reports in its queue, at its start and at each
    /// wake, until `shutdown`.
    pub fn spawn(
        log: Logger,
        database: &Database,
        shutdown: CancellationToken,
        clock: Clock,
    ) -> Self {
        let scanner = Scanner {
            connection: Arc::clone(&database.connection),
            reader: database.auth_pool.clone(),
            clock,
            batch_metrics: BATCH_METRICS,
            read_lines: Arc::new(PendingReport::lines),
            read_line: Arc::new(Scan::read),
        };
        Self::start(log, scanner, shutdown, Backlog::exported())
    }

    /// A handle with no task, so each report keeps its row for the next start.
    pub fn none() -> Self {
        Self {
            wake: Arc::new(Notify::new()),
            task: Arc::new(Mutex::new(None)),
        }
    }

    fn start<S: Scans + Send + 'static>(
        log: Logger,
        scanner: S,
        shutdown: CancellationToken,
        backlog: Backlog,
    ) -> Self {
        let wake = Arc::new(Notify::new());
        let task = tokio::spawn(run(scanner, Arc::clone(&wake), shutdown, log, backlog));
        Self {
            wake,
            task: Arc::new(Mutex::new(Some(task))),
        }
    }

    /// Wake the task for a report whose row just committed, without waiting on it. Wakes before the
    /// task next waits are 1 wake.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Wait for the task, which the shutdown signal stops.
    pub async fn drain(&self, log: &Logger) {
        let task = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(task) = task
            && let Err(e) = task.await
        {
            slog::error!(log, "Changepoint task failed: {e}");
        }
    }
}

/// What the task's loop drives, apart from the loop so its queue can be tested alone.
trait Scans {
    /// The projects with reports in the queue, or none if the read fails, which leaves them to the
    /// next wake.
    fn projects(&mut self, log: &Logger) -> impl Future<Output = Option<PendingProjects>> + Send;

    /// The next batch of the project's reports, each with how long it has waited, oldest first, from
    /// its first or after `after`, up to and with `newest`, or none if the read fails, which leaves
    /// them to the next wake.
    fn reports(
        &mut self,
        log: &Logger,
        project: ProjectId,
        after: Option<QueuePosition>,
        newest: QueuePosition,
    ) -> impl Future<Output = Option<Vec<(PendingReport, Duration)>>> + Send;

    /// Up to `limit` lines of the report that a changepoint model watches now, from its first or
    /// after `after`, or none for a report that is gone or whose read fails on the database, which
    /// keeps its row. A read that panics would panic again, so its report has no line left, and its
    /// row goes.
    fn lines(
        &mut self,
        log: &Logger,
        report: PendingReport,
        after: Option<WatchedLine>,
        limit: usize,
    ) -> impl Future<Output = Option<LinesPage>> + Send;

    /// Scan the line. Once `shutdown` is cancelled, the scan ends at its next step.
    fn scan(
        &mut self,
        log: &Logger,
        line: WatchedLine,
        shutdown: &CancellationToken,
    ) -> impl Future<Output = ScanEnd> + Send;

    /// Delete the row of a report whose every line is scanned, unless the report wrote it again
    /// since its read. Once `shutdown` is cancelled, the row stays.
    fn scanned(
        &mut self,
        log: &Logger,
        report: PendingReport,
        shutdown: &CancellationToken,
    ) -> impl Future<Output = ()> + Send;
}

/// How the scan of a line ended, for the reports that queued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanEnd {
    /// Scanned, or failed in a way that a scan again would repeat, as an analysis error or a panic:
    /// its reports are done with it.
    Done,
    /// Failed on the database, as a busy database fails: its reports keep their rows, so it is
    /// scanned again after the next wake.
    Retry,
}

/// Scan the lines of the reports in the queue, at the start and at each wake, until `shutdown`.
/// Each project with reports left takes 1 turn in each round, however much it has to scan. It reads
/// its reports oldest first a batch at a time, and the lines of a batch a page at a time, so what
/// the task holds does not grow with a report. A report's row goes once every line of it is
/// scanned, and the project reads a row that stays again once it is past its newest report and the
/// task was woken.
async fn run<S: Scans>(
    mut scanner: S,
    wake: Arc<Notify>,
    shutdown: CancellationToken,
    log: Logger,
    backlog: Backlog,
) {
    let mut places = HashMap::new();
    loop {
        let Some(is_over) = round(&mut scanner, &mut places, &shutdown, &log, &backlog).await
        else {
            return;
        };
        let is_awake = if is_over {
            if shutdown
                .run_until_cancelled(wake.notified())
                .await
                .is_none()
            {
                return;
            }
            true
        } else {
            pin!(wake.notified()).enable()
        };
        if is_awake {
            for place in places.values_mut() {
                place.is_woken = true;
            }
        }
    }
}

/// Give a turn to each project with reports left, in the order of their oldest reports, and keep
/// the places of those alone. Returns whether no project had any left, or none if `shutdown` cuts a
/// read or a scan.
async fn round<S: Scans>(
    scanner: &mut S,
    places: &mut HashMap<ProjectId, Place>,
    shutdown: &CancellationToken,
    log: &Logger,
    backlog: &Backlog,
) -> Option<bool> {
    let read = shutdown.run_until_cancelled(scanner.projects(log)).await?;
    let Some(PendingProjects { projects, reports }) = read else {
        return Some(true);
    };
    backlog.pending.store(reports, Ordering::Relaxed);
    let mut is_over = true;
    let mut last_places = mem::take(places);
    for (project, newest) in projects {
        let mut place = last_places.remove(&project).unwrap_or_default();
        if !place.has_left(newest) && mem::take(&mut place.is_woken) {
            place.after = None;
        }
        if place.has_left(newest) {
            is_over = false;
            place
                .turn(scanner, project, newest, shutdown, log, backlog)
                .await?;
        }
        places.insert(project, place);
    }
    Some(is_over)
}

/// The place of a project in its reports.
#[derive(Default)]
struct Place {
    /// The last report read.
    after: Option<QueuePosition>,
    /// Whether the task was woken since the project last started from its oldest report.
    is_woken: bool,
    /// The walk over the last batch read.
    walk: Walk,
}

impl Place {
    /// Whether the project, whose newest report stands at `newest`, has reports left.
    fn has_left(&self, newest: QueuePosition) -> bool {
        !self.walk.reports.is_empty() || self.after.is_none_or(|after| after < newest)
    }

    /// Scan the next lines of the project's batch, or of its next batch, until the end of the batch
    /// or of the turn. Returns none if `shutdown` cuts a read or a scan.
    async fn turn<S: Scans>(
        &mut self,
        scanner: &mut S,
        project: ProjectId,
        newest: QueuePosition,
        shutdown: &CancellationToken,
        log: &Logger,
        backlog: &Backlog,
    ) -> Option<()> {
        if self.walk.reports.is_empty() {
            let reports = shutdown
                .run_until_cancelled(scanner.reports(log, project, self.after, newest))
                .await?
                .unwrap_or_default();
            self.after = Some(
                reports
                    .last()
                    .map_or(newest, |(report, _)| report.position()),
            );
            self.walk = Walk::new(reports);
        }
        let ends = Instant::now() + TURN;
        let mut left = TURN_LINES;
        while !self.walk.reports.is_empty() && left > 0 && Instant::now() < ends {
            let lines = self
                .walk
                .scan_page(scanner, left, TURN, shutdown, log, backlog)
                .await?;
            left = left.saturating_sub(lines);
        }
        Some(())
    }
}

/// A walk over the lines of a batch of reports, in the order of [`WatchedLine`], so a line that
/// several of them queued is scanned once, and the last line passed stands for every line before
/// it.
#[derive(Default)]
struct Walk {
    /// The reports with lines left, in the order of their scopes, and oldest first within one.
    reports: Vec<Queued>,
    /// The last line passed.
    after: Option<WatchedLine>,
}

/// A report of a batch, as the task read its row.
struct Queued {
    row: PendingReport,
    at: HandedOver,
    /// Whether the scan of one of its lines failed on the database, so its row stays.
    kept: bool,
}

impl Walk {
    fn new(reports: Vec<(PendingReport, Duration)>) -> Self {
        let mut reports = reports
            .into_iter()
            .map(|(row, waited)| Queued {
                row,
                at: HandedOver::waited(waited),
                kept: false,
            })
            .collect::<Vec<_>>();
        reports.sort_by_key(|queued| queued.row.scope);
        Self {
            reports,
            after: None,
        }
    }

    /// Read up to `limit` of the next lines, scan the first of them and those that start in less
    /// than `time` from the end of the read, and delete the row of each report whose lines are all
    /// done. Returns the number of lines scanned, or none if `shutdown` cuts the read or a scan.
    async fn scan_page<S: Scans>(
        &mut self,
        scanner: &mut S,
        limit: usize,
        time: Duration,
        shutdown: &CancellationToken,
        log: &Logger,
        backlog: &Backlog,
    ) -> Option<usize> {
        let Page { lines, next } = self.read_page(scanner, limit, shutdown, log).await?;
        // From the end of the read: a page whose read used up this time would be read again for each
        // of its lines.
        let ends = Instant::now() + time;
        let mut count: usize = 0;
        for (line, waiting) in lines {
            if count > 0 && Instant::now() >= ends {
                return Some(count);
            }
            let end = scanner.scan(log, line.clone(), shutdown).await;
            if shutdown.is_cancelled() {
                return None;
            }
            if end == ScanEnd::Done {
                (backlog.lag)(waiting.at.elapsed());
            }
            for report in waiting.reports {
                self.line_ended(report, end, scanner, shutdown, log).await;
            }
            self.after = Some(line);
            count = count.saturating_add(1);
        }
        if next.is_some() {
            self.after = next;
        }
        Some(count)
    }

    /// Read the next lines of the reports with the first scope. A report with none left is done.
    async fn read_page<S: Scans>(
        &mut self,
        scanner: &mut S,
        limit: usize,
        shutdown: &CancellationToken,
        log: &Logger,
    ) -> Option<Page> {
        let mut page = Page::default();
        let Some(scope) = self.reports.first().map(|queued| queued.row.scope) else {
            return Some(page);
        };
        let after = self.after.take();
        for queued in mem::take(&mut self.reports) {
            if queued.row.scope != scope {
                self.reports.push(queued);
                continue;
            }
            let lines = shutdown
                .run_until_cancelled(scanner.lines(log, queued.row, after.clone(), limit))
                .await?;
            // A report that is gone, or whose read fails, leaves the walk with its row as it is.
            let Some(lines) = lines else {
                continue;
            };
            if lines.lines.is_empty() && lines.next.is_none() {
                queued.done(scanner, shutdown, log).await;
            } else {
                page.add(&queued, lines, limit);
                self.reports.push(queued);
            }
        }
        Some(page)
    }

    /// Record how the scan of a line ended for a report that waited on it.
    async fn line_ended<S: Scans>(
        &mut self,
        Waits { report, is_last }: Waits,
        end: ScanEnd,
        scanner: &mut S,
        shutdown: &CancellationToken,
        log: &Logger,
    ) {
        let Some(index) = self
            .reports
            .iter()
            .position(|queued| queued.row.report_id == report)
        else {
            return;
        };
        if let Some(queued) = self.reports.get_mut(index) {
            queued.kept |= end == ScanEnd::Retry;
        }
        if is_last {
            self.reports
                .remove(index)
                .done(scanner, shutdown, log)
                .await;
        }
    }
}

impl Queued {
    /// Every line of the report is done, so its row goes, unless one of them failed.
    async fn done<S: Scans>(self, scanner: &mut S, shutdown: &CancellationToken, log: &Logger) {
        let Self { row, at: _, kept } = self;
        if !kept {
            scanner.scanned(log, row, shutdown).await;
        }
    }
}

/// The next lines of a walk, each once with the reports that wait on it.
#[derive(Default)]
struct Page {
    lines: BTreeMap<WatchedLine, Waiting>,
    /// The line the next page starts after, or none if no report has a line past the page.
    next: Option<WatchedLine>,
}

/// The reports that wait on a line.
struct Waiting {
    /// The hand-over of the first, which is the oldest.
    at: HandedOver,
    reports: Vec<Waits>,
}

struct Waits {
    report: ReportId,
    /// Whether the line is the last of the report.
    is_last: bool,
}

impl Page {
    /// Add the next lines of a report, and keep the first `limit` lines of the page.
    fn add(&mut self, queued: &Queued, LinesPage { lines, next }: LinesPage, limit: usize) {
        let Queued { row, at, kept: _ } = queued;
        let mut lines = lines.into_iter().peekable();
        while let Some(line) = lines.next() {
            let waits = Waits {
                report: row.report_id,
                is_last: next.is_none() && lines.peek().is_none(),
            };
            self.lines
                .entry(line)
                .or_insert_with(|| Waiting {
                    at: *at,
                    reports: Vec::new(),
                })
                .reports
                .push(waits);
        }
        // Past where the read of any report ends, that report may hold a line the page leaves out.
        self.next = match (self.next.take(), next) {
            (Some(end), Some(next)) => Some(end.min(next)),
            (end, next) => end.or(next),
        };
        if let Some(next) = &self.next {
            self.lines.retain(|line, _| line <= next);
        }
        if self.lines.len() > limit {
            while self.lines.len() > limit {
                self.lines.pop_last();
            }
            self.next = self.lines.last_key_value().map(|(line, _)| line.clone());
        }
    }
}

/// What the task measures of its backlog.
#[derive(Clone)]
struct Backlog {
    /// The number of reports in the queue, as of the start of the round.
    pending: Arc<AtomicUsize>,
    /// Takes each scan's lag: the time from the hand-over of the oldest report that queued its line
    /// to the end of the scan. A scan cut short by shutdown, or that failed on the database, has
    /// none.
    lag: Arc<dyn Fn(Duration) + Send + Sync>,
}

impl Backlog {
    /// The backlog the API's meter reads: the pending reports gauge reads the count at each
    /// export, and the scan lag histogram takes each lag.
    fn exported() -> Self {
        let pending = Arc::new(AtomicUsize::new(0));
        #[cfg(feature = "otel")]
        {
            let pending = Arc::clone(&pending);
            bencher_otel::ApiMeter::observe(
                bencher_otel::ApiGauge::ChangepointPending,
                move || i64::try_from(pending.load(Ordering::Relaxed)).ok(),
            );
        }
        #[cfg(feature = "otel")]
        let lag = |lag: Duration| {
            bencher_otel::ApiMeter::record(
                bencher_otel::ApiHistogram::ChangepointScanLag,
                lag.as_secs_f64(),
            );
        };
        #[cfg(not(feature = "otel"))]
        let lag = |_: Duration| {};
        Self {
            pending,
            lag: Arc::new(lag),
        }
    }
}

/// What the task scans with: the read pool for the line, and the writer for its changepoints.
struct Scanner {
    connection: Arc<tokio::sync::Mutex<DbConnection>>,
    reader: Pool<ConnectionManager<DbConnection>>,
    clock: Clock,
    /// [`BATCH_METRICS`], apart from the scanner so a test can reach it.
    batch_metrics: i64,
    read_lines: ReadLines,
    read_line: ReadLine,
}

/// How the task reads a report's lines: [`PendingReport::lines`], apart from the scanner so a test
/// can fail it.
type ReadLines = Arc<
    dyn Fn(
            &PendingReport,
            &mut DbConnection,
            Option<&WatchedLine>,
            usize,
        ) -> diesel::QueryResult<Option<LinesPage>>
        + Send
        + Sync,
>;

/// How a scan reads and analyses its line: [`Scan::read`], apart from the scanner so a test can
/// slow it or fail it.
type ReadLine = Arc<
    dyn Fn(
            &Logger,
            &mut DbConnection,
            &WatchedLine,
            &dyn Fn() -> bool,
        ) -> Result<Option<Scan>, ScanError>
        + Send
        + Sync,
>;

impl Scans for Scanner {
    async fn projects(&mut self, log: &Logger) -> Option<PendingProjects> {
        self.read_blocking(log, PendingReport::projects).await.ok()
    }

    async fn reports(
        &mut self,
        log: &Logger,
        project: ProjectId,
        after: Option<QueuePosition>,
        newest: QueuePosition,
    ) -> Option<Vec<(PendingReport, Duration)>> {
        let metrics = self.batch_metrics;
        let reports = self
            .read_blocking(log, move |conn| {
                PendingReport::oldest(conn, project, after, newest, BATCH, metrics)
            })
            .await
            .ok()?;
        let now = self.clock.now();
        Some(
            reports
                .into_iter()
                .map(|report| {
                    let waited = Duration::try_from_secs_f64(report.created.elapsed_secs(now))
                        .unwrap_or(Duration::ZERO);
                    (report, waited)
                })
                .collect(),
        )
    }

    async fn lines(
        &mut self,
        log: &Logger,
        report: PendingReport,
        after: Option<WatchedLine>,
        limit: usize,
    ) -> Option<LinesPage> {
        let read_lines = Arc::clone(&self.read_lines);
        match self
            .read_blocking(log, move |conn| {
                read_lines(&report, conn, after.as_ref(), limit)
            })
            .await
        {
            Ok(lines) => lines,
            Err(ReadFailed::Database) => None,
            Err(ReadFailed::Panicked) => Some(LinesPage::default()),
        }
    }

    /// Read and analyse the line on a blocking thread with a connection of the read pool, then
    /// reconcile its changepoints in one short write. Nothing is written after shutdown.
    async fn scan(
        &mut self,
        log: &Logger,
        line: WatchedLine,
        shutdown: &CancellationToken,
    ) -> ScanEnd {
        let Some(mut conn) = shutdown.run_until_cancelled(self.read()).await else {
            return ScanEnd::Retry;
        };
        let read_line = Arc::clone(&self.read_line);
        let scan = tokio::task::spawn_blocking({
            let log = log.clone();
            let line = line.clone();
            let shutdown = shutdown.clone();
            move || read_line(&log, &mut conn, &line, &|| shutdown.is_cancelled())
        })
        .await;
        let scan = match scan {
            Ok(Ok(Some(scan))) => scan,
            Ok(Ok(None)) => return ScanEnd::Done,
            Ok(Err(e)) => {
                slog::error!(log, "Failed to scan a line for changepoints"; "line" => ?line, "error" => %e);
                return match e {
                    ScanError::Read(_) => ScanEnd::Retry,
                    ScanError::Analyse(_) => ScanEnd::Done,
                };
            },
            Err(e) => {
                slog::error!(log, "Failed to scan a line for changepoints"; "line" => ?line, "error" => %e);
                return ScanEnd::Done;
            },
        };
        let now = self.clock.now();
        let Some(mut writer) = shutdown.run_until_cancelled(self.connection.lock()).await else {
            return ScanEnd::Retry;
        };
        if let Err(e) = immediate_transaction(&mut writer, |conn| scan.write(conn, now)) {
            slog::error!(log, "Failed to write the changepoints of a line"; "line" => ?line, "error" => %e);
            return ScanEnd::Retry;
        }
        ScanEnd::Done
    }

    async fn scanned(&mut self, log: &Logger, report: PendingReport, shutdown: &CancellationToken) {
        let Some(mut writer) = shutdown.run_until_cancelled(self.connection.lock()).await else {
            return;
        };
        if let Err(e) = report.delete(&mut writer) {
            slog::error!(log, "Failed to delete the row of a scanned report"; "report" => ?report.report_id, "error" => %e);
        }
    }
}

impl Scanner {
    /// Run a read of the queue on a blocking thread with a connection of the read pool. A failure
    /// is logged.
    async fn read_blocking<T: Send + 'static>(
        &self,
        log: &Logger,
        read: impl FnOnce(&mut DbConnection) -> diesel::QueryResult<T> + Send + 'static,
    ) -> Result<T, ReadFailed> {
        let mut conn = self.read().await;
        let read = tokio::task::spawn_blocking(move || read(&mut conn)).await;
        match read {
            Ok(Ok(read)) => Ok(read),
            Ok(Err(e)) => {
                slog::error!(log, "Failed to read the reports to scan for changepoints"; "error" => %e);
                Err(ReadFailed::Database)
            },
            Err(e) => {
                slog::error!(log, "Failed to read the reports to scan for changepoints"; "error" => %e);
                Err(ReadFailed::Panicked)
            },
        }
    }

    /// A read connection, however long the pool stays busy.
    async fn read(&self) -> PooledConnection<ConnectionManager<DbConnection>> {
        loop {
            if let Some(conn) = self.reader.try_get() {
                return conn;
            }
            tokio::time::sleep(self.reader.connection_timeout()).await;
        }
    }
}

/// How a read of the queue failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadFailed {
    /// On the database, as a busy database fails, which a later read may not.
    Database,
    /// In a panic, which a later read repeats.
    Panicked,
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeSet, HashMap, HashSet},
        ops::RangeInclusive,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    use bencher_changepoint::ChangepointError;
    use bencher_json::{Clock, DateTime, MetricName};
    use diesel::{
        Connection as _, QueryDsl as _, RunQueryDsl as _,
        connection::SimpleConnection as _,
        r2d2::{ConnectionManager, Pool},
    };
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;
    use slog::{Drain as _, Logger};
    use tokio::sync::{
        Notify, Semaphore,
        mpsc::{self, error::TryRecvError},
    };
    use tokio_util::sync::CancellationToken;

    use super::{
        BATCH, BATCH_METRICS, Backlog, Changepoints, ReadLine, ReadLines, ScanEnd, Scanner, Scans,
        TURN, TURN_LINES, Walk,
    };
    use crate::{
        context::DbConnection,
        model::project::{
            ProjectId,
            benchmark::BenchmarkId,
            branch::head::HeadId,
            measure::MeasureId,
            report::ReportId,
            testbed::TestbedId,
            threshold::{
                ThresholdId,
                changepoint::{ChangepointId, ChangepointLine, ChangepointState, QueryChangepoint},
                changepoint_pending::{
                    LinesPage, PendingProjects, PendingReport, PendingReportId, QueuePosition,
                },
                changepoint_scan::{
                    Scan, ScanError, WatchedLine,
                    tests::{Capture, Line},
                },
            },
            variant::VariantId,
        },
        run_migrations, schema, test_db,
    };

    fn line(benchmark: i32) -> WatchedLine {
        WatchedLine {
            line: ChangepointLine {
                project_id: ProjectId::from_raw(1),
                head_id: HeadId::from_raw(1),
                testbed_id: TestbedId::from_raw(1),
                spec_id: None,
                benchmark_id: BenchmarkId::from_raw(benchmark),
                variant_id: VariantId::from_raw(benchmark),
                measure_id: MeasureId::from_raw(1),
                metric: MetricName::value(),
            },
            threshold_id: ThresholdId::from_raw(1),
        }
    }

    fn of_project(project: i32, benchmark: i32) -> WatchedLine {
        let mut line = line(benchmark);
        line.line.project_id = ProjectId::from_raw(project);
        line
    }

    fn on_head(head: i32, benchmark: i32) -> WatchedLine {
        let mut line = line(benchmark);
        line.line.head_id = HeadId::from_raw(head);
        line
    }

    fn report(number: i32) -> ReportId {
        ReportId::from_raw(number)
    }

    fn log() -> Logger {
        Logger::root(slog::Discard, slog::o!())
    }

    /// A backlog that keeps every lag it takes.
    fn backlog() -> (Backlog, Arc<Mutex<Vec<Duration>>>) {
        let lags = Arc::new(Mutex::new(Vec::new()));
        let backlog = Backlog {
            pending: Arc::new(AtomicUsize::new(0)),
            lag: Arc::new({
                let lags = Arc::clone(&lags);
                move |lag| lags.lock().expect("a record").push(lag)
            }),
        };
        (backlog, lags)
    }

    /// A queue held in memory. It records each line it scans, and finishes a scan only once a
    /// permit is released for it or shutdown. Its reports are the ones a test queues, and it
    /// records each report whose row it deletes.
    #[derive(Clone)]
    struct Held {
        scanned: Arc<Mutex<Vec<WatchedLine>>>,
        permits: Arc<Semaphore>,
        lines: Arc<Mutex<HashMap<ReportId, Vec<WatchedLine>>>>,
        /// The queue's rows, each with how long it has waited.
        rows: Arc<Mutex<Vec<(PendingReport, Duration)>>>,
        deleted: Arc<Mutex<Vec<ReportId>>>,
        /// The number of lines scanned when each row was deleted.
        scanned_at_delete: Arc<Mutex<Vec<usize>>>,
        /// The lines whose scans fail on the database.
        failing: Arc<Mutex<HashSet<WatchedLine>>>,
        /// The number of the next reads of the queue's projects that fail.
        failing_reads: Arc<AtomicUsize>,
        /// The number of the next reads of a project's reports that fail.
        failing_projects: Arc<Mutex<HashMap<ProjectId, usize>>>,
        /// The lines of the reports that no model watches, which a page passes and leaves out.
        unwatched: Arc<Mutex<HashSet<WatchedLine>>>,
        /// The report of each page read.
        pages: Arc<Mutex<Vec<ReportId>>>,
        /// How long the read of a page takes.
        page_takes: Duration,
        /// How long a scan takes, apart from its permit.
        scan_takes: Duration,
    }

    impl Held {
        fn new(permits: usize) -> Self {
            Self {
                scanned: Arc::new(Mutex::new(Vec::new())),
                permits: Arc::new(Semaphore::new(permits)),
                lines: Arc::new(Mutex::new(HashMap::new())),
                rows: Arc::new(Mutex::new(Vec::new())),
                deleted: Arc::new(Mutex::new(Vec::new())),
                scanned_at_delete: Arc::new(Mutex::new(Vec::new())),
                failing: Arc::new(Mutex::new(HashSet::new())),
                failing_reads: Arc::new(AtomicUsize::new(0)),
                failing_projects: Arc::new(Mutex::new(HashMap::new())),
                unwatched: Arc::new(Mutex::new(HashSet::new())),
                pages: Arc::new(Mutex::new(Vec::new())),
                page_takes: Duration::ZERO,
                scan_takes: Duration::ZERO,
            }
        }

        /// Queue the report numbered `number` with these lines, as its request does: a new row
        /// that has waited `waited`, at a time that orders the rows by number, or its row stamped
        /// again.
        fn queue_waited(&self, number: i32, lines: Vec<WatchedLine>, waited: Duration) -> ReportId {
            let report_id = report(number);
            let scope = lines.first().unwrap_or(&line(1)).scope();
            self.lines
                .lock()
                .expect("a record")
                .insert(report_id, lines);
            let mut rows = self.rows.lock().expect("a record");
            if let Some((row, _)) = rows.iter_mut().find(|(row, _)| row.report_id == report_id) {
                row.stamp += 1;
            } else {
                let created = DateTime::try_from(DateTime::TEST.timestamp() + i64::from(number))
                    .expect("a time");
                rows.push((
                    PendingReport {
                        id: PendingReportId::from_raw(number),
                        report_id,
                        stamp: 0,
                        created,
                        scope,
                    },
                    waited,
                ));
            }
            report_id
        }

        fn queue(&self, number: i32, lines: Vec<WatchedLine>) -> ReportId {
            self.queue_waited(number, lines, Duration::ZERO)
        }

        fn scans(&self) -> Vec<WatchedLine> {
            self.scanned.lock().expect("a record").clone()
        }

        fn deleted(&self) -> Vec<ReportId> {
            self.deleted.lock().expect("a record").clone()
        }

        /// The reports with a row in the queue.
        fn queued(&self) -> Vec<ReportId> {
            self.rows
                .lock()
                .expect("a record")
                .iter()
                .map(|(row, _)| row.report_id)
                .collect()
        }
    }

    impl Scans for Held {
        fn projects(
            &mut self,
            _log: &Logger,
        ) -> impl Future<Output = Option<PendingProjects>> + Send {
            if self
                .failing_reads
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |reads| {
                    reads.checked_sub(1)
                })
                .is_ok()
            {
                return std::future::ready(None);
            }
            let mut rows = self.rows.lock().expect("a record").clone();
            rows.sort_by_key(|(row, _)| row.position());
            let mut projects: Vec<(ProjectId, QueuePosition)> = Vec::new();
            for (row, _) in &rows {
                let project_id = row.scope.project_id;
                if let Some((_, newest)) = projects.iter_mut().find(|(id, _)| *id == project_id) {
                    *newest = row.position();
                } else {
                    projects.push((project_id, row.position()));
                }
            }
            std::future::ready(Some(PendingProjects {
                projects,
                reports: rows.len(),
            }))
        }

        fn reports(
            &mut self,
            _log: &Logger,
            project: ProjectId,
            after: Option<QueuePosition>,
            newest: QueuePosition,
        ) -> impl Future<Output = Option<Vec<(PendingReport, Duration)>>> + Send {
            if let Some(reads) = self
                .failing_projects
                .lock()
                .expect("a record")
                .get_mut(&project)
                && *reads > 0
            {
                *reads -= 1;
                return std::future::ready(None);
            }
            let mut reports = self
                .rows
                .lock()
                .expect("a record")
                .iter()
                .filter(|(row, _)| {
                    row.scope.project_id == project
                        && row.position() <= newest
                        && after.is_none_or(|after| row.position() > after)
                })
                .copied()
                .collect::<Vec<_>>();
            reports.sort_by_key(|(row, _)| row.position());
            reports.truncate(usize::try_from(BATCH).expect("a batch"));
            std::future::ready(Some(reports))
        }

        fn lines(
            &mut self,
            _log: &Logger,
            report: PendingReport,
            after: Option<WatchedLine>,
            limit: usize,
        ) -> impl Future<Output = Option<LinesPage>> + Send {
            let lines = self.lines.lock().expect("a record");
            let unwatched = self.unwatched.lock().expect("a record");
            self.pages.lock().expect("a record").push(report.report_id);
            let page = lines.get(&report.report_id).map(|lines| {
                let mut lines = lines
                    .iter()
                    .filter(|line| after.as_ref().is_none_or(|after| *line > after))
                    .cloned()
                    .collect::<Vec<_>>();
                lines.sort();
                let is_last = lines.len() <= limit;
                lines.truncate(limit);
                LinesPage {
                    next: lines.last().filter(|_| !is_last).cloned(),
                    lines: lines
                        .into_iter()
                        .filter(|line| !unwatched.contains(line))
                        .collect(),
                }
            });
            let takes = self.page_takes;
            async move {
                pass_time(takes).await;
                page
            }
        }

        async fn scan(
            &mut self,
            _log: &Logger,
            line: WatchedLine,
            shutdown: &CancellationToken,
        ) -> ScanEnd {
            self.scanned.lock().expect("a record").push(line.clone());
            pass_time(self.scan_takes).await;
            if let Some(permit) = shutdown.run_until_cancelled(self.permits.acquire()).await {
                permit.expect("an open semaphore").forget();
            }
            if self.failing.lock().expect("a record").contains(&line) {
                ScanEnd::Retry
            } else {
                ScanEnd::Done
            }
        }

        fn scanned(
            &mut self,
            _log: &Logger,
            report: PendingReport,
            shutdown: &CancellationToken,
        ) -> impl Future<Output = ()> + Send {
            if !shutdown.is_cancelled() {
                let mut rows = self.rows.lock().expect("a record");
                let before = rows.len();
                rows.retain(|(row, _)| *row != report);
                if rows.len() < before {
                    self.deleted
                        .lock()
                        .expect("a record")
                        .push(report.report_id);
                    self.scanned_at_delete
                        .lock()
                        .expect("a record")
                        .push(self.scans().len());
                }
            }
            std::future::ready(())
        }
    }

    /// Wait `time`, or not at all for none, so a queue that takes no time needs no clock.
    async fn pass_time(time: Duration) {
        if !time.is_zero() {
            tokio::time::sleep(time).await;
        }
    }

    /// Let the loop run until it waits again.
    async fn settle() {
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
    }

    // Kills a batch that scans a line once for each report that queued it, a wake that starts no
    // pass, and a line never scanned again after a later report queues it.
    #[tokio::test(start_paused = true)]
    async fn a_line_queued_by_several_reports_of_a_batch_is_scanned_once() {
        let held = Held::new(usize::MAX >> 4);
        let first = held.queue(1, vec![line(1), line(2)]);
        let second = held.queue(2, vec![line(1), line(3)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        assert_eq!(held.scans(), [line(1), line(2), line(3)]);
        assert_eq!(held.deleted(), [first, second]);

        let third = held.queue(3, vec![line(1)]);
        changepoints.wake();
        settle().await;
        assert_eq!(held.scans(), [line(1), line(2), line(3), line(1)]);
        assert_eq!(held.deleted(), [first, second, third]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a pass that ends after its first batch, so a report queued during the batch waits for
    // the next wake, and a batch that holds more reports than its limit.
    #[tokio::test(start_paused = true)]
    async fn a_pass_reads_the_queue_a_batch_at_a_time_to_its_end() {
        let held = Held::new(0);
        let count = i32::try_from(BATCH).expect("a batch");
        for number in 1..=count.saturating_add(1) {
            held.queue(number, vec![line(1)]);
        }
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        assert_eq!(held.scans(), [line(1)]);
        // A report queued during the batch, with no wake, is read in the same pass.
        let during = held.queue(count.saturating_add(2), vec![line(2)]);
        held.permits.add_permits(3);
        settle().await;
        assert_eq!(
            held.scans(),
            [line(1), line(1), line(2)],
            "the report past the first batch scans line 1 again"
        );
        assert_eq!(
            held.deleted().len(),
            usize::try_from(count).expect("a count") + 2
        );
        assert_eq!(held.deleted().last(), Some(&during));
        assert_eq!(held.queued(), []);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a report cut at its first page, a page that starts again at its first line, which scans
    // a line twice or never ends, a row deleted at the end of a page before its report's last, and
    // a line of 2 long reports scanned once for each.
    #[tokio::test(start_paused = true)]
    async fn a_report_longer_than_a_page_keeps_its_row_until_its_last_line_is_scanned() {
        let count = i32::try_from(TURN_LINES).expect("a turn");
        let lines = |range: RangeInclusive<i32>| range.map(line).collect::<Vec<_>>();
        let held = Held::new(TURN_LINES);
        let long = held.queue(1, lines(1..=2 * count + 1));
        let shorter = held.queue(2, lines(2..=count + 1));
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        assert_eq!(held.scans(), lines(1..=count + 1));
        assert_eq!(held.deleted(), []);
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.deleted(), [shorter]);
        held.permits.add_permits(TURN_LINES - 1);
        settle().await;
        assert_eq!(held.scans(), lines(1..=2 * count + 1));
        assert_eq!(held.deleted(), [shorter], "the last line is in its scan");
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.deleted(), [shorter, long]);
        assert_eq!(held.scans(), lines(1..=2 * count + 1));

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    #[hegel::composite]
    fn queued_lines(tc: &TestCase) -> Vec<WatchedLine> {
        let head = tc.draw_named("head", gs::integers::<i32>().min_value(1).max_value(2));
        let lines = tc.draw_named(
            "lines",
            gs::vecs(gs::integers::<i32>().min_value(1).max_value(8)).max_size(8),
        );
        lines
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|number| on_head(head, number))
            .collect()
    }

    // Kills a page past its limit, a walk that scans a line twice, out of order, or never, that
    // mixes the lines of 2 heads, that passes the lines of a report whose page ends before those of
    // another, or that never ends, and a row deleted before its report's last line, later than it,
    // or never.
    //
    // The first report's page ends at a line that no model watches, before the lines of the second.
    #[hegel::test]
    #[hegel::explicit_test_case(reports = vec![vec![line(1), line(2), line(3)], vec![line(4), line(5), line(6)]], unwatched_of = vec![vec![line(1), line(2)]], limit = 2_usize, is_late = false)]
    fn property_a_walk_scans_each_line_once_and_deletes_each_row_at_its_last_line(tc: TestCase) {
        let reports = tc.draw(gs::vecs(queued_lines()).min_size(1).max_size(6));
        let unwatched_of = tc.draw(gs::vecs(queued_lines()).max_size(2));
        let unwatched = unwatched_of.concat();
        let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(9));
        let is_late = tc.draw(gs::booleans());
        let mut held = Held::new(usize::MAX >> 4);
        held.unwatched
            .lock()
            .expect("a record")
            .extend(unwatched.clone());
        for (number, lines) in (1..).zip(&reports) {
            held.queue(number, lines.clone());
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        runtime.block_on(async {
            let (log, shutdown) = (log(), CancellationToken::new());
            // Each page with no time for its scans scans 1 line.
            let time = if is_late { Duration::ZERO } else { TURN * 64 };
            let mut walk = Walk::new(held.rows.lock().expect("a record").clone());
            while !walk.reports.is_empty() {
                let before = held.scans().len();
                let scanned = walk
                    .scan_page(&mut held, limit, time, &shutdown, &log, &backlog().0)
                    .await
                    .expect("no shutdown");
                assert_eq!(held.scans().len() - before, scanned);
                assert!(scanned <= limit, "a page past its limit");
            }
        });

        let scans = held.scans();
        let lines = reports
            .iter()
            .flatten()
            .filter(|line| !unwatched.contains(line))
            .cloned()
            .collect::<BTreeSet<_>>();
        assert_eq!(scans, lines.into_iter().collect::<Vec<_>>());
        assert_eq!(held.queued(), []);
        let deleted = held.deleted();
        let at = held.scanned_at_delete.lock().expect("a record").clone();
        for (number, lines) in (1..).zip(&reports) {
            let index = deleted
                .iter()
                .position(|deleted| *deleted == report(number))
                .expect("a deleted row");
            let through = lines
                .iter()
                .filter_map(|line| scans.iter().position(|scanned| scanned == line))
                .max()
                .map_or(0, |last| last + 1);
            assert!(at[index] >= through, "a row deleted before its last line");
            if lines.last().is_some_and(|line| !unwatched.contains(line)) {
                assert_eq!(at[index], through);
            }
        }
    }

    // Kills a row deleted before every line of its report is scanned, or never deleted: one
    // deleted at its first line's scan, or once its last line is taken rather than scanned.
    #[tokio::test(start_paused = true)]
    async fn a_reports_row_goes_once_every_line_of_it_is_scanned() {
        let held = Held::new(0);
        let first = held.queue(1, vec![line(1), line(2)]);
        let second = held.queue(2, vec![line(2), line(3)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        assert_eq!(held.scans(), [line(1)]);
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.scans(), [line(1), line(2)]);
        assert_eq!(held.deleted(), [], "line 2 is in its scan");
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.deleted(), [first]);
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.deleted(), [first, second]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a row of a report whose lines no model watches now that is kept forever, and a report
    // that is gone, or that cannot be read, whose row is deleted.
    #[tokio::test(start_paused = true)]
    async fn a_report_with_no_watched_line_loses_its_row_and_a_missing_one_is_skipped() {
        let held = Held::new(usize::MAX >> 4);
        let missing = held.queue(1, Vec::new());
        held.lines.lock().expect("a record").remove(&missing);
        let unwatched = held.queue(2, Vec::new());
        let watched = held.queue(3, vec![line(3)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        assert_eq!(held.scans(), [line(3)]);
        assert_eq!(held.deleted(), [unwatched, watched]);
        assert_eq!(held.queued(), [missing]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a start that never scans the queue, that scans it newest first, and a lag that leaves
    // out how long a report waited before the task read it.
    #[tokio::test(start_paused = true)]
    async fn the_queue_is_scanned_at_the_start_oldest_first_with_the_time_each_waited() {
        let held = Held::new(0);
        let newer = held.queue_waited(2, vec![line(2)], Duration::from_secs(30));
        let older = held.queue_waited(1, vec![line(1)], Duration::from_secs(60));
        let newest = held.queue(3, vec![line(3)]);
        let shutdown = CancellationToken::new();
        let (backlog, lags) = backlog();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog);

        settle().await;
        tokio::time::advance(Duration::from_secs(5)).await;
        held.permits.add_permits(3);
        settle().await;
        assert_eq!(held.scans(), [line(1), line(2), line(3)]);
        assert_eq!(held.deleted(), [older, newer, newest]);
        assert_eq!(
            *lags.lock().expect("a record"),
            [
                Duration::from_secs(65),
                Duration::from_secs(35),
                Duration::from_secs(5)
            ]
        );

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a delete that takes a row its report wrote again during the scan, as a later iteration
    // of the report does, and a wake during a pass that is lost, so the row waits for the next
    // start.
    #[tokio::test(start_paused = true)]
    async fn a_report_queued_again_during_its_scan_keeps_its_row_for_the_next_pass() {
        let held = Held::new(0);
        let first = held.queue(1, vec![line(1)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        held.queue(1, vec![line(1)]);
        changepoints.wake();
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.scans(), [line(1), line(1)]);
        assert_eq!(held.deleted(), []);
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.deleted(), [first]);
        assert_eq!(held.queued(), []);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a scan that fails on the database and deletes the rows of its reports or records a lag,
    // a pass that reads a row it kept again at once, which spins on a database that stays busy,
    // and a row kept that a later pass never scans.
    #[tokio::test(start_paused = true)]
    async fn a_line_that_fails_on_the_database_keeps_its_reports_rows_for_the_next_pass() {
        let held = Held::new(usize::MAX >> 4);
        held.failing.lock().expect("a record").insert(line(2));
        let first = held.queue(1, vec![line(1), line(2)]);
        let second = held.queue(2, vec![line(1)]);
        let shutdown = CancellationToken::new();
        let (backlog, lags) = backlog();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog);

        settle().await;
        assert_eq!(held.scans(), [line(1), line(2)]);
        assert_eq!(held.deleted(), [second]);
        assert_eq!(held.queued(), [first]);
        assert_eq!(lags.lock().expect("a record").len(), 1, "line 2 has no lag");

        held.failing.lock().expect("a record").clear();
        changepoints.wake();
        settle().await;
        assert_eq!(held.scans(), [line(1), line(2), line(1), line(2)]);
        assert_eq!(held.deleted(), [second, first]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a pass that reads the queue again at once after a read that fails, which spins on a
    // database that stays busy, and a failed read whose reports wait past the next wake.
    #[tokio::test(start_paused = true)]
    async fn a_failed_read_of_the_queue_ends_the_pass_until_the_next_wake() {
        let held = Held::new(usize::MAX >> 4);
        held.failing_reads.store(1, Ordering::SeqCst);
        let first = held.queue(1, vec![line(1)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(held.scans(), []);
        assert_eq!(held.queued(), [first]);

        changepoints.wake();
        settle().await;
        assert_eq!(held.scans(), [line(1)]);
        assert_eq!(held.deleted(), [first]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a pending count that is not the number of reports in the queue at each read of it: one
    // that counts lines, the reports of the batch, or reports a read does not see yet, or that is
    // not kept at each read.
    #[tokio::test(start_paused = true)]
    async fn the_pending_count_is_the_number_of_reports_in_the_queue_at_each_read() {
        let held = Held::new(0);
        let count = i32::try_from(BATCH).expect("a batch");
        held.queue(1, vec![line(1), line(2)]);
        for number in 2..=count.saturating_add(1) {
            held.queue(number, vec![line(1)]);
        }
        let shutdown = CancellationToken::new();
        let (backlog, _lags) = backlog();
        let pending = Arc::clone(&backlog.pending);
        let pending = || pending.load(Ordering::Relaxed);
        assert_eq!(pending(), 0);
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog);

        settle().await;
        assert_eq!(held.scans(), [line(1)]);
        assert_eq!(pending(), usize::try_from(count).expect("a count") + 1);
        held.queue(count.saturating_add(2), vec![line(3)]);
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.scans(), [line(1), line(2)]);
        assert_eq!(
            pending(),
            usize::try_from(count).expect("a count") + 1,
            "a report queued during the batch waits for the next read"
        );
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.scans(), [line(1), line(2), line(1)]);
        assert_eq!(pending(), 2, "the next batch's read");
        held.permits.add_permits(2);
        settle().await;
        assert_eq!(held.queued(), []);
        assert_eq!(pending(), 0);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a project that scans every line of a report before another project scans any, a turn past
    // its share of lines, a place that a turn loses, which starts the report again, and a turn that
    // starts with the next batch of a project in place of the next project.
    #[tokio::test(start_paused = true)]
    async fn a_project_scans_a_share_of_its_lines_and_then_the_next_project_takes_its_turn() {
        let share = i32::try_from(TURN_LINES).expect("a turn");
        let of = |project: i32, range: RangeInclusive<i32>| {
            range
                .map(|number| of_project(project, number))
                .collect::<Vec<_>>()
        };
        let held = Held::new(usize::MAX >> 4);
        let large = held.queue(1, of(1, 1..=2 * share + 1));
        let next = held.queue(2, of(1, 1..=1));
        let small = held.queue(3, of(2, 1..=2));
        let other = held.queue(4, of(3, 1..=1));
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        assert_eq!(
            held.scans(),
            [
                of(1, 1..=share),
                of(2, 1..=2),
                of(3, 1..=1),
                of(1, share + 1..=2 * share + 1),
            ]
            .concat()
        );
        assert_eq!(held.deleted(), [next, small, other, large]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a turn measured by its lines alone, so a few slow lines of a project hold up every
    // other, one that ends before its first scan, which never gets past it, and one that scans a
    // line again after its end.
    #[tokio::test(start_paused = true)]
    async fn a_turn_ends_at_the_first_scan_that_ends_after_its_time() {
        let held = Held::new(0);
        held.queue(
            1,
            vec![of_project(1, 1), of_project(1, 2), of_project(1, 3)],
        );
        held.queue(2, vec![of_project(2, 1)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        // The first scan ends within the turn, and the second at its end.
        for wait in [TURN / 2, TURN / 2, TURN, TURN] {
            tokio::time::advance(wait).await;
            held.permits.add_permits(1);
            settle().await;
        }
        assert_eq!(
            held.scans(),
            [
                of_project(1, 1),
                of_project(1, 2),
                of_project(2, 1),
                of_project(1, 3)
            ]
        );
        assert_eq!(held.queued(), []);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a page whose read uses up the time of its scans, so a turn scans 1 line of it and the
    // next reads the rest of it again.
    #[tokio::test(start_paused = true)]
    async fn a_page_that_is_slow_to_read_still_has_a_turn_of_time_for_its_scans() {
        let mut held = Held::new(usize::MAX >> 4);
        held.page_takes = TURN;
        held.scan_takes = TURN / 4;
        let of = |range: RangeInclusive<i32>| range.map(|number| of_project(1, number));
        let slow = held.queue(1, of(1..=8).collect());
        let other = held.queue(2, vec![of_project(2, 1)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        while !held.queued().is_empty() {
            tokio::time::sleep(TURN).await;
        }
        assert_eq!(
            held.scans(),
            of(1..=4)
                .chain([of_project(2, 1)])
                .chain(of(5..=8))
                .collect::<Vec<_>>()
        );
        assert_eq!(*held.pages.lock().expect("a record"), [slow, other, slow]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a turn that goes on for as long as its pages have no line to scan, which holds up every
    // other project for the reads of a whole report.
    #[tokio::test(start_paused = true)]
    async fn a_turn_starts_no_page_after_its_time() {
        let mut held = Held::new(usize::MAX >> 4);
        held.page_takes = TURN / 2;
        let lines = (1..=4 * i32::try_from(TURN_LINES).expect("a turn") + 1)
            .map(|number| of_project(1, number))
            .collect::<Vec<_>>();
        held.unwatched
            .lock()
            .expect("a record")
            .extend(lines.clone());
        let unwatched = held.queue(1, lines);
        let other = held.queue(2, vec![of_project(2, 1)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        while !held.queued().is_empty() {
            tokio::time::sleep(TURN).await;
        }
        assert_eq!(held.scans(), [of_project(2, 1)]);
        assert_eq!(
            *held.pages.lock().expect("a record"),
            [unwatched, unwatched, other, unwatched, unwatched, unwatched]
        );

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a wake that is not used up, after which a line that stays busy on the database is
    // scanned again and again with no wait.
    #[tokio::test(start_paused = true)]
    async fn a_row_that_keeps_failing_is_scanned_once_more_for_each_wake() {
        let held = Held::new(8);
        held.failing.lock().expect("a record").insert(line(1));
        let failing = held.queue(1, vec![line(1)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        assert_eq!(held.scans(), [line(1)]);
        for scans in 2..=3 {
            changepoints.wake();
            settle().await;
            assert_eq!(held.scans(), vec![line(1); scans]);
        }
        assert_eq!(held.queued(), [failing]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a row that its report wrote again, or whose line failed on the database, that waits for
    // the end of another project's lines after a wake, and one read again before the wake.
    #[tokio::test(start_paused = true)]
    async fn a_row_that_stays_is_read_again_after_a_wake_while_another_project_has_lines_left() {
        let share = i32::try_from(TURN_LINES).expect("a turn");
        let held = Held::new(0);
        held.failing
            .lock()
            .expect("a record")
            .insert(of_project(3, 1));
        held.queue(
            1,
            (1..=5 * share)
                .map(|number| of_project(1, number))
                .collect(),
        );
        held.queue(2, vec![of_project(2, 1)]);
        held.queue(3, vec![of_project(3, 1)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);
        let others = |held: &Held| {
            held.scans()
                .into_iter()
                .filter(|line| line.line.project_id != ProjectId::from_raw(1))
                .collect::<Vec<_>>()
        };

        held.permits.add_permits(TURN_LINES);
        settle().await;
        assert_eq!(others(&held), [of_project(2, 1)]);
        // The report writes its row again during its scan, and its wake is still to come.
        held.queue(2, vec![of_project(2, 1)]);
        held.permits.add_permits(2 + TURN_LINES);
        settle().await;
        assert_eq!(others(&held), [of_project(2, 1), of_project(3, 1)]);
        // The first project ends its turn, and takes the first turn of the next round.
        changepoints.wake();
        held.permits.add_permits(2 * TURN_LINES + 2);
        settle().await;
        assert_eq!(
            others(&held),
            [
                of_project(2, 1),
                of_project(3, 1),
                of_project(2, 1),
                of_project(3, 1)
            ],
            "the first project still has a turn of lines left"
        );
        assert_eq!(held.queued(), [report(1), report(3)]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a wake that takes a project back to its oldest report before its newest, so with a wake
    // in each round, the rows that stay hold up the reports after them.
    #[tokio::test(start_paused = true)]
    async fn a_batch_that_stays_does_not_hold_up_the_next_batch_at_each_wake() {
        let held = Held::new(0);
        held.failing.lock().expect("a record").insert(line(1));
        let count = i32::try_from(BATCH).expect("a batch");
        for number in 1..=count {
            held.queue(number, vec![line(1)]);
        }
        let next = held.queue(count + 1, vec![line(2)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        for _ in 0..3 {
            settle().await;
            changepoints.wake();
            held.permits.add_permits(1);
        }
        settle().await;
        assert_eq!(held.scans(), [line(1), line(2), line(1), line(1)]);
        assert_eq!(held.deleted(), [next]);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a failed read of the reports of a project that ends the turns of the others, that is
    // tried again with no wake, which spins on a database that stays busy, or that loses the
    // reports.
    #[tokio::test(start_paused = true)]
    async fn a_failed_read_of_a_projects_reports_leaves_them_to_the_next_wake() {
        let held = Held::new(0);
        let count = i32::try_from(BATCH).expect("a batch");
        for number in 1..=count {
            held.queue(number, vec![of_project(1, 1)]);
        }
        let failed = held.queue(count + 1, vec![of_project(1, 2)]);
        let read = held.queue(count + 2, vec![of_project(2, 1)]);
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog().0);

        settle().await;
        // The read of the second batch of project 1 fails.
        let project = ProjectId::from_raw(1);
        held.failing_projects
            .lock()
            .expect("a record")
            .insert(project, 8);
        held.permits.add_permits(3);
        settle().await;
        assert_eq!(held.scans(), [of_project(1, 1), of_project(2, 1)]);
        assert_eq!(held.deleted().last(), Some(&read));
        assert_eq!(held.queued(), [failed]);
        assert_eq!(
            held.failing_projects
                .lock()
                .expect("a record")
                .remove(&project),
            Some(7),
            "1 read failed"
        );

        changepoints.wake();
        settle().await;
        assert_eq!(
            held.scans(),
            [of_project(1, 1), of_project(2, 1), of_project(1, 2)]
        );
        assert_eq!(held.queued(), []);

        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a lag measured from the newest report that queued a line, from when the task read the
    // report rather than its hand-over, or to the start of the scan.
    #[tokio::test(start_paused = true)]
    async fn a_coalesced_line_reports_its_lag_from_its_oldest_hand_over_to_the_end_of_its_scan() {
        let held = Held::new(0);
        held.queue(1, vec![line(1)]);
        held.queue_waited(2, vec![line(2)], Duration::from_secs(16));
        held.queue_waited(3, vec![line(2)], Duration::from_secs(11));
        let shutdown = CancellationToken::new();
        let (backlog, lags) = backlog();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog);

        settle().await;
        tokio::time::advance(Duration::from_secs(4)).await;
        held.permits.add_permits(1);
        settle().await;
        assert_eq!(held.scans(), [line(1), line(2)]);
        tokio::time::advance(Duration::from_secs(2)).await;
        held.permits.add_permits(1);
        settle().await;

        assert_eq!(
            *lags.lock().expect("a record"),
            [Duration::from_secs(4), Duration::from_secs(22)]
        );
        shutdown.cancel();
        changepoints.drain(&log()).await;
    }

    // Kills a task that goes on to the next line after shutdown, which would hold up the server's
    // shutdown, a scan cut short by shutdown that records a lag or deletes its report's row, and a
    // wake that fails after the task stops.
    #[tokio::test(start_paused = true)]
    async fn shutdown_drains_the_task() {
        let held = Held::new(0);
        held.queue(1, vec![line(1), line(2)]);
        held.queue(2, vec![line(1)]);
        let shutdown = CancellationToken::new();
        let (backlog, lags) = backlog();
        let changepoints = Changepoints::start(log(), held.clone(), shutdown.clone(), backlog);
        settle().await;
        assert_eq!(held.scans(), [line(1)]);

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(1), changepoints.drain(&log()))
            .await
            .expect("The drain waited out the scan");
        assert_eq!(held.scans(), [line(1)]);
        assert_eq!(*lags.lock().expect("a record"), Vec::<Duration>::new());
        assert_eq!(held.deleted(), []);
        changepoints.wake();
        changepoints.drain(&log()).await;
    }

    /// A line with a step on a database file, so a scanner's own read pool sees it, and its newest
    /// report queued.
    struct Stepped {
        /// Holds the database, so removing it removes the WAL files too, whatever closes last.
        _dir: tempfile::TempDir,
        path: String,
        connection: Arc<tokio::sync::Mutex<DbConnection>>,
        watched: WatchedLine,
        /// The newest report on the line.
        report: ReportId,
    }

    impl Stepped {
        /// A step from 100 to 110 at version 20 of 30, under a model that guards both sides, so a
        /// scan runs 2 passes and finds a candidate.
        fn new() -> Self {
            let (dir, path, conn) = database();
            let mut line = Line::on(conn, log());
            line.set_model(Some(0.05), Some(0.05), None);
            line.level(100.0, 20);
            line.level(110.0, 10);
            let watched = line.watched();
            let report = line.last_report();
            let stepped = Self {
                _dir: dir,
                connection: Arc::new(tokio::sync::Mutex::new(line.into_conn())),
                path,
                watched,
                report,
            };
            stepped.queue();
            stepped
        }

        /// Queue the newest report as its request does.
        fn queue(&self) {
            PendingReport::insert(&mut connect(&self.path), self.report, DateTime::TEST).unwrap();
        }

        fn queued(&self) -> usize {
            PendingReport::projects(&mut connect(&self.path))
                .unwrap()
                .reports
        }

        fn scanner(&self, read_line: ReadLine) -> Scanner {
            scanner(&self.path, Arc::clone(&self.connection), read_line)
        }

        /// The statuses of the line's changepoints.
        fn statuses(&self) -> Vec<ChangepointState> {
            let mut conn = DbConnection::establish(&self.path).unwrap();
            QueryChangepoint::on_line(&mut conn, &self.watched.line)
                .unwrap()
                .into_iter()
                .map(|changepoint| changepoint.status)
                .collect()
        }
    }

    /// A migrated database file in a directory of its own, and a connection to it.
    fn database() -> (tempfile::TempDir, String, DbConnection) {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir
            .path()
            .join("changepoints.db")
            .to_str()
            .unwrap()
            .to_owned();
        test_db::copy_template_to(&path).unwrap();
        let mut conn = connect(&path);
        conn.batch_execute("PRAGMA journal_mode = WAL").unwrap();
        run_migrations(&mut conn).unwrap();
        (dir, path, conn)
    }

    fn connect(path: &str) -> DbConnection {
        let mut conn = DbConnection::establish(path).unwrap();
        conn.batch_execute(
            "PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA synchronous = OFF",
        )
        .unwrap();
        conn
    }

    /// A scanner on the database file with its own read pool, writing with `connection` at a fixed
    /// time.
    fn scanner(
        path: &str,
        connection: Arc<tokio::sync::Mutex<DbConnection>>,
        read_line: ReadLine,
    ) -> Scanner {
        Scanner {
            connection,
            reader: Pool::builder()
                .max_size(1)
                .build(ConnectionManager::<DbConnection>::new(path))
                .unwrap(),
            clock: Clock::Custom(Arc::new(|| DateTime::TEST)),
            batch_metrics: BATCH_METRICS,
            read_lines: Arc::new(PendingReport::lines),
            read_line,
        }
    }

    // Kills a scan that reads and analyses its line on the task's own thread, which holds up every
    // other task of the runtime for as long as a long line takes.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_slow_scan_leaves_the_runtime_to_its_other_tasks() {
        let stepped = Stepped::new();
        let ticks = Arc::new(AtomicUsize::new(0));
        let timer = tokio::spawn({
            let ticks = Arc::clone(&ticks);
            async move {
                let mut interval = tokio::time::interval(Duration::from_millis(5));
                loop {
                    interval.tick().await;
                    ticks.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        let (ticked, mut ticked_during) = mpsc::channel(1);
        // The read is slow until the timer ticks 3 times, or for 5 s if the read holds the runtime's
        // only thread, where no task can move the clock.
        let read_line: ReadLine = Arc::new(move |log, conn, line, stopped| {
            let start = ticks.load(Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(5);
            while ticks.load(Ordering::SeqCst) < start.saturating_add(3)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            let during = ticks.load(Ordering::SeqCst).saturating_sub(start);
            ticked.try_send(during).unwrap();
            Scan::read(log, conn, line, stopped)
        });
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(
            log(),
            stepped.scanner(read_line),
            shutdown.clone(),
            backlog().0,
        );

        // A blocking task holds the paused clock, so the test moves it for the timer.
        let during = loop {
            match ticked_during.try_recv() {
                Ok(during) => break during,
                Err(TryRecvError::Empty) => tokio::time::advance(Duration::from_millis(5)).await,
                Err(TryRecvError::Disconnected) => panic!("the scan ended before its read"),
            }
        };
        shutdown.cancel();
        changepoints.drain(&log()).await;
        timer.abort();
        assert!(timer.await.unwrap_err().is_cancelled(), "the timer stopped");
        assert!(
            during >= 3,
            "the timer ticked {during} times during the scan"
        );
    }

    // Kills a shutdown that waits out the whole scan, or that cuts the task while its blocking read
    // goes on alone.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn shutdown_during_a_scan_ends_it_at_its_next_step_with_nothing_written() {
        let stepped = Stepped::new();
        let shutdown = CancellationToken::new();
        let checks = Arc::new(AtomicUsize::new(0));
        let (started, mut read_started) = mpsc::channel(1);
        // The read starts, waits for shutdown, then reads the line and counts each check of the
        // shutdown token.
        let read_line: ReadLine = Arc::new({
            let shutdown = shutdown.clone();
            let checks = Arc::clone(&checks);
            move |log, conn, line, stopped| {
                started.try_send(()).unwrap();
                while !shutdown.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Scan::read(log, conn, line, &|| {
                    checks.fetch_add(1, Ordering::SeqCst);
                    stopped()
                })
            }
        });
        let changepoints = Changepoints::start(
            log(),
            stepped.scanner(read_line),
            shutdown.clone(),
            backlog().0,
        );

        read_started.recv().await.unwrap();
        shutdown.cancel();
        // The paused clock holds while the scan runs, so this bound counts only an idle drain.
        tokio::time::timeout(Duration::from_secs(5), changepoints.drain(&log()))
            .await
            .expect("The drain waited on an idle task");
        // The scan stopped at its first check, before its first pass.
        assert_eq!(checks.load(Ordering::SeqCst), 1);
        assert_eq!(stepped.statuses(), []);
        assert_eq!(stepped.queued(), 1);
    }

    // Kills a task that waits out a busy read pool after shutdown, which holds up the server's
    // shutdown for as long as the pool stays busy.
    #[tokio::test(start_paused = true)]
    async fn shutdown_ends_a_task_that_waits_for_a_read_connection() {
        let stepped = Stepped::new();
        let scanner = stepped.scanner(Arc::new(Scan::read));
        // The pool's only connection stays busy until the drain is done.
        let busy = scanner.reader.get().unwrap();
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), scanner, shutdown.clone(), backlog().0);

        settle().await;
        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(1), changepoints.drain(&log()))
            .await
            .expect("The drain waited for a read connection");
        drop(busy);
    }

    // Kills a scan that writes what it found after a shutdown that came during its last step.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn shutdown_after_the_analysis_writes_nothing() {
        let stepped = Stepped::new();
        let shutdown = CancellationToken::new();
        let (read, mut scan_read) = mpsc::channel(1);
        let read_line: ReadLine = Arc::new({
            let shutdown = shutdown.clone();
            move |log, conn, line, stopped| {
                let scan = Scan::read(log, conn, line, stopped);
                shutdown.cancel();
                read.try_send(scan.as_ref().is_ok_and(Option::is_some))
                    .unwrap();
                scan
            }
        });
        let changepoints = Changepoints::start(
            log(),
            stepped.scanner(read_line),
            shutdown.clone(),
            backlog().0,
        );

        assert!(scan_read.recv().await.unwrap(), "the scan found the step");
        changepoints.drain(&log()).await;
        assert_eq!(stepped.statuses(), []);
        assert_eq!(stepped.queued(), 1);
    }

    // Kills a panic in a scan that ends the task, so no later report is scanned, one that is not
    // logged, and one that keeps its report's row, so every pass panics again.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_scan_that_panics_is_logged_and_done_with_and_the_next_report_is_scanned() {
        let stepped = Stepped::new();
        let panicked = Arc::new(AtomicBool::new(false));
        let (read, mut scan_read) = mpsc::channel(1);
        let read_line: ReadLine = Arc::new({
            let panicked = Arc::clone(&panicked);
            move |log, conn, line, stopped| {
                assert!(panicked.swap(true, Ordering::SeqCst), "a scan that panics");
                let scan = Scan::read(log, conn, line, stopped);
                read.try_send(scan.as_ref().is_ok_and(Option::is_some))
                    .unwrap();
                scan
            }
        });
        let capture = Capture::default();
        let logger = Logger::root(capture.clone().fuse(), slog::o!());
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(
            logger,
            stepped.scanner(read_line),
            shutdown.clone(),
            backlog().0,
        );

        // The panic drops its read connection as broken, and the next read waits for the pool to
        // open another on a thread that does not hold the paused clock, so these waits have no
        // deadline. Once the read is done, the write follows with no idle time.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while stepped.queued() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(panicked.load(Ordering::SeqCst), "the scan panicked");
        assert_eq!(stepped.queued(), 0, "the panic is done with its row");
        assert_eq!(stepped.statuses(), []);
        stepped.queue();
        changepoints.wake();
        assert_eq!(
            scan_read.recv().await,
            Some(true),
            "the next report was scanned"
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while stepped.statuses().is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        shutdown.cancel();
        changepoints.drain(&log()).await;
        assert_eq!(stepped.statuses(), [ChangepointState::Candidate]);
        let lines = capture.lines();
        assert!(
            lines.iter().any(
                |line| line.starts_with("Failed to scan a line for changepoints")
                    && line.contains("a scan that panics")
            ),
            "{lines:?}"
        );
    }

    /// Lines of one threshold with a step from 100 to 110 at version 20, written by the same
    /// reports, each report queued as its request queues it.
    struct Batch {
        _dir: tempfile::TempDir,
        path: String,
        line: Line,
        connection: Arc<tokio::sync::Mutex<DbConnection>>,
    }

    /// What the task leaves in the database: each changepoint with its line, version, status, the
    /// changepoint it supersedes, its measures, and its times; each scan; and each queued report.
    type State = (
        Vec<(
            ChangepointId,
            BenchmarkId,
            i32,
            ChangepointState,
            Option<ChangepointId>,
            u64,
            DateTime,
        )>,
        Vec<(i32, ChangepointId, u64, i64, DateTime)>,
        Vec<PendingReport>,
    );

    impl Batch {
        /// 3 lines, each with a candidate found by the scans of 2 reports, and a third report queued
        /// and not yet scanned.
        async fn new() -> Self {
            Self::with_lines(3).await
        }

        async fn with_lines(lines: usize) -> Self {
            let mut batch = Self::unscanned(lines);
            for _ in 0..2 {
                batch.drain(batch.scanner()).await;
                batch.line.level(110.0, 1);
                batch.queue();
            }
            batch
        }

        /// The lines before their first scan, with 1 report queued.
        fn unscanned(lines: usize) -> Self {
            let (dir, path, conn) = database();
            let mut line = Line::on(conn, log());
            for _ in 1..lines {
                line.add_line();
            }
            line.level(100.0, 20);
            line.level(110.0, 5);
            let batch = Self {
                _dir: dir,
                connection: Arc::new(tokio::sync::Mutex::new(connect(&path))),
                path,
                line,
            };
            batch.queue();
            batch
        }

        fn scanner(&self) -> Scanner {
            scanner(
                &self.path,
                Arc::clone(&self.connection),
                Arc::new(Scan::read),
            )
        }

        fn scanner_with(&self, read_line: ReadLine) -> Scanner {
            scanner(&self.path, Arc::clone(&self.connection), read_line)
        }

        /// Queue the newest report as its request does.
        fn queue(&self) {
            PendingReport::insert(
                &mut connect(&self.path),
                self.line.last_report(),
                DateTime::TEST,
            )
            .unwrap();
        }

        /// Run a task until it has scanned every report queued, then stop it.
        async fn drain<S: Scans + Send + 'static>(&self, scans: S) {
            let shutdown = CancellationToken::new();
            let changepoints = Changepoints::start(log(), scans, shutdown.clone(), backlog().0);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            let mut conn = connect(&self.path);
            while !PendingReport::queued(&mut conn).is_empty()
                && tokio::time::Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            shutdown.cancel();
            changepoints.drain(&log()).await;
        }

        /// Run a task that stops itself once it has scanned `scans` lines.
        async fn stop_after(&self, scans: usize) {
            let shutdown = CancellationToken::new();
            let stopping = Stopping {
                scanner: self.scanner(),
                scans,
                shutdown: shutdown.clone(),
            };
            let changepoints = Changepoints::start(log(), stopping, shutdown, backlog().0);
            tokio::time::timeout(Duration::from_secs(30), changepoints.drain(&log()))
                .await
                .expect("The task scanned too few lines to stop");
        }

        /// Start a task, and return it with a signal of the end of each of its passes over the
        /// queue.
        fn passes<S: Scans + Send + 'static>(
            scans: S,
        ) -> (Changepoints, CancellationToken, Arc<Notify>) {
            let shutdown = CancellationToken::new();
            let ended = Arc::new(Notify::new());
            let passing = Passing {
                scans,
                read: false,
                ended: Arc::clone(&ended),
            };
            let changepoints = Changepoints::start(log(), passing, shutdown.clone(), backlog().0);
            (changepoints, shutdown, ended)
        }

        fn state(&self) -> State {
            let mut conn = connect(&self.path);
            let changepoints = schema::changepoint::table
                .inner_join(schema::version::table)
                .order(schema::changepoint::id)
                .select((
                    schema::changepoint::id,
                    schema::changepoint::benchmark_id,
                    schema::version::number,
                    schema::changepoint::status,
                    schema::changepoint::supersedes_id,
                    schema::changepoint::mean_after,
                    schema::changepoint::modified,
                ))
                .load::<(
                    ChangepointId,
                    BenchmarkId,
                    i32,
                    ChangepointState,
                    Option<ChangepointId>,
                    f64,
                    DateTime,
                )>(&mut conn)
                .unwrap()
                .into_iter()
                .map(
                    |(id, benchmark, number, status, supersedes, mean_after, modified)| {
                        (
                            id,
                            benchmark,
                            number,
                            status,
                            supersedes,
                            mean_after.to_bits(),
                            modified,
                        )
                    },
                )
                .collect();
            let scans = schema::changepoint_scan::table
                .order(schema::changepoint_scan::id)
                .select((
                    schema::changepoint_scan::id,
                    schema::changepoint_scan::changepoint_id,
                    schema::changepoint_scan::mean_after,
                    schema::changepoint_scan::points_hash,
                    schema::changepoint_scan::created,
                ))
                .load::<(i32, ChangepointId, f64, i64, DateTime)>(&mut conn)
                .unwrap()
                .into_iter()
                .map(|(id, changepoint, mean_after, points_hash, created)| {
                    (id, changepoint, mean_after.to_bits(), points_hash, created)
                })
                .collect();
            let queued = PendingReport::queued(&mut conn);
            (changepoints, scans, queued)
        }

        /// The state with each changepoint's scans in the order of their writes, apart from the
        /// order of the scans of different changepoints, which a line scanned later changes.
        fn by_changepoint(&self) -> State {
            let (changepoints, mut scans, queued) = self.state();
            scans.sort_by_key(|scan| scan.1);
            let scans = scans
                .into_iter()
                .map(|(_, changepoint, mean_after, points_hash, created)| {
                    (0, changepoint, mean_after, points_hash, created)
                })
                .collect();
            (changepoints, scans, queued)
        }

        /// Each changepoint as its version number, status, and number of scans.
        fn counted(&self) -> Vec<(i32, ChangepointState, usize)> {
            let (changepoints, scans, _) = self.state();
            changepoints
                .into_iter()
                .map(|(id, _, number, status, _, _, _)| {
                    let counted = scans.iter().filter(|scan| scan.1 == id).count();
                    (number, status, counted)
                })
                .collect()
        }
    }

    /// A scanner that cancels shutdown once it has scanned `scans` lines, as a restart that comes
    /// between 2 lines, or after the last line and before its report's row goes.
    struct Stopping {
        scanner: Scanner,
        scans: usize,
        shutdown: CancellationToken,
    }

    impl Scans for Stopping {
        async fn projects(&mut self, log: &Logger) -> Option<PendingProjects> {
            self.scanner.projects(log).await
        }

        async fn reports(
            &mut self,
            log: &Logger,
            project: ProjectId,
            after: Option<QueuePosition>,
            newest: QueuePosition,
        ) -> Option<Vec<(PendingReport, Duration)>> {
            self.scanner.reports(log, project, after, newest).await
        }

        async fn lines(
            &mut self,
            log: &Logger,
            report: PendingReport,
            after: Option<WatchedLine>,
            limit: usize,
        ) -> Option<LinesPage> {
            self.scanner.lines(log, report, after, limit).await
        }

        async fn scan(
            &mut self,
            log: &Logger,
            line: WatchedLine,
            shutdown: &CancellationToken,
        ) -> ScanEnd {
            let end = self.scanner.scan(log, line, shutdown).await;
            self.scans = self.scans.saturating_sub(1);
            if self.scans == 0 {
                self.shutdown.cancel();
            }
            end
        }

        async fn scanned(
            &mut self,
            log: &Logger,
            report: PendingReport,
            shutdown: &CancellationToken,
        ) {
            self.scanner.scanned(log, report, shutdown).await;
        }
    }

    /// A scanner that signals the end of each pass over a queue of 1 batch: the read of its projects
    /// after the turn of the batch.
    struct Passing<S> {
        scans: S,
        /// Whether the batch is read.
        read: bool,
        ended: Arc<Notify>,
    }

    impl<S: Scans + Send> Scans for Passing<S> {
        async fn projects(&mut self, log: &Logger) -> Option<PendingProjects> {
            let projects = self.scans.projects(log).await;
            if std::mem::take(&mut self.read) {
                self.ended.notify_one();
            }
            projects
        }

        async fn reports(
            &mut self,
            log: &Logger,
            project: ProjectId,
            after: Option<QueuePosition>,
            newest: QueuePosition,
        ) -> Option<Vec<(PendingReport, Duration)>> {
            self.read = true;
            self.scans.reports(log, project, after, newest).await
        }

        async fn lines(
            &mut self,
            log: &Logger,
            report: PendingReport,
            after: Option<WatchedLine>,
            limit: usize,
        ) -> Option<LinesPage> {
            self.scans.lines(log, report, after, limit).await
        }

        async fn scan(
            &mut self,
            log: &Logger,
            line: WatchedLine,
            shutdown: &CancellationToken,
        ) -> ScanEnd {
            self.scans.scan(log, line, shutdown).await
        }

        async fn scanned(
            &mut self,
            log: &Logger,
            report: PendingReport,
            shutdown: &CancellationToken,
        ) {
            self.scans.scanned(log, report, shutdown).await;
        }
    }

    /// Wait for the end of a pass.
    async fn pass_ends(ended: &Notify) {
        tokio::time::timeout(Duration::from_secs(30), ended.notified())
            .await
            .expect("The pass never ended");
    }

    // Kills a restart that loses a report whose lines were not all scanned, a task that does not
    // scan the queue at its start, and a scan of a line again after a restart, with no new data,
    // that counts toward its candidate.
    #[tokio::test]
    async fn a_restart_between_the_lines_of_a_report_ends_as_a_run_with_no_restart() {
        let unbroken = Batch::new().await;
        unbroken.drain(unbroken.scanner()).await;

        let restarted = Batch::new().await;
        restarted.stop_after(1).await;
        assert_eq!(
            restarted.counted(),
            [
                (20, ChangepointState::Candidate, 3),
                (20, ChangepointState::Candidate, 2),
                (20, ChangepointState::Candidate, 2)
            ],
            "the first line was scanned"
        );
        assert_eq!(restarted.state().2.len(), 1, "the report keeps its row");
        restarted.drain(restarted.scanner()).await;

        assert_eq!(
            unbroken.counted(),
            [(20, ChangepointState::Candidate, 3); 3]
        );
        assert_eq!(unbroken.state().2, []);
        assert_eq!(restarted.state(), unbroken.state());
    }

    // Kills a report's row that a restart after its last line leaves forever, and a task that
    // changes a line it scans again with no new data.
    #[tokio::test]
    async fn a_restart_after_the_last_line_and_before_the_row_goes_changes_nothing_else() {
        let batch = Batch::new().await;
        batch.stop_after(3).await;
        let (changepoints, scans, queued) = batch.state();
        assert_eq!(batch.counted(), [(20, ChangepointState::Candidate, 3); 3]);
        assert_eq!(queued.len(), 1, "the report keeps its row");

        let scanned = Arc::new(AtomicUsize::new(0));
        let read_line: ReadLine = Arc::new({
            let scanned = Arc::clone(&scanned);
            move |log, conn, line, stopped| {
                scanned.fetch_add(1, Ordering::SeqCst);
                Scan::read(log, conn, line, stopped)
            }
        });
        batch.drain(batch.scanner_with(read_line)).await;
        assert_eq!(scanned.load(Ordering::SeqCst), 3, "each line again");
        assert_eq!(batch.state(), (changepoints, scans, Vec::new()));
    }

    /// Where a test stops the task as a killed process stops, with no shutdown and no drain.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum KillAt {
        /// During a read of the queue's projects.
        Projects,
        /// During a read of a project's reports.
        Reports,
        /// During the read of a report's lines.
        Lines,
        /// During a line's scan, before its write: what a kill during the read, the analysis, or
        /// the write leaves, as the write is one transaction.
        Scan,
        /// Between a read of a report's row and its delete, once every line of it is scanned.
        Delete,
    }

    /// A scanner that stops for good at the step `at`, once it has passed it `skip` times.
    struct Killing {
        scanner: Scanner,
        skip: usize,
        at: KillAt,
        reached: Arc<Notify>,
    }

    impl Killing {
        async fn step(&mut self, step: KillAt) {
            if step != self.at {
                return;
            }
            if self.skip == 0 {
                self.reached.notify_one();
                std::future::pending::<()>().await;
            }
            self.skip = self.skip.saturating_sub(1);
        }
    }

    impl Scans for Killing {
        async fn projects(&mut self, log: &Logger) -> Option<PendingProjects> {
            self.step(KillAt::Projects).await;
            self.scanner.projects(log).await
        }

        async fn reports(
            &mut self,
            log: &Logger,
            project: ProjectId,
            after: Option<QueuePosition>,
            newest: QueuePosition,
        ) -> Option<Vec<(PendingReport, Duration)>> {
            self.step(KillAt::Reports).await;
            self.scanner.reports(log, project, after, newest).await
        }

        async fn lines(
            &mut self,
            log: &Logger,
            report: PendingReport,
            after: Option<WatchedLine>,
            limit: usize,
        ) -> Option<LinesPage> {
            self.step(KillAt::Lines).await;
            self.scanner.lines(log, report, after, limit).await
        }

        async fn scan(
            &mut self,
            log: &Logger,
            line: WatchedLine,
            shutdown: &CancellationToken,
        ) -> ScanEnd {
            self.step(KillAt::Scan).await;
            self.scanner.scan(log, line, shutdown).await
        }

        async fn scanned(
            &mut self,
            log: &Logger,
            report: PendingReport,
            shutdown: &CancellationToken,
        ) {
            self.step(KillAt::Delete).await;
            self.scanner.scanned(log, report, shutdown).await;
        }
    }

    /// Kill a task at the step `at`, once it has passed it `skip` times, with `reports` reports
    /// queued, and assert that a new task on the same database ends as a run with no kill.
    async fn kill_at(reports: usize, skip: usize, at: KillAt) {
        let mut batches = [Batch::new().await, Batch::new().await];
        for batch in &mut batches {
            for _ in 1..reports {
                batch.line.level(110.0, 1);
                batch.queue();
            }
        }
        kill_one_at(batches, skip, at).await;
    }

    /// As [`kill_at`], of the second of 2 equal batches.
    async fn kill_one_at([unbroken, killed]: [Batch; 2], skip: usize, at: KillAt) {
        unbroken.drain(unbroken.scanner()).await;
        assert_eq!(unbroken.state().2, []);

        let reached = Arc::new(Notify::new());
        let killing = Killing {
            scanner: killed.scanner(),
            skip,
            at,
            reached: Arc::clone(&reached),
        };
        let changepoints =
            Changepoints::start(log(), killing, CancellationToken::new(), backlog().0);
        tokio::time::timeout(Duration::from_secs(30), reached.notified())
            .await
            .expect("The task never reached the kill");
        let task = changepoints
            .task
            .lock()
            .expect("a task")
            .take()
            .expect("a task");
        task.abort();
        assert!(task.await.expect_err("a killed task").is_cancelled());
        killed.drain(killed.scanner()).await;

        assert_eq!(killed.state(), unbroken.state());
    }

    // Kills a kill during a read of the queue that leaves a report unscanned for good, or that the
    // next start scans into another state than a run with no kill.
    #[tokio::test]
    async fn a_kill_during_a_read_of_the_queue_ends_as_a_run_with_no_kill() {
        kill_at(1, 0, KillAt::Projects).await;
        kill_at(1, 0, KillAt::Reports).await;
    }

    // Kills a kill during the read of a report's lines that leaves the report unscanned for good.
    #[tokio::test]
    async fn a_kill_during_the_read_of_a_reports_lines_ends_as_a_run_with_no_kill() {
        kill_at(1, 0, KillAt::Lines).await;
    }

    // Kills a kill during the read of the second report's lines, with the first report's read, that
    // leaves either report unscanned for good.
    #[tokio::test]
    async fn a_kill_during_the_read_of_a_later_reports_lines_ends_as_a_run_with_no_kill() {
        kill_at(2, 1, KillAt::Lines).await;
    }

    // Kills a kill between the pages of a report after which the next start loses the lines of a
    // page, or counts the scans of the first page twice.
    #[tokio::test]
    async fn a_kill_during_the_read_of_a_later_page_ends_as_a_run_with_no_kill() {
        let batches = [(); 2].map(|()| Batch::unscanned(TURN_LINES + 1));
        kill_one_at(batches, 1, KillAt::Lines).await;
    }

    // Kills a read of a report's lines that holds more of them than a page, and a line beside the end
    // of a page that is lost or scanned twice.
    #[tokio::test(start_paused = true)]
    async fn the_lines_of_a_report_are_read_a_page_at_a_time() {
        let batch = Batch::unscanned(TURN_LINES + 1);
        let pages = Arc::new(Mutex::new(Vec::new()));
        let read_lines: ReadLines = Arc::new({
            let pages = Arc::clone(&pages);
            move |report, conn, after, limit| {
                let page = report.lines(conn, after, limit)?;
                pages
                    .lock()
                    .expect("a record")
                    .extend(page.as_ref().map(|page| page.lines.len()));
                Ok(page)
            }
        });
        batch
            .drain(Scanner {
                read_lines,
                ..batch.scanner()
            })
            .await;
        assert_eq!(*pages.lock().expect("a record"), [TURN_LINES, 1]);
        assert_eq!(
            batch.counted(),
            vec![(20, ChangepointState::Candidate, 1); TURN_LINES + 1]
        );
        assert_eq!(batch.state().2, []);
    }

    // Kills a kill during the scan of the first line after which the next start loses the line's
    // confirmation, moves its changepoint, or leaves the row.
    #[tokio::test]
    async fn a_kill_during_the_scan_of_the_first_line_ends_as_a_run_with_no_kill() {
        kill_at(1, 0, KillAt::Scan).await;
    }

    // Kills a kill between 2 lines, after the first line's write, after which the next start counts
    // the first line's scan twice.
    #[tokio::test]
    async fn a_kill_between_the_lines_of_a_report_ends_as_a_run_with_no_kill() {
        kill_at(1, 1, KillAt::Scan).await;
    }

    // Kills a kill during the scan of the last line after which the next start counts a scan twice
    // or loses one.
    #[tokio::test]
    async fn a_kill_during_the_scan_of_the_last_line_ends_as_a_run_with_no_kill() {
        kill_at(1, 2, KillAt::Scan).await;
    }

    // Kills a kill during the scan of a line that 2 reports queued after which the next start
    // counts the line's new data twice or loses a report.
    #[tokio::test]
    async fn a_kill_during_the_scan_of_a_line_of_2_reports_ends_as_a_run_with_no_kill() {
        kill_at(2, 1, KillAt::Scan).await;
    }

    // Kills a kill between the read of a row and its delete, once every line of its report is
    // scanned, after which the next start changes the line or leaves the row.
    #[tokio::test]
    async fn a_kill_before_the_delete_of_a_row_ends_as_a_run_with_no_kill() {
        kill_at(1, 0, KillAt::Delete).await;
    }

    // Kills a kill before the first of 2 deletes after which the next start changes a line or
    // leaves a row.
    #[tokio::test]
    async fn a_kill_before_the_first_of_2_deletes_ends_as_a_run_with_no_kill() {
        kill_at(2, 0, KillAt::Delete).await;
    }

    // Kills a kill before the second of 2 deletes, after the first, after which the next start
    // changes a line or leaves the second row.
    #[tokio::test]
    async fn a_kill_before_the_second_of_2_deletes_ends_as_a_run_with_no_kill() {
        kill_at(2, 1, KillAt::Delete).await;
    }

    // Kills a row deleted at the stamp of an earlier read, after an iteration of its report that
    // commits during the scan, whose new data then waits for its next report or is lost.
    #[tokio::test(start_paused = true)]
    async fn an_iteration_that_commits_between_the_read_and_the_delete_keeps_the_row() {
        let unbroken = Batch::new().await;
        unbroken.drain(unbroken.scanner()).await;

        let batch = Batch::new().await;
        let report = batch.line.last_report();
        let path = batch.path.clone();
        let committed = Arc::new(AtomicBool::new(false));
        let read_line: ReadLine = Arc::new({
            let committed = Arc::clone(&committed);
            move |log, conn, line, stopped| {
                if !committed.swap(true, Ordering::SeqCst) {
                    PendingReport::insert(&mut connect(&path), report, DateTime::TEST).unwrap();
                }
                Scan::read(log, conn, line, stopped)
            }
        });
        let (changepoints, shutdown, ended) = Batch::passes(batch.scanner_with(read_line));
        pass_ends(&ended).await;
        assert_eq!(
            batch
                .state()
                .2
                .into_iter()
                .map(|row| (row.report_id, row.stamp))
                .collect::<Vec<_>>(),
            [(report, 1)],
            "the row stays for the next pass"
        );

        changepoints.wake();
        pass_ends(&ended).await;
        shutdown.cancel();
        changepoints.drain(&log()).await;
        assert_eq!(batch.state(), unbroken.state());
    }

    // Kills a scan whose read fails on the database and deletes its report's row, so the line
    // loses a confirmation that no later pass or restart recovers.
    #[tokio::test(start_paused = true)]
    async fn a_scan_whose_read_fails_on_the_database_keeps_its_row_for_a_later_pass() {
        let unbroken = Batch::new().await;
        unbroken.drain(unbroken.scanner()).await;

        let failed = Batch::new().await;
        let failed_once = Arc::new(AtomicBool::new(false));
        let read_line: ReadLine = Arc::new({
            let failed_once = Arc::clone(&failed_once);
            move |log, conn, line, stopped| {
                if !failed_once.swap(true, Ordering::SeqCst) {
                    return Err(ScanError::Read(diesel::result::Error::DatabaseError(
                        diesel::result::DatabaseErrorKind::Unknown,
                        Box::new("database is locked".to_owned()),
                    )));
                }
                Scan::read(log, conn, line, stopped)
            }
        });
        let (changepoints, shutdown, ended) = Batch::passes(failed.scanner_with(read_line));
        pass_ends(&ended).await;
        assert_eq!(
            failed.counted(),
            [
                (20, ChangepointState::Candidate, 2),
                (20, ChangepointState::Candidate, 3),
                (20, ChangepointState::Candidate, 3)
            ],
            "the first line failed"
        );
        assert_eq!(failed.state().2.len(), 1, "the report keeps its row");

        changepoints.wake();
        pass_ends(&ended).await;
        shutdown.cancel();
        changepoints.drain(&log()).await;
        assert_eq!(failed.by_changepoint(), unbroken.by_changepoint());
    }

    // Kills a scan whose write fails on the database and deletes its report's row.
    #[tokio::test(start_paused = true)]
    async fn a_scan_whose_write_fails_on_the_database_keeps_its_row_for_a_later_pass() {
        let unbroken = Batch::new().await;
        unbroken.drain(unbroken.scanner()).await;

        let failed = Batch::new().await;
        connect(&failed.path)
            .batch_execute(
                "CREATE TRIGGER fail_scan BEFORE INSERT ON changepoint_scan BEGIN SELECT RAISE(ABORT, 'database is locked'); END;",
            )
            .unwrap();
        let before = failed.state();
        let (changepoints, shutdown, ended) = Batch::passes(failed.scanner());
        pass_ends(&ended).await;
        assert_eq!(
            failed.state(),
            before,
            "every write failed, and the row stays"
        );

        connect(&failed.path)
            .batch_execute("DROP TRIGGER fail_scan;")
            .unwrap();
        changepoints.wake();
        pass_ends(&ended).await;
        shutdown.cancel();
        changepoints.drain(&log()).await;
        assert_eq!(failed.state(), unbroken.state());
    }

    // Kills an analysis error that keeps its report's row, so every later pass fails on it again.
    #[tokio::test]
    async fn a_scan_whose_analysis_fails_is_done_with_its_row() {
        let batch = Batch::new().await;
        let (changepoints, scans, _) = batch.state();
        let read_line: ReadLine =
            Arc::new(|_, _, _, _| Err(ScanError::Analyse(ChangepointError::WindowLength(0))));
        let (task, shutdown, ended) = Batch::passes(batch.scanner_with(read_line));
        pass_ends(&ended).await;
        shutdown.cancel();
        task.drain(&log()).await;
        assert_eq!(batch.state(), (changepoints, scans, Vec::new()));
    }

    // Kills a wait read as none, or from the wrong end, and a row dated after the clock, as a
    // clock set back makes one, whose wait is not none.
    #[tokio::test]
    async fn a_report_waited_from_its_row_to_the_read() {
        let stepped = Stepped::new();
        let at = |offset: i64| {
            let now = DateTime::try_from(DateTime::TEST.timestamp() + offset).unwrap();
            Scanner {
                clock: Clock::Custom(Arc::new(move || now)),
                ..stepped.scanner(Arc::new(Scan::read))
            }
        };
        let [row] = PendingReport::queued(&mut connect(&stepped.path))
            .try_into()
            .expect("1 row");
        assert_eq!(
            (row.report_id, row.stamp, row.created),
            (stepped.report, 0, DateTime::TEST)
        );
        for (offset, waited) in [(30, Duration::from_secs(30)), (-60, Duration::ZERO)] {
            assert_eq!(
                at(offset)
                    .reports(&log(), row.scope.project_id, None, row.position())
                    .await,
                Some(vec![(row, waited)])
            );
        }
    }

    // Kills a batch of the scanner past its reports, or past its metrics.
    #[tokio::test]
    async fn the_scanner_reads_a_batch_within_its_reports_and_its_metrics() {
        // Each report has 1 metric.
        let mut batch = Batch::with_lines(1).await;
        for _ in 0..BATCH {
            batch.line.level(110.0, 1);
            batch.queue();
        }
        let rows = PendingReport::queued(&mut connect(&batch.path));
        let count = usize::try_from(BATCH).expect("a batch");
        assert_eq!(rows.len(), count + 1);
        let newest = rows[count].position();
        for (batch_metrics, reports) in [(BATCH_METRICS, count), (3, 3), (0, 1)] {
            let mut scanner = Scanner {
                batch_metrics,
                ..batch.scanner()
            };
            let read = scanner
                .reports(&log(), rows[0].scope.project_id, None, newest)
                .await
                .expect("a batch");
            assert_eq!(
                read.into_iter().map(|(row, _)| row).collect::<Vec<_>>(),
                rows[..reports],
                "{batch_metrics} metrics"
            );
        }
    }

    // Kills a delete that names a row by its report: during the scan the report goes with its row and
    // comes back under its id with a new one, which the scan did not read.
    #[tokio::test]
    async fn a_report_put_back_under_its_id_during_its_scan_keeps_its_new_row() {
        let batch = Batch::new().await;
        let report = batch.line.last_report();
        let id = i32::from(report);
        let path = batch.path.clone();
        let deleted = Arc::new(AtomicBool::new(false));
        let read_line: ReadLine = Arc::new({
            let deleted = Arc::clone(&deleted);
            move |log, conn, line, stopped| {
                if !deleted.swap(true, Ordering::SeqCst) {
                    let mut writer = connect(&path);
                    writer
                        .batch_execute(&format!(
                            "CREATE TEMP TABLE kept_report AS SELECT * FROM report WHERE id = {id}; \
                             DELETE FROM report WHERE id = {id}; \
                             UPDATE kept_report SET uuid = '00000000-0000-0000-0000-00000000abcd'; \
                             INSERT INTO report SELECT * FROM kept_report;"
                        ))
                        .unwrap();
                    PendingReport::insert(&mut writer, report, DateTime::TEST).unwrap();
                }
                Scan::read(log, conn, line, stopped)
            }
        });
        let (changepoints, shutdown, ended) = Batch::passes(batch.scanner_with(read_line));
        pass_ends(&ended).await;
        let queued = batch
            .state()
            .2
            .into_iter()
            .map(|row| (row.report_id, row.stamp))
            .collect::<Vec<_>>();
        shutdown.cancel();
        changepoints.drain(&log()).await;
        assert!(deleted.load(Ordering::SeqCst), "the report was deleted");
        assert_eq!(queued, [(report, 0)], "the report keeps its new row");
    }

    // Kills a read of a report's lines that panics and keeps the report's row, so every pass panics
    // on it again.
    #[tokio::test]
    async fn a_read_of_a_reports_lines_that_panics_is_done_with_its_row() {
        let stepped = Stepped::new();
        let read_lines: ReadLines = Arc::new(|_, _, _, _| panic!("a read that panics"));
        let scanner = Scanner {
            read_lines,
            ..stepped.scanner(Arc::new(Scan::read))
        };
        let shutdown = CancellationToken::new();
        let changepoints = Changepoints::start(log(), scanner, shutdown.clone(), backlog().0);
        // The panic drops its read connection as broken, so the next read of the queue may wait
        // out the pool's connection timeout. The row goes before that read.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while stepped.queued() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        shutdown.cancel();
        changepoints.drain(&log()).await;
        assert_eq!(stepped.queued(), 0, "the panic is done with its row");
        assert_eq!(stepped.statuses(), []);
    }

    // Kills a read of a report's lines that fails on the database and deletes the report's row, so
    // its lines lose their scan.
    #[tokio::test]
    async fn a_read_of_a_reports_lines_that_fails_on_the_database_keeps_its_row() {
        let stepped = Stepped::new();
        let failed_once = Arc::new(AtomicBool::new(false));
        let read_lines: ReadLines = Arc::new({
            let failed_once = Arc::clone(&failed_once);
            move |report, conn, after, limit| {
                if !failed_once.swap(true, Ordering::SeqCst) {
                    return Err(diesel::result::Error::DatabaseError(
                        diesel::result::DatabaseErrorKind::Unknown,
                        Box::new("database is locked".to_owned()),
                    ));
                }
                report.lines(conn, after, limit)
            }
        });
        let scanner = Scanner {
            read_lines,
            ..stepped.scanner(Arc::new(Scan::read))
        };
        let (changepoints, shutdown, ended) = Batch::passes(scanner);
        pass_ends(&ended).await;
        assert_eq!(stepped.queued(), 1, "the report keeps its row");
        assert_eq!(stepped.statuses(), []);

        changepoints.wake();
        pass_ends(&ended).await;
        shutdown.cancel();
        changepoints.drain(&log()).await;
        assert_eq!(stepped.queued(), 0);
        assert_eq!(stepped.statuses(), [ChangepointState::Candidate]);
    }
}
