PRAGMA foreign_keys = off;
CREATE TABLE up_plan (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    organization_id INTEGER NOT NULL UNIQUE,
    metered_plan TEXT UNIQUE,
    licensed_plan TEXT UNIQUE,
    license TEXT UNIQUE,
    bare_metal_alert INTEGER NOT NULL DEFAULT 0,
    bare_metal_alert_amount BIGINT,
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
    ),
    constraint bare_metal_alert_has_amount check (
        bare_metal_alert in (0, 1, 2)
        and (bare_metal_alert = 1) = (bare_metal_alert_amount is not null)
        and (
            bare_metal_alert_amount is null
            or bare_metal_alert_amount > 0
        )
    )
);
-- The copy alone would start the new table from the highest id copied, not the highest ever given.
INSERT INTO sqlite_sequence (name, seq)
SELECT 'up_plan', seq
FROM sqlite_sequence
WHERE name = 'plan';
INSERT INTO up_plan(
        id,
        organization_id,
        metered_plan,
        licensed_plan,
        license,
        bare_metal_alert,
        bare_metal_alert_amount,
        created,
        modified
    )
SELECT id,
    organization_id,
    metered_plan,
    licensed_plan,
    license,
    0,
    null,
    created,
    modified
FROM plan
ORDER BY id;
DROP TABLE plan;
ALTER TABLE up_plan
    RENAME TO plan;
PRAGMA foreign_keys = on;
