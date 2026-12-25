-- A measure loses its scale.
PRAGMA foreign_keys = off;

CREATE TABLE down_measure (
    id INTEGER PRIMARY KEY NOT NULL,
    uuid TEXT NOT NULL UNIQUE,
    project_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    units TEXT NOT NULL,
    better INTEGER,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    archived BIGINT,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE,
    UNIQUE(project_id, name),
    UNIQUE(project_id, slug)
);

INSERT INTO down_measure(
        id,
        uuid,
        project_id,
        name,
        slug,
        units,
        better,
        created,
        modified,
        archived
    )
SELECT id,
    uuid,
    project_id,
    name,
    slug,
    units,
    better,
    created,
    modified,
    archived
FROM measure;

DROP TABLE measure;

ALTER TABLE down_measure
    RENAME TO measure;

CREATE INDEX index_measure_project ON measure(uuid, project_id);
CREATE INDEX index_measure_project_created ON measure(project_id, created);

PRAGMA foreign_keys = on;
