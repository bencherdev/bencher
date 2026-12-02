PRAGMA foreign_keys = off;
-- job_execution
-- An execution of a control has no place without a side.
DELETE FROM job_execution
WHERE side = 1;
CREATE TABLE up_job_execution (
    id INTEGER PRIMARY KEY NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    job_id INTEGER NOT NULL,
    report_id INTEGER NOT NULL,
    iteration INTEGER NOT NULL CHECK (iteration >= 0),
    runner_id INTEGER NOT NULL,
    timeout INTEGER NOT NULL CHECK (timeout > 0),
    status INTEGER NOT NULL CHECK (status >= 0),
    sent BIGINT NOT NULL,
    started BIGINT,
    ended BIGINT,
    last_heartbeat BIGINT NOT NULL,
    FOREIGN KEY (job_id) REFERENCES job (id) ON DELETE CASCADE,
    FOREIGN KEY (report_id) REFERENCES report (id) ON DELETE CASCADE,
    FOREIGN KEY (runner_id) REFERENCES runner (id) ON DELETE RESTRICT,
    UNIQUE(job_id, report_id, iteration)
);
INSERT INTO up_job_execution(
        id,
        uuid,
        job_id,
        report_id,
        iteration,
        runner_id,
        timeout,
        status,
        sent,
        started,
        ended,
        last_heartbeat
    )
SELECT id,
    uuid,
    job_id,
    report_id,
    iteration,
    runner_id,
    timeout,
    status,
    sent,
    started,
    ended,
    last_heartbeat
FROM job_execution
ORDER BY id;
DROP TABLE job_execution;
ALTER TABLE up_job_execution
    RENAME TO job_execution;
CREATE INDEX index_job_execution_report_id ON job_execution(report_id);
CREATE INDEX index_job_execution_runner_id ON job_execution(runner_id);
CREATE INDEX index_job_execution_in_flight ON job_execution(status)
WHERE status = 0 OR status = 1 OR status = 5;
-- report
CREATE TABLE up_report (
    id INTEGER PRIMARY KEY NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    idempotency_key TEXT,
    user_id INTEGER,
    project_key_id INTEGER,
    project_id INTEGER NOT NULL,
    head_id INTEGER NOT NULL,
    version_id INTEGER NOT NULL,
    testbed_id INTEGER NOT NULL,
    spec_id INTEGER,
    bmf_version INTEGER,
    adapter INTEGER NOT NULL,
    resolved_adapter INTEGER,
    parse_outcome INTEGER,
    start_time BIGINT NOT NULL,
    end_time BIGINT NOT NULL,
    created BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES user (id),
    FOREIGN KEY (project_key_id) REFERENCES project_key (id) ON DELETE SET NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (head_id) REFERENCES head (id),
    FOREIGN KEY (version_id) REFERENCES version (id),
    FOREIGN KEY (testbed_id) REFERENCES testbed (id),
    FOREIGN KEY (spec_id) REFERENCES spec (id) ON DELETE SET NULL
);
INSERT INTO up_report(
        id,
        uuid,
        idempotency_key,
        user_id,
        project_key_id,
        project_id,
        head_id,
        version_id,
        testbed_id,
        spec_id,
        bmf_version,
        adapter,
        resolved_adapter,
        parse_outcome,
        start_time,
        end_time,
        created
    )
SELECT id,
    uuid,
    idempotency_key,
    user_id,
    project_key_id,
    project_id,
    head_id,
    version_id,
    testbed_id,
    spec_id,
    bmf_version,
    adapter,
    resolved_adapter,
    parse_outcome,
    start_time,
    end_time,
    created
FROM report
ORDER BY id;
DROP TABLE report;
ALTER TABLE up_report
    RENAME TO report;
CREATE INDEX index_report_testbed_end_time ON report(testbed_id, end_time);
CREATE INDEX index_report_version ON report(version_id, end_time);
CREATE INDEX index_report_project_end_time ON report(project_id, end_time);
CREATE INDEX index_report_project_created ON report(project_id, created);
CREATE INDEX index_report_version_testbed ON report(version_id, testbed_id);
CREATE INDEX index_report_spec ON report(spec_id);
CREATE INDEX index_report_head ON report(head_id);
CREATE INDEX index_report_user ON report(user_id);
CREATE INDEX index_report_project_key ON report(project_key_id);
CREATE UNIQUE INDEX index_report_idempotency_key ON report(project_id, idempotency_key)
WHERE idempotency_key IS NOT NULL;
PRAGMA foreign_keys = on;
