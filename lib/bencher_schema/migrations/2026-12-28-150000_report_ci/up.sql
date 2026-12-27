PRAGMA foreign_keys = off;
-- Where a report came from: the CI access that sent it, the web URL of its repository, and the number
-- of its pull request or merge request. A report from before has none of them.
--
-- The pragma above does nothing inside the transaction that a migration runs in, and a drop with
-- foreign keys on deletes the rows of every child table that cascades. This check fails the
-- migration there, before the drop.
CREATE TEMP TABLE foreign_keys_off (
    enforced INTEGER NOT NULL,
    CONSTRAINT foreign_keys_must_be_off CHECK (enforced = 0)
);
INSERT INTO foreign_keys_off SELECT foreign_keys FROM pragma_foreign_keys;
DROP TABLE foreign_keys_off;
CREATE TABLE up_report (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    idempotency_key TEXT,
    user_id INTEGER,
    project_key_id INTEGER,
    ci_access_id INTEGER,
    repository TEXT,
    pull_request BIGINT,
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
    FOREIGN KEY (ci_access_id) REFERENCES ci_access (id) ON DELETE SET NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (head_id) REFERENCES head (id),
    FOREIGN KEY (version_id) REFERENCES version (id),
    FOREIGN KEY (testbed_id) REFERENCES testbed (id),
    FOREIGN KEY (spec_id) REFERENCES spec (id) ON DELETE SET NULL
);
-- The new table goes on from the highest ID that the old one ever gave, so the ID of a deleted
-- report never comes back.
INSERT INTO sqlite_sequence (name, seq)
SELECT 'up_report', seq
FROM sqlite_sequence
WHERE name = 'report';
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
CREATE INDEX index_report_project_order ON report(
    project_id,
    start_time,
    end_time,
    created,
    head_id,
    testbed_id,
    version_id,
    adapter
);
CREATE INDEX index_report_version_testbed ON report(version_id, testbed_id);
CREATE INDEX index_report_spec ON report(spec_id);
CREATE INDEX index_report_head ON report(head_id);
CREATE INDEX index_report_user ON report(user_id);
CREATE INDEX index_report_project_key ON report(project_key_id);
CREATE UNIQUE INDEX index_report_idempotency_key ON report(project_id, idempotency_key)
WHERE idempotency_key IS NOT NULL;
CREATE INDEX index_report_ci_access ON report(ci_access_id);
CREATE INDEX index_report_pull_request ON report(project_id, created)
WHERE pull_request IS NOT NULL;
PRAGMA foreign_keys = on;
