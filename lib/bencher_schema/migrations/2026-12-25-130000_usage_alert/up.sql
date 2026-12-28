PRAGMA foreign_keys = off;
-- A drop cascades to the children of its rows while foreign keys are on, so fail before it.
CREATE TEMP TABLE foreign_keys_off (
    enforced INTEGER NOT NULL,
    CONSTRAINT foreign_keys_must_be_off CHECK (enforced = 0)
);
INSERT INTO foreign_keys_off SELECT foreign_keys FROM pragma_foreign_keys;
DROP TABLE foreign_keys_off;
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
    usage_alert INTEGER NOT NULL DEFAULT 0,
    admin BOOLEAN NOT NULL,
    locked BOOLEAN NOT NULL,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL
);
-- The copy alone would start the new table from the highest id copied, not the highest ever given.
INSERT INTO sqlite_sequence (name, seq)
SELECT 'up_user', seq
FROM sqlite_sequence
WHERE name = 'user';
INSERT INTO up_user(
        id,
        uuid,
        name,
        slug,
        email,
        email_verified,
        time_zone,
        digest,
        digest_hour,
        digest_through,
        usage_alert,
        admin,
        locked,
        created,
        modified
    )
SELECT id,
    uuid,
    name,
    slug,
    email,
    email_verified,
    time_zone,
    digest,
    digest_hour,
    digest_through,
    0,
    admin,
    locked,
    created,
    modified
FROM user
ORDER BY id;
DROP TABLE user;
ALTER TABLE up_user
    RENAME TO user;
PRAGMA foreign_keys = on;
