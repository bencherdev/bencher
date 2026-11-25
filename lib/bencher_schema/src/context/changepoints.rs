use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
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

use super::{Database, DbConnection};
use crate::model::project::{
    report::ReportId,
    threshold::{
        changepoint_pending::{PendingReport, QueuePosition},
        changepoint_scan::{Scan, ScanError, WatchedLine},
    },
};

/// The most reports the task reads from its queue at once. A line that several of them queued is
/// scanned once.
const BATCH: i64 = 64;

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

    /// The earlier of the two.
    fn earlier(self, other: Self) -> Self {
        if other.elapsed() > self.elapsed() {
            other
        } else {
            self
        }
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
    /// Up to `limit` reports in the queue, oldest first, from its start or after `after`, and the
    /// number of reports it holds, or none if the read fails, which ends the pass.
    fn reports(
        &mut self,
        log: &Logger,
        after: Option<QueuePosition>,
        limit: i64,
    ) -> impl Future<Output = Option<QueueRead>> + Send;

    /// The lines of the report that a changepoint model watches now, or none for a report that is
    /// gone or whose read fails on the database, which keeps its row. A read that panics would
    /// panic again, so its report has no line, and its row goes.
    fn lines(
        &mut self,
        log: &Logger,
        report: ReportId,
    ) -> impl Future<Output = Option<Vec<WatchedLine>>> + Send;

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

/// A read of the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
struct QueueRead {
    /// A batch of its reports, each with how long it has waited.
    reports: Vec<(PendingReport, Duration)>,
    /// The number of reports it holds.
    rows: usize,
}

/// How the scan of a line ended, for the reports that queued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanEnd {
    /// Scanned, or failed in a way that a scan again would repeat, as an analysis error or a panic:
    /// its reports are done with it.
    Done,
    /// Failed on the database, as a busy database fails: its reports keep their rows, so a later
    /// pass scans it again.
    Retry,
}

/// Scan the lines of the reports in the queue, a pass over it at the start and at each wake, until
/// `shutdown`. A pass reads the queue oldest first a batch at a time, and scans each line of a
/// batch once however many of its reports queued it. A report's row goes once every line of it is
/// scanned, so a report that a pass keeps is scanned again by the next.
async fn run<S: Scans>(
    mut scanner: S,
    wake: Arc<Notify>,
    shutdown: CancellationToken,
    log: Logger,
    backlog: Backlog,
) {
    let mut pending = Pending::default();
    loop {
        let mut after = None;
        loop {
            let Some(read) = shutdown
                .run_until_cancelled(scanner.reports(&log, after, BATCH))
                .await
            else {
                return;
            };
            let Some(QueueRead { reports, rows }) = read else {
                break;
            };
            backlog.pending.store(rows, Ordering::Relaxed);
            let Some((last, _)) = reports.last() else {
                break;
            };
            after = Some(last.position());
            if !scan_batch(
                &mut scanner,
                &mut pending,
                reports,
                &shutdown,
                &log,
                &backlog,
            )
            .await
            {
                return;
            }
        }
        if shutdown
            .run_until_cancelled(wake.notified())
            .await
            .is_none()
        {
            return;
        }
    }
}

/// Scan every line of a batch of reports, each line once, in the order each first arrived, and
/// delete the row of each report whose lines are all done. Returns false once `shutdown` is
/// cancelled.
async fn scan_batch<S: Scans>(
    scanner: &mut S,
    pending: &mut Pending,
    reports: Vec<(PendingReport, Duration)>,
    shutdown: &CancellationToken,
    log: &Logger,
    backlog: &Backlog,
) -> bool {
    for (report, waited) in reports {
        let Some(lines) = shutdown
            .run_until_cancelled(scanner.lines(log, report.report_id))
            .await
        else {
            return false;
        };
        let Some(lines) = lines else {
            continue;
        };
        if lines.is_empty() {
            scanner.scanned(log, report, shutdown).await;
        } else {
            pending.extend(report, lines, HandedOver::waited(waited));
        }
    }
    while let Some(next) = pending.next() {
        let end = scanner.scan(log, next.line, shutdown).await;
        if shutdown.is_cancelled() {
            return false;
        }
        if end == ScanEnd::Done {
            (backlog.lag)(next.at.elapsed());
        }
        for report in pending.scanned(next.reports, end) {
            scanner.scanned(log, report, shutdown).await;
        }
    }
    !shutdown.is_cancelled()
}

