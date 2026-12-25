-- The runner minutes billed to each organization, one row each time a job's new minutes are billed.
CREATE TABLE runner_minute (
    id INTEGER PRIMARY KEY NOT NULL,
    organization_id INTEGER NOT NULL,
    minutes INTEGER NOT NULL CHECK (minutes > 0),
    created BIGINT NOT NULL,
    FOREIGN KEY (organization_id) REFERENCES organization (id) ON DELETE CASCADE
);
-- A job so far keeps only its total, so its minutes all take the time it was last known to run.
INSERT INTO runner_minute (organization_id, minutes, created)
SELECT organization_id,
    last_billed_minute,
    COALESCE(completed, last_heartbeat, started, created)
FROM job
WHERE last_billed_minute > 0;
CREATE INDEX index_runner_minute_organization_created_minutes
ON runner_minute(organization_id, created, minutes);
