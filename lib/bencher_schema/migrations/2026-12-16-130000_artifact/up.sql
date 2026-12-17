-- One row per output file a report stores. The bytes are content addressed per project, and a
-- row that is not evicted holds them. `job_execution_id` names the execution of a remote job
-- that uploaded the file, and is null for a local run.
CREATE TABLE artifact (
    id INTEGER PRIMARY KEY NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    report_id INTEGER NOT NULL,
    job_execution_id INTEGER,
    iteration INTEGER NOT NULL CHECK (iteration >= 0),
    path TEXT NOT NULL,
    kind TEXT NOT NULL,
    digest TEXT NOT NULL,
    size BIGINT NOT NULL CHECK (size >= 0),
    created BIGINT NOT NULL,
    evicted BIGINT,
    FOREIGN KEY (report_id) REFERENCES report (id) ON DELETE CASCADE,
    FOREIGN KEY (job_execution_id) REFERENCES job_execution (id) ON DELETE SET NULL
);
CREATE INDEX index_artifact_report_id ON artifact(report_id);
CREATE INDEX index_artifact_job_execution_id ON artifact(job_execution_id);
CREATE INDEX index_artifact_digest ON artifact(digest);
CREATE INDEX index_artifact_held ON artifact(created) WHERE evicted IS NULL;
