PRAGMA foreign_keys = off;
-- The server reads a row's id in one transaction and writes by it in a later one. A plain
-- `INTEGER PRIMARY KEY` gives the highest deleted id to the next row, so an id held past its row's
-- delete could name another row. An `AUTOINCREMENT` key never gives an id again, so a held id names
-- its own row or none. These are the tables whose ids the server holds so, and a later rebuild of
-- one of them keeps the keyword. Every row keeps its id.
--
-- The 2 largest tables whose ids are held keep their plain keys, since one check in code is
-- enough for each. Only a start point holds an id of `head_version`, and the transaction that
-- writes the id finds the row by its head and its version too. Only a report's delete holds ids of
-- `report_benchmark`, and it finds the rows by their report too. The ids of a head, a version, and
-- a report are never given again.
--
-- `INSERT INTO ... SELECT *` between tables with the same columns copies the rows and the indexes of
-- the UNIQUE constraints without decoding them, which a list of columns would not.

-- A drop deletes its rows while foreign keys are on, which cascades to their children, and the
-- pragma above does nothing inside the transaction that a migration runs in. This check fails the
-- migration there, before the first drop.
CREATE TEMP TABLE foreign_keys_off (
    enforced INTEGER NOT NULL,
    CONSTRAINT foreign_keys_must_be_off CHECK (enforced = 0)
);
INSERT INTO foreign_keys_off SELECT foreign_keys FROM pragma_foreign_keys;
DROP TABLE foreign_keys_off;
-- organization
CREATE TABLE up_organization (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    license TEXT UNIQUE,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    deleted BIGINT
);
INSERT INTO up_organization SELECT * FROM organization;
DROP TABLE organization;
ALTER TABLE up_organization
    RENAME TO organization;
CREATE INDEX index_organization_not_deleted ON organization(id) WHERE deleted IS NULL;
-- user
CREATE TABLE up_user (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL UNIQUE,
    email_verified BIGINT,
    time_zone TEXT NOT NULL,
    digest INTEGER NOT NULL,
    digest_hour INTEGER NOT NULL,
    digest_through BIGINT NOT NULL,
    admin BOOLEAN NOT NULL,
    locked BOOLEAN NOT NULL,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL
);
INSERT INTO up_user SELECT * FROM user;
DROP TABLE user;
ALTER TABLE up_user
    RENAME TO user;
-- token
CREATE TABLE up_token (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    user_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    jwt_hash TEXT NOT NULL,
    creation BIGINT NOT NULL,
    expiration BIGINT NOT NULL,
    last_used BIGINT,
    revoked BIGINT,
    FOREIGN KEY (user_id) REFERENCES user (id)
);
INSERT INTO up_token SELECT * FROM token;
DROP TABLE token;
ALTER TABLE up_token
    RENAME TO token;
CREATE UNIQUE INDEX index_token_jwt_hash ON token(jwt_hash);
CREATE INDEX index_token_user_id ON token(user_id);
-- user_key
CREATE TABLE up_user_key (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    user_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL,
    creation BIGINT NOT NULL,
    expiration BIGINT NOT NULL,
    revoked BIGINT,
    FOREIGN KEY (user_id) REFERENCES user (id) ON DELETE CASCADE
);
INSERT INTO up_user_key SELECT * FROM user_key;
DROP TABLE user_key;
ALTER TABLE up_user_key
    RENAME TO user_key;
CREATE UNIQUE INDEX index_user_key_hash ON user_key(key_hash);
CREATE INDEX index_user_key_user_id ON user_key(user_id);
-- session
CREATE TABLE up_session (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    user_id INTEGER NOT NULL,
    token_hash TEXT NOT NULL,
    method INTEGER NOT NULL,
    device TEXT,
    created BIGINT NOT NULL,
    proved BIGINT NOT NULL,
    last_used BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES user (id) ON DELETE CASCADE
);
INSERT INTO up_session SELECT * FROM session;
DROP TABLE session;
ALTER TABLE up_session
    RENAME TO session;
