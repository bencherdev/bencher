-- The reports of a project in the order of their list. The other columns are those that say whether a
-- list holds a report and which run it is of, so that a list and its count read no other report.
CREATE INDEX index_report_project_order ON report(
    project_id,
    start_time,
    end_time,
    created,
    head_id,
    testbed_id,
    version_id,
    adapter
);
