-- Nothing to do: this puts back no column and no table. The two migrations that the up undoes are not
-- in this server, so it could not record them as run, and could then revert no migration before them.
-- The later server that has them runs them itself.
SELECT 1;