CREATE UNIQUE INDEX index_session_token_hash ON session(token_hash);
CREATE INDEX index_session_user_id ON session(user_id);
-- invite
CREATE TABLE up_invite (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    organization_id INTEGER NOT NULL,
    email TEXT NOT NULL,
    role TEXT NOT NULL,
    inviter_id INTEGER NOT NULL,
    secret_hash TEXT NOT NULL,
    created BIGINT NOT NULL,
    expiration BIGINT NOT NULL,
    FOREIGN KEY (organization_id) REFERENCES organization (id) ON DELETE CASCADE,
    FOREIGN KEY (inviter_id) REFERENCES user (id) ON DELETE CASCADE,
    UNIQUE(organization_id, email)
);
INSERT INTO up_invite SELECT * FROM invite;
DROP TABLE invite;
ALTER TABLE up_invite
    RENAME TO invite;
CREATE UNIQUE INDEX index_invite_secret_hash ON invite(secret_hash);
CREATE INDEX index_invite_inviter_id ON invite(inviter_id);
-- pending_sign_in
CREATE TABLE up_pending_sign_in (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    session_id INTEGER,
    email TEXT NOT NULL,
    binding_hash TEXT NOT NULL,
    code_hash TEXT NOT NULL,
    link_hash TEXT NOT NULL,
    tries INTEGER NOT NULL,
    invite_id INTEGER,
    claim TEXT,
    plan TEXT,
    authorization TEXT,
    pin_provider INTEGER,
    pin_account TEXT,
    pin_handle TEXT,
    created BIGINT NOT NULL,
    expiration BIGINT NOT NULL,
    FOREIGN KEY (session_id) REFERENCES session (id) ON DELETE CASCADE,
    FOREIGN KEY (invite_id) REFERENCES invite (id) ON DELETE SET NULL
);
INSERT INTO up_pending_sign_in SELECT * FROM pending_sign_in;
DROP TABLE pending_sign_in;
ALTER TABLE up_pending_sign_in
    RENAME TO pending_sign_in;
CREATE UNIQUE INDEX index_pending_sign_in_binding_hash ON pending_sign_in(binding_hash);
CREATE UNIQUE INDEX index_pending_sign_in_link_hash ON pending_sign_in(link_hash);
CREATE INDEX index_pending_sign_in_session_id ON pending_sign_in(session_id);
CREATE INDEX index_pending_sign_in_invite_id ON pending_sign_in(invite_id);
-- oauth_grant
CREATE TABLE up_oauth_grant (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    user_id INTEGER NOT NULL,
    user_key_id INTEGER,
    client_id TEXT NOT NULL,
    client_name TEXT NOT NULL,
    device TEXT,
    scope TEXT NOT NULL,
    resource TEXT NOT NULL,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    expiration BIGINT NOT NULL,
    revoked BIGINT,
    FOREIGN KEY (user_id) REFERENCES user (id) ON DELETE CASCADE,
    FOREIGN KEY (user_key_id) REFERENCES user_key (id) ON DELETE CASCADE
);
INSERT INTO up_oauth_grant SELECT * FROM oauth_grant;
DROP TABLE oauth_grant;
ALTER TABLE up_oauth_grant
    RENAME TO oauth_grant;
CREATE INDEX index_oauth_grant_user_id ON oauth_grant(user_id);
CREATE INDEX index_oauth_grant_user_key_id ON oauth_grant(user_key_id);
-- plan
CREATE TABLE up_plan (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    organization_id INTEGER NOT NULL UNIQUE,
    metered_plan TEXT UNIQUE,
    licensed_plan TEXT UNIQUE,
    license TEXT UNIQUE,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    constraint only_one_plan check (
        metered_plan is not null
        or licensed_plan is not null
        and not (
            metered_plan is not null
            and licensed_plan is not null
        )
    ),
    constraint metered_plan_no_license check (
        not (
            metered_plan is not null
            and license is not null
        )
    ),
    constraint licensed_plan_has_license check (
        not (
            licensed_plan is not null
            and license is null
        )
    )
);
INSERT INTO up_plan SELECT * FROM plan;
DROP TABLE plan;
ALTER TABLE up_plan
    RENAME TO plan;
