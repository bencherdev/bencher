PRAGMA foreign_keys = off;
CREATE TABLE down_plan (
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
-- The copy alone would start the new table from the highest id copied, not the highest ever given.
INSERT INTO sqlite_sequence (name, seq)
SELECT 'down_plan', seq
FROM sqlite_sequence
WHERE name = 'plan';
INSERT INTO down_plan(
        id,
        organization_id,
        metered_plan,
        licensed_plan,
        license,
        created,
        modified
    )
SELECT id,
    organization_id,
    metered_plan,
    licensed_plan,
    license,
    created,
    modified
FROM plan
ORDER BY id;
DROP TABLE plan;
ALTER TABLE down_plan
    RENAME TO plan;
PRAGMA foreign_keys = on;
