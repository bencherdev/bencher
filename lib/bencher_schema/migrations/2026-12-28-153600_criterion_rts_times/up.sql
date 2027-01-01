-- Lower is better for GC and mutator time per iteration.
UPDATE measure
SET better = 0
WHERE better IS NULL
    AND units = 'nanoseconds (ns)'
    AND slug IN (
        'gc-cpu-time',
        'gc-wall-time',
        'mutator-cpu-time',
        'mutator-wall-time'
    );