-- spec
CREATE TABLE up_spec (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    os TEXT NOT NULL,
    architecture TEXT NOT NULL,
    sandbox TEXT,
    cpu INTEGER NOT NULL CHECK (cpu > 0),
    memory BIGINT NOT NULL CHECK (memory > 0),
    disk BIGINT NOT NULL CHECK (disk > 0),
    network BOOLEAN NOT NULL DEFAULT 0,
    fallback BIGINT,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    archived BIGINT
);
INSERT INTO up_spec SELECT * FROM spec;
DROP TABLE spec;
ALTER TABLE up_spec
    RENAME TO spec;
CREATE TRIGGER enforce_single_fallback_insert
BEFORE INSERT ON spec
WHEN NEW.fallback IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'only one spec can be the fallback')
    WHERE EXISTS (SELECT 1 FROM spec WHERE fallback IS NOT NULL);
END;
CREATE TRIGGER enforce_single_fallback_update
BEFORE UPDATE OF fallback ON spec
WHEN NEW.fallback IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'only one spec can be the fallback')
    WHERE EXISTS (SELECT 1 FROM spec WHERE fallback IS NOT NULL AND id != NEW.id);
END;
-- runner
CREATE TABLE up_runner (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    key_hash TEXT NOT NULL,
    last_heartbeat BIGINT,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    archived BIGINT
);
INSERT INTO up_runner SELECT * FROM runner;
DROP TABLE runner;
ALTER TABLE up_runner
    RENAME TO runner;
CREATE UNIQUE INDEX index_runner_key_hash ON runner(key_hash);
-- project
CREATE TABLE up_project (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    organization_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    url TEXT,
    visibility INTEGER NOT NULL,
    bmf_version INTEGER NOT NULL DEFAULT 0,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    deleted BIGINT,
    FOREIGN KEY (organization_id) REFERENCES organization (id) ON DELETE CASCADE,
    UNIQUE(organization_id, name)
);
INSERT INTO up_project SELECT * FROM project;
DROP TABLE project;
ALTER TABLE up_project
    RENAME TO project;
CREATE INDEX index_project_organization_created ON project(organization_id, created);
CREATE INDEX index_project_not_deleted ON project(id) WHERE deleted IS NULL;
-- project_key
CREATE TABLE up_project_key (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    creator_id INTEGER,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL,
    creation BIGINT NOT NULL,
    expiration BIGINT NOT NULL,
    revoked BIGINT,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (creator_id) REFERENCES user (id) ON DELETE SET NULL
);
INSERT INTO up_project_key SELECT * FROM project_key;
DROP TABLE project_key;
ALTER TABLE up_project_key
    RENAME TO project_key;
CREATE UNIQUE INDEX index_project_key_hash ON project_key(key_hash);
CREATE INDEX index_project_key_project_id ON project_key(project_id);
CREATE INDEX index_project_key_creator ON project_key(creator_id);
-- branch
CREATE TABLE up_branch (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    head_id INTEGER,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    archived BIGINT,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (head_id) REFERENCES head (id),
    UNIQUE(project_id, name),
    UNIQUE(project_id, slug)
);
INSERT INTO up_branch SELECT * FROM branch;
DROP TABLE branch;
ALTER TABLE up_branch
    RENAME TO branch;
