CREATE TABLE up_project_setup (
    project_id INTEGER PRIMARY KEY NOT NULL,
    repository TEXT,
    repository_url TEXT,
    repository_id BIGINT,
    default_branch TEXT,
    directory TEXT,
    push BOOLEAN,
    agent TEXT,
    user_id INTEGER NOT NULL,
    grant_id INTEGER,
    project_key_id INTEGER,
    key_used BIGINT,
    wanted TEXT,
    install_requested BIGINT,
    installed BIGINT,
    started BIGINT NOT NULL,
    approved BIGINT NOT NULL,
    last_request BIGINT,
    refusal TEXT,
    baseline BIGINT,
    baseline_report_id INTEGER,
    checked BIGINT,
    checked_report_id INTEGER,
    closed BIGINT,
    closed_by INTEGER,
    modified BIGINT NOT NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (user_id) REFERENCES user (id),
    FOREIGN KEY (grant_id) REFERENCES oauth_grant (id) ON DELETE SET NULL,
    FOREIGN KEY (project_key_id) REFERENCES project_key (id) ON DELETE SET NULL,
    FOREIGN KEY (baseline_report_id) REFERENCES report (id) ON DELETE SET NULL,
    FOREIGN KEY (checked_report_id) REFERENCES report (id) ON DELETE SET NULL,
    FOREIGN KEY (closed_by) REFERENCES user (id),
    CHECK ((closed IS NULL) = (closed_by IS NULL))
);
INSERT INTO up_project_setup(
        project_id,
        repository,
        repository_url,
        default_branch,
        directory,
        push,
        agent,
        user_id,
        grant_id,
        wanted,
        install_requested,
        installed,
        started,
        approved,
        modified
    )
SELECT project_id,
    repository,
    repository_url,
    default_branch,
    directory,
    push,
    agent,
    user_id,
    grant_id,
    wanted,
    install_requested,
    installed,
    approved,
    approved,
    modified
FROM project_setup;
-- No table refers to this one, so the drop deletes no other row.
DROP TABLE project_setup;
ALTER TABLE up_project_setup
    RENAME TO project_setup;
CREATE INDEX index_project_setup_user ON project_setup(user_id);
CREATE INDEX index_project_setup_grant ON project_setup(grant_id);
CREATE INDEX index_project_setup_repository ON project_setup(repository);
CREATE INDEX index_project_setup_repository_url ON project_setup(lower(repository_url));
CREATE INDEX index_project_setup_repository_id ON project_setup(repository_id);
CREATE INDEX index_project_setup_project_key ON project_setup(project_key_id);
CREATE INDEX index_project_setup_baseline_report ON project_setup(baseline_report_id);
CREATE INDEX index_project_setup_checked_report ON project_setup(checked_report_id);
CREATE INDEX index_project_setup_closed_by ON project_setup(closed_by);
