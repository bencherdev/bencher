-- One row per level of usage, its mark, that an organization reached in a billing period.
-- `kind`: 0 active Benchmark Series, 1 bare metal.
-- `mark` is a count of series, or whole cents of bare metal.
-- `facts` is what the email says, as it was when the usage reached the mark.
CREATE TABLE usage_alert (
    id INTEGER PRIMARY KEY NOT NULL,
    organization_id INTEGER NOT NULL,
    kind INTEGER NOT NULL,
    period_start BIGINT NOT NULL,
    period_end BIGINT NOT NULL,
    mark BIGINT NOT NULL,
    facts TEXT NOT NULL,
    created BIGINT NOT NULL,
    FOREIGN KEY (organization_id) REFERENCES organization (id) ON DELETE CASCADE,
    UNIQUE(organization_id, kind, period_start, mark)
);
-- The emails still to send, one row per alert and recipient, deleted once its send is settled.
-- A row's id is never given again, so the end of a send never deletes a later row that took the
-- id of one deleted, with its user or its organization, during the send.
CREATE TABLE usage_alert_email (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    usage_alert_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    FOREIGN KEY (usage_alert_id) REFERENCES usage_alert (id) ON DELETE CASCADE,
    FOREIGN KEY (user_id) REFERENCES user (id) ON DELETE CASCADE,
    UNIQUE(usage_alert_id, user_id)
);
CREATE INDEX index_usage_alert_email_user ON usage_alert_email(user_id);
