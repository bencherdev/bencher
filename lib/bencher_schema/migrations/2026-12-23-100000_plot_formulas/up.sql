-- A plot holds its formulas, as a JSON list, in place of its measures.
-- Each measure of an existing plot becomes the formula that is only that measure, in the same order.
PRAGMA foreign_keys = off;

CREATE TABLE up_plot (
    id INTEGER PRIMARY KEY NOT NULL,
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

INSERT INTO up_plot(
        id,
        uuid,
        project_id,
        rank,
        title,
        lower_value,
        upper_value,
        lower_boundary,
        upper_boundary,
        x_axis,
        y_axis,
        points,
        layout,
        window,
        parameters,
        formulas,
        metrics,
        hidden,
        focus,
        created,
        modified
    )
SELECT id,
    uuid,
    project_id,
    rank,
    title,
    lower_value,
    upper_value,
    lower_boundary,
    upper_boundary,
    x_axis,
    y_axis,
    points,
    layout,
    window,
    parameters,
    (
        SELECT json_group_array(
                json_object(
                    'expression', 'm',
                    'variables', json_object('m', json_object('measure', measure.uuid))
                )
                ORDER BY plot_measure.rank, plot_measure.measure_id
            )
        FROM plot_measure
            JOIN measure ON measure.id = plot_measure.measure_id
        WHERE plot_measure.plot_id = plot.id
    ),
    metrics,
    hidden,
    focus,
    created,
    modified
FROM plot;

DROP TABLE plot_measure;

DROP TABLE plot;

ALTER TABLE up_plot
    RENAME TO plot;

CREATE INDEX index_plot_project_created ON plot(project_id, created);

PRAGMA foreign_keys = on;