/// The lines of a batch waiting for a scan, in the order each arrived, each held once with the
/// hand-over of the oldest report that queued it and every report waiting on it.
#[derive(Default)]
struct Pending {
    order: VecDeque<WatchedLine>,
    held: HashMap<WatchedLine, Waiting>,
    /// Each report of the batch with lines waiting or in their scan.
    reports: HashMap<ReportId, Queued>,
}

/// A line that waits for its scan.
struct Waiting {
    at: HandedOver,
    reports: Vec<ReportId>,
}

/// A report of the batch, as the task read its row.
struct Queued {
    row: PendingReport,
    /// The number of its lines waiting or in their scan.
    lines: usize,
    /// Whether the scan of one of its lines failed on the database, so its row stays.
    kept: bool,
}

/// A line taken for its scan.
struct Next {
    line: WatchedLine,
    at: HandedOver,
    reports: Vec<ReportId>,
}

impl Pending {
    fn extend(&mut self, row: PendingReport, lines: Vec<WatchedLine>, at: HandedOver) {
        let report = row.report_id;
        let queued = self.reports.entry(report).or_insert(Queued {
            row,
            lines: 0,
            kept: false,
        });
        for line in lines {
            let waiting = match self.held.entry(line) {
                Entry::Occupied(held) => {
                    let waiting = held.into_mut();
                    waiting.at = waiting.at.earlier(at);
                    waiting
                },
                Entry::Vacant(held) => {
                    self.order.push_back(held.key().clone());
                    held.insert(Waiting {
                        at,
                        reports: Vec::new(),
                    })
                },
            };
            if !waiting.reports.contains(&report) {
                waiting.reports.push(report);
                queued.lines = queued.lines.saturating_add(1);
            }
        }
    }

    fn next(&mut self) -> Option<Next> {
        let line = self.order.pop_front()?;
        let Waiting { at, reports } = self.held.remove(&line)?;
        Some(Next { line, at, reports })
    }

    /// The rows to delete, of the reports that waited on a line whose scan ended so: each report
    /// whose lines are now all done, unless the scan of one of them failed on the database.
    fn scanned(&mut self, reports: Vec<ReportId>, end: ScanEnd) -> Vec<PendingReport> {
        reports
            .into_iter()
            .filter_map(|report| {
                let Entry::Occupied(mut queued) = self.reports.entry(report) else {
                    return None;
                };
                let waiting = queued.get_mut();
                waiting.lines = waiting.lines.saturating_sub(1);
                waiting.kept |= end == ScanEnd::Retry;
                if waiting.lines > 0 {
                    return None;
                }
                let Queued { row, kept, .. } = queued.remove();
                (!kept).then_some(row)
            })
            .collect()
    }
}

/// What the task measures of its backlog.
#[derive(Clone)]
struct Backlog {
    /// The number of reports in the queue, as of its latest read.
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
    read_lines: ReadLines,
    read_line: ReadLine,
}

