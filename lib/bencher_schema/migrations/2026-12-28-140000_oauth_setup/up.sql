CREATE TABLE oauth_setup (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    -- The UUID of the request, and no foreign key: the 2 rows end by different rules.
    authorization TEXT NOT NULL UNIQUE,
    proposal TEXT NOT NULL,
    listening BIGINT,
    promise INTEGER NOT NULL,
    user_id INTEGER,
    repository TEXT,
    choice TEXT,
    auth_time BIGINT,
    code_expiration BIGINT,
    checkout TEXT,
    checkout_organization TEXT,
    project_id INTEGER,
    redeemed BIGINT,
    denied BIGINT,
    created BIGINT NOT NULL,
    expiration BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES user (id) ON DELETE CASCADE,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE SET NULL
);
CREATE INDEX index_oauth_setup_user ON oauth_setup(user_id);
CREATE INDEX index_oauth_setup_repository ON oauth_setup(repository, user_id);
CREATE INDEX index_oauth_setup_checkout_organization ON oauth_setup(checkout_organization);
CREATE INDEX index_oauth_setup_project ON oauth_setup(project_id);
CREATE INDEX index_oauth_setup_expiration ON oauth_setup(expiration);
CREATE TABLE project_setup (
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
CREATE INDEX index_project_setup_user ON project_setup(user_id);
CREATE INDEX index_project_setup_grant ON project_setup(grant_id);
CREATE INDEX index_project_setup_repository ON project_setup(repository);
-- A linked repository whose ID nobody knows is found by its name, without regard to case.
CREATE INDEX index_linked_repository_full_name ON linked_repository(lower(full_name));
