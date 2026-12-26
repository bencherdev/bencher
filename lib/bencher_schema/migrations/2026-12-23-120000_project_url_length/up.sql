-- A URL holds at most 2048 bytes, and a longer one no longer reads.
-- It is cleared rather than cut, since a cut URL leads somewhere else.
UPDATE project
SET url = NULL
WHERE length(CAST(url AS BLOB)) > 2048;
