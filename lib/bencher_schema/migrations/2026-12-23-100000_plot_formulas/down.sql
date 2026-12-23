-- A plot holds its measures again, in the order of its formulas.
-- A formula that is only a measure becomes that measure: it loses its name, and one that read a
-- single metric draws every metric. Every other formula goes, and so does one whose measure is gone.
PRAGMA foreign_keys = off;

CREATE TABLE down_plot (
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
    metrics TEXT,
    hidden TEXT,
    focus TEXT,
    created BIGINT NOT NULL,
    modified BIGINT NOT NULL,
    FOREIGN KEY (project_id) REFERENCES project (id) ON DELETE CASCADE
);

INSERT INTO down_plot(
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
    metrics,
    hidden,
    focus,
    created,
    modified
FROM plot;

CREATE TABLE plot_measure (
    plot_id INTEGER NOT NULL,
    measure_id INTEGER NOT NULL,
    rank BIGINT NOT NULL,
    FOREIGN KEY (plot_id) REFERENCES plot (id) ON DELETE CASCADE,
    FOREIGN KEY (measure_id) REFERENCES measure (id) ON DELETE CASCADE,
    PRIMARY KEY (plot_id, measure_id)
);

WITH only_measure(plot_id, measure_id, place) AS (
    SELECT plot.id,
        measure.id,
        MIN(formula.key)
    FROM plot,
        json_each(plot.formulas) AS formula,
        json_each(formula.value, '$.variables') AS variable
        JOIN measure ON measure.uuid = json_extract(variable.value, '$.measure')
            AND measure.project_id = plot.project_id
    WHERE variable.key = trim(
            json_extract(formula.value, '$.expression'),
            -- Every space that an expression may hold.
            '()' || char(
                9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197, 8198,
                8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288
            )
        )
    GROUP BY plot.id,
        measure.id
)
INSERT INTO plot_measure(plot_id, measure_id, rank)
SELECT plot_id,
    measure_id,
    -- The even spacing that a new plot gives the ranks of its measures.
    ROW_NUMBER() OVER (PARTITION BY plot_id ORDER BY place)
        * (9223372036854775807 / (COUNT(*) OVER (PARTITION BY plot_id) + 1))
FROM only_measure;

DROP TABLE plot;

ALTER TABLE down_plot
    RENAME TO plot;

CREATE INDEX index_plot_project_created ON plot(project_id, created);
CREATE INDEX index_plot_measure_measure ON plot_measure(measure_id);

PRAGMA foreign_keys = on;
