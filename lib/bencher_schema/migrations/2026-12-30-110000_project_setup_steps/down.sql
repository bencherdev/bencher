CREATE TABLE down_project_setup (
    project_id INTEGER PRIMARY KEY NOT NULL,
    repository TEXT,
    repository_url TEXT,
    default_branch TEXT,
    directory TEXT,
    push BOOLEAN,
    agent TEXT,
    user_id INTEGER NOT NULL,
    grant_id INTEGER,
    wanted TEXT,
    install_requested BIGINT,
    installed BIGINT,
    approved BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (user_id) REFERENCES user (id),
    FOREIGN KEY (grant_id) REFERENCES oauth_grant (id) ON DELETE SET NULL
);
INSERT INTO down_project_setup(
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
    modified
FROM project_setup;
DROP TABLE project_setup;
ALTER TABLE down_project_setup
    RENAME TO project_setup;
CREATE INDEX index_project_setup_user ON project_setup(user_id);
CREATE INDEX index_project_setup_grant ON project_setup(grant_id);
CREATE INDEX index_project_setup_repository ON project_setup(repository);