CREATE INDEX index_branch_head ON branch(uuid, project_id, head_id);
CREATE INDEX index_branch_project_created ON branch(project_id, created);
CREATE INDEX index_branch_head_id ON branch(head_id);
-- head
CREATE TABLE up_head (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    branch_id INTEGER NOT NULL,
    start_point_id INTEGER,
    idempotency_key TEXT,
    created BIGINT NOT NULL,
    replaced BIGINT,
    FOREIGN KEY (branch_id) REFERENCES branch (id) ON DELETE CASCADE,
    FOREIGN KEY (start_point_id) REFERENCES head_version (id) ON DELETE
    SET NULL
);
INSERT INTO up_head SELECT * FROM head;
DROP TABLE head;
ALTER TABLE up_head
    RENAME TO head;
CREATE INDEX index_head_branch_created ON head(branch_id, created);
CREATE INDEX index_head_start_point ON head(start_point_id);
CREATE UNIQUE INDEX index_head_idempotency_key ON head(branch_id, idempotency_key)
WHERE idempotency_key IS NOT NULL;
-- version
CREATE TABLE up_version (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    number INTEGER NOT NULL,
    hash TEXT,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE
);
INSERT INTO up_version SELECT * FROM version;
DROP TABLE version;
ALTER TABLE up_version
    RENAME TO version;
CREATE INDEX index_version_project ON version(project_id);
-- testbed
CREATE TABLE up_testbed (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    spec_id INTEGER,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    archived BIGINT,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (spec_id) REFERENCES spec (id) ON DELETE SET NULL,
    UNIQUE(project_id, name),
    UNIQUE(project_id, slug)
);
INSERT INTO up_testbed SELECT * FROM testbed;
DROP TABLE testbed;
ALTER TABLE up_testbed
    RENAME TO testbed;
CREATE INDEX index_testbed_project_created ON testbed(project_id, created);
CREATE INDEX index_testbed_spec ON testbed(spec_id);
-- benchmark
CREATE TABLE up_benchmark (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    archived BIGINT,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    UNIQUE(project_id, name),
    UNIQUE(project_id, slug)
);
INSERT INTO up_benchmark SELECT * FROM benchmark;
DROP TABLE benchmark;
ALTER TABLE up_benchmark
    RENAME TO benchmark;
CREATE INDEX index_benchmark_project_created ON benchmark(project_id, created);
-- variant
CREATE TABLE up_variant (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    benchmark_id INTEGER NOT NULL,
    "parameters" BLOB NOT NULL,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    archived BIGINT,
    FOREIGN KEY (benchmark_id) REFERENCES benchmark (id) ON DELETE CASCADE,
    UNIQUE(benchmark_id, "parameters")
);
INSERT INTO up_variant SELECT * FROM variant;
DROP TABLE variant;
ALTER TABLE up_variant
    RENAME TO variant;
-- measure
CREATE TABLE up_measure (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    units TEXT NOT NULL,
    scale TEXT NOT NULL,
    better INTEGER,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    archived BIGINT,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    UNIQUE(project_id, name),
    UNIQUE(project_id, slug)
);
INSERT INTO up_measure SELECT * FROM measure;
DROP TABLE measure;
ALTER TABLE up_measure
    RENAME TO measure;
CREATE INDEX index_measure_project ON measure(uuid, project_id);
CREATE INDEX index_measure_project_created ON measure(project_id, created);
-- threshold
CREATE TABLE up_threshold (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL,
    project_id INTEGER NOT NULL,
    branch_id INTEGER NOT NULL,
    testbed_id INTEGER NOT NULL,
    parameters BLOB,
    measure_id INTEGER NOT NULL,
    metric TEXT,
    model_id INTEGER,
    changepoint_model_id INTEGER,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (branch_id) REFERENCES branch (id),
    FOREIGN KEY (testbed_id) REFERENCES testbed (id),
    FOREIGN KEY (measure_id) REFERENCES measure (id),
    FOREIGN KEY (model_id) REFERENCES model (id),
    FOREIGN KEY (changepoint_model_id) REFERENCES model (id)
);
INSERT INTO up_threshold SELECT * FROM threshold;
DROP TABLE threshold;
ALTER TABLE up_threshold
    RENAME TO threshold;
