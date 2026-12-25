-- A measure carries its scale: the steps its values print in besides its own units, as a JSON list.
-- An existing measure takes the default for the exact text of its units, and every other measure takes none.
PRAGMA foreign_keys = off;

CREATE TABLE up_measure (
    id INTEGER PRIMARY KEY NOT NULL,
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

WITH default_scale(units, scale) AS (
    VALUES
    ('nanoseconds (ns)', '[{"factor":1000,"units":"microseconds (µs)"},{"factor":1000000,"units":"milliseconds (ms)"},{"factor":1000000000,"units":"seconds (s)"},{"factor":60000000000,"units":"minutes (m)"},{"factor":3600000000000,"units":"hours (h)"}]'),
    ('seconds (s)', '[{"factor":1e-9,"units":"nanoseconds (ns)"},{"factor":1e-6,"units":"microseconds (µs)"},{"factor":0.001,"units":"milliseconds (ms)"},{"factor":60,"units":"minutes (m)"},{"factor":3600,"units":"hours (h)"}]'),
    ('bytes (B)', '[{"factor":1000,"units":"kilobytes (KB)"},{"factor":1000000,"units":"megabytes (MB)"},{"factor":1000000000,"units":"gigabytes (GB)"},{"factor":1000000000000,"units":"terabytes (TB)"},{"factor":1000000000000000,"units":"petabytes (PB)"}]'),
    ('bytes / second (B/s)', '[{"factor":1000,"units":"kilobytes / second (KB/s)"},{"factor":1000000,"units":"megabytes / second (MB/s)"},{"factor":1000000000,"units":"gigabytes / second (GB/s)"},{"factor":1000000000000,"units":"terabytes / second (TB/s)"},{"factor":1000000000000000,"units":"petabytes / second (PB/s)"}]'),
    ('bits / second (b/s)', '[{"factor":1000,"units":"kilobits / second (Kb/s)"},{"factor":1000000,"units":"megabits / second (Mb/s)"},{"factor":1000000000,"units":"gigabits / second (Gb/s)"},{"factor":1000000000000,"units":"terabits / second (Tb/s)"}]'),
    ('operations / second (ops/s)', '[{"factor":1000,"units":"thousand operations / second (Kops/s)"},{"factor":1000000,"units":"million operations / second (Mops/s)"},{"factor":1000000000,"units":"billion operations / second (Gops/s)"}]'),
    ('characters / second (char/s)', '[{"factor":1000,"units":"thousand characters / second (Kchar/s)"},{"factor":1000000,"units":"million characters / second (Mchar/s)"},{"factor":1000000000,"units":"billion characters / second (Gchar/s)"}]'),
    ('cycles / second (Hz)', '[{"factor":1000,"units":"kilohertz (kHz)"},{"factor":1000000,"units":"megahertz (MHz)"},{"factor":1000000000,"units":"gigahertz (GHz)"}]')
)
INSERT INTO up_measure(
        id,
        uuid,
        project_id,
        name,
        slug,
        units,
        scale,
        better,
        created,
        modified,
        archived
    )
SELECT measure.id,
    measure.uuid,
    measure.project_id,
    measure.name,
    measure.slug,
    measure.units,
    COALESCE(default_scale.scale, '[]'),
    measure.better,
    measure.created,
    measure.modified,
    measure.archived
FROM measure
    LEFT JOIN default_scale ON default_scale.units = measure.units;

DROP TABLE measure;

ALTER TABLE up_measure
    RENAME TO measure;

CREATE INDEX index_measure_project ON measure(uuid, project_id);
CREATE INDEX index_measure_project_created ON measure(project_id, created);

PRAGMA foreign_keys = on;
