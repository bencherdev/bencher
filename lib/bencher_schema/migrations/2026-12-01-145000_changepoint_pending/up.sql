-- changepoint_pending
-- The detector's queue: a report whose lines a changepoint model watches, written in the report's
-- own transaction and deleted once the detector has scanned every line of the report, so a restart
-- leaves no report unscanned. The detector rebuilds the report's lines from its metrics, and the
-- row's time is when the report first handed them over. Each write of the row adds 1 to its stamp,
-- and the detector deletes the row only at the id and the stamp it read, so a later iteration of the
-- report that commits during the scan keeps it. A row's id is never given again, as a deleted
-- report's id is, so a later report that takes the id of a report deleted during the scan keeps its
-- row too. It goes with its report, which has nothing left to scan.
CREATE TABLE changepoint_pending (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    report_id INTEGER NOT NULL UNIQUE,
    stamp BIGINT NOT NULL,
    created BIGINT NOT NULL,
    FOREIGN KEY (report_id) REFERENCES report (id) ON DELETE CASCADE
);
-- The detector reads the rows oldest first.
CREATE INDEX index_changepoint_pending_created ON changepoint_pending(created, report_id);