CREATE UNIQUE INDEX index_threshold_uuid ON threshold(uuid);
CREATE UNIQUE INDEX index_threshold_dimensions ON threshold(
    branch_id,
    testbed_id,
    COALESCE(parameters, x''),
    measure_id,
    COALESCE(metric, 'value')
);
CREATE INDEX index_threshold_project_created ON threshold(project_id, created);
CREATE INDEX index_threshold_branch ON threshold(branch_id);
CREATE INDEX index_threshold_model ON threshold(model_id);
CREATE INDEX index_threshold_changepoint_model ON threshold(changepoint_model_id);
CREATE INDEX index_threshold_measure ON threshold(measure_id);
CREATE INDEX index_threshold_testbed ON threshold(testbed_id);
-- model
CREATE TABLE up_model (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    threshold_id INTEGER NOT NULL,
    test INTEGER NOT NULL,
    min_sample_size BIGINT,
    max_sample_size BIGINT,
    window BIGINT,
    lower_boundary DOUBLE,
    upper_boundary DOUBLE,
    significance DOUBLE,
    confirmations BIGINT,
    created BIGINT NOT NULL,
    replaced BIGINT,
    FOREIGN KEY (threshold_id) REFERENCES threshold (id) ON DELETE CASCADE
);
INSERT INTO up_model SELECT * FROM model;
DROP TABLE model;
ALTER TABLE up_model
    RENAME TO model;
CREATE INDEX index_model_threshold_created ON model(threshold_id, created);
-- plot
CREATE TABLE up_plot (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    rank BIGINT NOT NULL,
    title TEXT,
    lower_value BOOLEAN NOT NULL,
    upper_value BOOLEAN NOT NULL,
    lower_boundary BOOLEAN NOT NULL,
    upper_boundary BOOLEAN NOT NULL,
    x_axis INTEGER NOT NULL,
    y_axis INTEGER NOT NULL,
    points INTEGER NOT NULL,
    layout INTEGER,
    window BIGINT NOT NULL,
    parameters BLOB,
    formulas TEXT NOT NULL,
    metrics TEXT,
    hidden TEXT,
    focus TEXT,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE
);
INSERT INTO up_plot SELECT * FROM plot;
DROP TABLE plot;
ALTER TABLE up_plot
    RENAME TO plot;
