PRAGMA foreign_keys = off;
CREATE TABLE up_user (
    id INTEGER PRIMARY KEY NOT NULL,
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
