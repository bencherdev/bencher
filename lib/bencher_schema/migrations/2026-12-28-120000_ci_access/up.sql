CREATE TABLE ci_access (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    issuer TEXT NOT NULL,
    repository_id BIGINT NOT NULL,
    owner_id BIGINT NOT NULL,
    full_name TEXT NOT NULL,
    proved BIGINT,
    created BIGINT NOT NULL,
    last_used BIGINT,
    ended BIGINT,
    end_reason INTEGER,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (user_id) REFERENCES user (id),
    CHECK ((ended IS NULL) = (end_reason IS NULL))
);
-- A project has at most one access that has not ended.
CREATE UNIQUE INDEX index_ci_access_live ON ci_access(project_id)
WHERE ended IS NULL;
CREATE INDEX index_ci_access_project ON ci_access(project_id, created);
CREATE INDEX index_ci_access_user ON ci_access(user_id);
CREATE INDEX index_ci_access_repository ON ci_access(repository_id);
-- A repository whose ID nobody knows is found by its name, without regard to case.
CREATE INDEX index_ci_access_full_name ON ci_access(lower(full_name));
CREATE TABLE ci_token (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    ci_access_id INTEGER NOT NULL,
    token_hash TEXT NOT NULL,
    pull_request BIGINT,
    created BIGINT NOT NULL,
    expiration BIGINT NOT NULL,
    FOREIGN KEY (ci_access_id) REFERENCES ci_access (id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX index_ci_token_hash ON ci_token(token_hash);
CREATE INDEX index_ci_token_access ON ci_token(ci_access_id);