CREATE INDEX index_plot_project_created ON plot(project_id, created);
-- report
CREATE TABLE up_report (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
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
INSERT INTO up_report SELECT * FROM report;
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
-- alert
CREATE TABLE up_alert (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    report_id INTEGER NOT NULL,
    threshold_id INTEGER NOT NULL,
    boundary_id INTEGER NOT NULL,
    boundary_limit BOOLEAN NOT NULL,
    status INTEGER NOT NULL,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (report_id) REFERENCES report (id) ON DELETE CASCADE,
    FOREIGN KEY (threshold_id) REFERENCES threshold (id),
    FOREIGN KEY (boundary_id) REFERENCES boundary (id) ON DELETE CASCADE
);
INSERT INTO up_alert SELECT * FROM alert;
DROP TABLE alert;
ALTER TABLE up_alert
    RENAME TO alert;
CREATE INDEX index_alert_boundary ON alert(boundary_id);
CREATE INDEX index_alert_threshold ON alert(threshold_id);
CREATE INDEX index_alert_project_status_modified ON alert(project_id, status, modified DESC, threshold_id);
CREATE INDEX index_alert_report ON alert(report_id);
CREATE INDEX index_alert_project_created ON alert(project_id, created, report_id, status, threshold_id);
-- changepoint
CREATE TABLE up_changepoint (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    head_id INTEGER NOT NULL,
    testbed_id INTEGER NOT NULL,
    spec_id INTEGER,
    benchmark_id INTEGER NOT NULL,
    variant_id INTEGER NOT NULL,
    measure_id INTEGER NOT NULL,
    metric TEXT NOT NULL,
    version_id INTEGER NOT NULL,
    threshold_id INTEGER NOT NULL,
    model_id INTEGER NOT NULL,
    mean_before DOUBLE NOT NULL,
    mean_after DOUBLE NOT NULL,
    stddev_before DOUBLE NOT NULL,
    stddev_after DOUBLE NOT NULL,
    pvalue DOUBLE NOT NULL,
    tstatistic DOUBLE,
    degrees_of_freedom INTEGER NOT NULL,
    status INTEGER NOT NULL,
    supersedes_id INTEGER,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (head_id) REFERENCES head (id),
    FOREIGN KEY (testbed_id) REFERENCES testbed (id),
    FOREIGN KEY (spec_id) REFERENCES spec (id) ON DELETE SET NULL,
    FOREIGN KEY (benchmark_id) REFERENCES benchmark (id) ON DELETE CASCADE,
    FOREIGN KEY (variant_id) REFERENCES variant (id) ON DELETE CASCADE,
    FOREIGN KEY (measure_id) REFERENCES measure (id),
    FOREIGN KEY (version_id) REFERENCES version (id) ON DELETE CASCADE,
    FOREIGN KEY (threshold_id) REFERENCES threshold (id),
    FOREIGN KEY (model_id) REFERENCES model (id),
    FOREIGN KEY (supersedes_id) REFERENCES changepoint (id) ON DELETE SET NULL
);
INSERT INTO up_changepoint SELECT * FROM changepoint;
DROP TABLE changepoint;
ALTER TABLE up_changepoint
    RENAME TO changepoint;
CREATE INDEX index_changepoint_project_status_modified ON changepoint(project_id, status, modified DESC);
CREATE INDEX index_changepoint_line ON changepoint(head_id, testbed_id, spec_id, benchmark_id, variant_id, measure_id, metric);
CREATE INDEX index_changepoint_testbed ON changepoint(testbed_id);
CREATE INDEX index_changepoint_spec ON changepoint(spec_id);
CREATE INDEX index_changepoint_benchmark ON changepoint(benchmark_id);
CREATE INDEX index_changepoint_variant ON changepoint(variant_id);
CREATE INDEX index_changepoint_measure ON changepoint(measure_id);
CREATE INDEX index_changepoint_version ON changepoint(version_id);
CREATE INDEX index_changepoint_threshold ON changepoint(threshold_id);
CREATE INDEX index_changepoint_model ON changepoint(model_id);
CREATE INDEX index_changepoint_supersedes ON changepoint(supersedes_id);
-- job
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
    runner_id INTEGER,
    claimed BIGINT,
    started BIGINT,
    completed BIGINT,
    last_heartbeat BIGINT,
    last_billed_minute INTEGER,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    FOREIGN KEY (organization_id) REFERENCES organization (id) ON DELETE CASCADE,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    FOREIGN KEY (report_id) REFERENCES report (id) ON DELETE CASCADE,
    FOREIGN KEY (spec_id) REFERENCES spec (id) ON DELETE RESTRICT,
    FOREIGN KEY (runner_id) REFERENCES runner (id) ON DELETE RESTRICT
);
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
-- job_execution
-- `output_size` is the bytes of the execution's stored output. It is null until the execution has its
-- outcome, and for an output stored before the column was.
CREATE TABLE up_job_execution (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    job_id INTEGER NOT NULL,
    report_id INTEGER NOT NULL,
    iteration INTEGER NOT NULL CHECK (iteration >= 0),
    runner_id INTEGER NOT NULL,
    timeout INTEGER NOT NULL CHECK (timeout > 0),
    status INTEGER NOT NULL CHECK (status >= 0),
    output_size BIGINT CHECK (output_size >= 0),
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
PRAGMA foreign_keys = on;
