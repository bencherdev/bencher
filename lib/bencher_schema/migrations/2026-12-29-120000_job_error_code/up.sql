PRAGMA foreign_keys = off;
-- A drop cascades to the children of its rows while foreign keys are on, so fail before the drop.
CREATE TEMP TABLE foreign_keys_off (
    enforced INTEGER NOT NULL,
    CONSTRAINT foreign_keys_must_be_off CHECK (enforced = 0)
);
INSERT INTO foreign_keys_off SELECT foreign_keys FROM pragma_foreign_keys;
DROP TABLE foreign_keys_off;
-- job
-- `error_code` says why a job failed to everyone who can see the job. A job from before has none.
CREATE TABLE up_job (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL,
    organization_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    report_id INTEGER NOT NULL,
    source_ip TEXT NOT NULL,
    spec_id INTEGER NOT NULL,
    config TEXT NOT NULL,
    timeout INTEGER NOT NULL DEFAULT 3600 CHECK (timeout > 0),
    priority INTEGER NOT NULL DEFAULT 0 CHECK (priority >= 0),
    status INTEGER NOT NULL DEFAULT 0 CHECK (status >= 0),
    error TEXT,
    error_code INTEGER CHECK (error_code >= 0),
    runner_id INTEGER,
    claimed BIGINT,
    started BIGINT,
    completed BIGINT,
    last_heartbeat BIGINT,
    last_billed_minute INTEGER,
    processing_tries INTEGER NOT NULL DEFAULT 0 CHECK (processing_tries >= 0),
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    FOREIGN KEY (organization_id) REFERENCES organization (id) ON DELETE CASCADE,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (report_id) REFERENCES report (id) ON DELETE CASCADE,
    FOREIGN KEY (spec_id) REFERENCES spec (id) ON DELETE RESTRICT,
    FOREIGN KEY (runner_id) REFERENCES runner (id) ON DELETE RESTRICT
);
-- The new table takes over the highest ID that was ever given, which no row shows once its job is
-- deleted, so that no ID is given again.
INSERT INTO sqlite_sequence (name, seq)
SELECT 'up_job', seq
FROM sqlite_sequence
WHERE name = 'job';
INSERT INTO up_job(
        id,
        uuid,
        organization_id,
        project_id,
        report_id,
        source_ip,
        spec_id,
        config,
        timeout,
        priority,
        status,
        error,
        runner_id,
        claimed,
        started,
        completed,
        last_heartbeat,
        last_billed_minute,
        processing_tries,
        created,
        modified
    )
SELECT id,
    uuid,
    organization_id,
    project_id,
    report_id,
    source_ip,
    spec_id,
    config,
    timeout,
    priority,
    status,
    error,
    runner_id,
    claimed,
    started,
    completed,
    last_heartbeat,
    last_billed_minute,
    processing_tries,
    created,
    modified
FROM job
ORDER BY id;
DROP TABLE job;
ALTER TABLE up_job
    RENAME TO job;
CREATE UNIQUE INDEX index_job_uuid ON job(uuid);
CREATE INDEX index_job_pending ON job(status, priority DESC, created ASC)
WHERE status = 0;
CREATE INDEX index_job_org_in_flight ON job(organization_id)
WHERE status = 1
    OR status = 2;
CREATE INDEX index_job_source_ip_in_flight ON job(source_ip)
WHERE status = 1
    OR status = 2;
CREATE INDEX index_job_in_flight ON job(status)
WHERE status = 1
    OR status = 2
    OR status = 7;
CREATE INDEX index_job_runner_id ON job(runner_id);
CREATE INDEX index_job_spec_id ON job(spec_id);
CREATE INDEX index_job_report_id ON job(report_id);
CREATE INDEX index_job_completed ON job(status)
WHERE status = 3;
CREATE INDEX index_job_project_created ON job(project_id, created, id);
CREATE INDEX index_job_project_status_created ON job(project_id, status, created, id);
CREATE INDEX index_job_organization ON job(organization_id);
PRAGMA foreign_keys = on;