/// How the task reads a report's lines: [`PendingReport::lines`], apart from the scanner so a test
/// can fail it.
type ReadLines = Arc<
    dyn Fn(&mut DbConnection, ReportId) -> diesel::QueryResult<Option<Vec<WatchedLine>>>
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
    async fn reports(
        &mut self,
        log: &Logger,
        after: Option<QueuePosition>,
        limit: i64,
    ) -> Option<QueueRead> {
        let (reports, rows) = self
            .read_blocking(log, move |conn| {
                Ok((
                    PendingReport::oldest(conn, after, limit)?,
                    PendingReport::count(conn)?,
                ))
            })
            .await
            .ok()?;
        let now = self.clock.now();
        let reports = reports
            .into_iter()
            .map(|report| {
                let waited = Duration::try_from_secs_f64(report.created.elapsed_secs(now))
                    .unwrap_or(Duration::ZERO);
                (report, waited)
            })
            .collect();
        Some(QueueRead {
            reports,
            rows: usize::try_from(rows).unwrap_or_default(),
        })
    }

    async fn lines(&mut self, log: &Logger, report: ReportId) -> Option<Vec<WatchedLine>> {
        let read_lines = Arc::clone(&self.read_lines);
        match self
            .read_blocking(log, move |conn| read_lines(conn, report))
            .await
        {
            Ok(lines) => lines,
            Err(ReadFailed::Database) => None,
            Err(ReadFailed::Panicked) => Some(Vec::new()),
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
        if let Err(e) = writer.immediate_transaction(|conn| scan.write(conn, now)) {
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
        collections::{HashMap, HashSet},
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
    use pretty_assertions::assert_eq;
    use slog::{Drain as _, Logger};
    use tokio::sync::{
        Notify, Semaphore,
        mpsc::{self, error::TryRecvError},
    };
    use tokio_util::sync::CancellationToken;

    use super::{
        BATCH, Backlog, Changepoints, QueueRead, ReadLine, ReadLines, ScanEnd, Scanner, Scans,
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
                changepoint_pending::{PendingReport, PendingReportId, QueuePosition},
                changepoint_scan::{
                    Scan, ScanError, WatchedLine,
                    tests::{Capture, Line},
                },
            },
            variant::VariantId,
        },
        run_migrations, schema,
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
        /// The lines whose scans fail on the database.
        failing: Arc<Mutex<HashSet<WatchedLine>>>,
        /// The number of the next reads of the queue that fail.
        failing_reads: Arc<AtomicUsize>,
    }

    impl Held {
        fn new(permits: usize) -> Self {
            Self {
                scanned: Arc::new(Mutex::new(Vec::new())),
                permits: Arc::new(Semaphore::new(permits)),
                lines: Arc::new(Mutex::new(HashMap::new())),
                rows: Arc::new(Mutex::new(Vec::new())),
                deleted: Arc::new(Mutex::new(Vec::new())),
                failing: Arc::new(Mutex::new(HashSet::new())),
                failing_reads: Arc::new(AtomicUsize::new(0)),
            }
        }

        /// Queue the report numbered `number` with these lines, as its request does: a new row
        /// that has waited `waited`, at a time that orders the rows by number, or its row stamped
        /// again.
        fn queue_waited(&self, number: i32, lines: Vec<WatchedLine>, waited: Duration) -> ReportId {
            let report_id = report(number);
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
        fn reports(
            &mut self,
            _log: &Logger,
            after: Option<QueuePosition>,
            limit: i64,
        ) -> impl Future<Output = Option<QueueRead>> + Send {
            if self
                .failing_reads
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |reads| {
                    reads.checked_sub(1)
                })
                .is_ok()
            {
                return std::future::ready(None);
            }
            let rows = self.rows.lock().expect("a record");
            let mut reports = rows
                .iter()
                .filter(|(row, _)| after.is_none_or(|after| row.position().key() > after.key()))
                .copied()
                .collect::<Vec<_>>();
            reports.sort_by_key(|(row, _)| row.position().key());
            reports.truncate(usize::try_from(limit).expect("a limit"));
            std::future::ready(Some(QueueRead {
                reports,
                rows: rows.len(),
            }))
        }

        fn lines(
            &mut self,
            _log: &Logger,
            report: ReportId,
        ) -> impl Future<Output = Option<Vec<WatchedLine>>> + Send {
            std::future::ready(self.lines.lock().expect("a record").get(&report).cloned())
        }

        async fn scan(
            &mut self,
            _log: &Logger,
            line: WatchedLine,
            shutdown: &CancellationToken,
        ) -> ScanEnd {
            self.scanned.lock().expect("a record").push(line.clone());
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
                }
            }
            std::future::ready(())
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
            PendingReport::oldest(&mut connect(&self.path), None, i64::MAX)
                .unwrap()
                .len()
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

    /// 3 lines of one threshold with a step from 100 to 110 at version 20, written by the same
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
        /// The 3 lines, each with a candidate found by the scans of 2 reports, and a third report
        /// queued and not yet scanned.
        async fn new() -> Self {
            let (dir, path, conn) = database();
            let mut line = Line::on(conn, log());
            line.add_line();
            line.add_line();
            line.level(100.0, 20);
            line.level(110.0, 5);
            let mut batch = Self {
                _dir: dir,
                connection: Arc::new(tokio::sync::Mutex::new(connect(&path))),
                path,
                line,
            };
            batch.queue();
            batch.drain(batch.scanner()).await;
            batch.line.level(110.0, 1);
            batch.queue();
            batch.drain(batch.scanner()).await;
            batch.line.level(110.0, 1);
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
            while !self.state().2.is_empty() && tokio::time::Instant::now() < deadline {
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
            let queued = PendingReport::oldest(&mut conn, None, i64::MAX).unwrap();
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
        async fn reports(
            &mut self,
            log: &Logger,
            after: Option<QueuePosition>,
            limit: i64,
        ) -> Option<QueueRead> {
            self.scanner.reports(log, after, limit).await
        }

        async fn lines(&mut self, log: &Logger, report: ReportId) -> Option<Vec<WatchedLine>> {
            self.scanner.lines(log, report).await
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

    /// A scanner that signals the end of each pass over the queue: a read of it that finds no
    /// report.
    struct Passing<S> {
        scans: S,
        ended: Arc<Notify>,
    }

    impl<S: Scans + Send> Scans for Passing<S> {
        async fn reports(
            &mut self,
            log: &Logger,
            after: Option<QueuePosition>,
            limit: i64,
        ) -> Option<QueueRead> {
            let read = self.scans.reports(log, after, limit).await;
            if read.as_ref().is_none_or(|read| read.reports.is_empty()) {
                self.ended.notify_one();
            }
            read
        }

        async fn lines(&mut self, log: &Logger, report: ReportId) -> Option<Vec<WatchedLine>> {
            self.scans.lines(log, report).await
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
        /// During a read of the queue.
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
        async fn reports(
            &mut self,
            log: &Logger,
            after: Option<QueuePosition>,
            limit: i64,
        ) -> Option<QueueRead> {
            self.step(KillAt::Reports).await;
            self.scanner.reports(log, after, limit).await
        }

        async fn lines(&mut self, log: &Logger, report: ReportId) -> Option<Vec<WatchedLine>> {
            self.step(KillAt::Lines).await;
            self.scanner.lines(log, report).await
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
        let mut unbroken = Batch::new().await;
        let mut killed = Batch::new().await;
        for batch in [&mut unbroken, &mut killed] {
            for _ in 1..reports {
                batch.line.level(110.0, 1);
                batch.queue();
            }
        }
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
    #[tokio::test]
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
    #[tokio::test]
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
    #[tokio::test]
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
        let [(row, _)] = at(0)
            .reports(&log(), None, BATCH)
            .await
            .expect("a read")
            .reports
            .try_into()
            .expect("1 row");
        assert_eq!(
            (row.report_id, row.stamp, row.created),
            (stepped.report, 0, DateTime::TEST)
        );
        let read = |waited| QueueRead {
            reports: vec![(row, waited)],
            rows: 1,
        };

        assert_eq!(
            at(30).reports(&log(), None, BATCH).await,
            Some(read(Duration::from_secs(30)))
        );
        assert_eq!(
            at(-60).reports(&log(), None, BATCH).await,
            Some(read(Duration::ZERO))
        );
    }

    // Kills a delete that names a row by its report, which takes the row of a later report that
    // SQLite gives the id of a report deleted during the scan.
    #[tokio::test]
    async fn a_report_that_takes_the_id_of_one_deleted_during_its_scan_keeps_its_row() {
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
        assert_eq!(queued, [(report, 0)], "the later report keeps its row");
    }

    // Kills a read of a report's lines that panics and keeps the report's row, so every pass panics
    // on it again.
    #[tokio::test]
    async fn a_read_of_a_reports_lines_that_panics_is_done_with_its_row() {
        let stepped = Stepped::new();
        let read_lines: ReadLines = Arc::new(|_, _| panic!("a read that panics"));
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
            move |conn, report| {
                if !failed_once.swap(true, Ordering::SeqCst) {
                    return Err(diesel::result::Error::DatabaseError(
                        diesel::result::DatabaseErrorKind::Unknown,
                        Box::new("database is locked".to_owned()),
                    ));
                }
                PendingReport::lines(conn, report)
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
