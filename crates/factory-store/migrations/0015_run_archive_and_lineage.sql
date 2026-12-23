-- PR 3 (#28): DONE-column Run archiving (`archived_at_ms`) and immutable Resubmit lineage (`parent_run_id`).

ALTER TABLE runs ADD COLUMN archived_at_ms INTEGER;
ALTER TABLE runs ADD COLUMN parent_run_id TEXT REFERENCES runs(id) ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS idx_runs_parent_run_id ON runs(parent_run_id);
CREATE INDEX IF NOT EXISTS idx_runs_archived_at_ms ON runs(archived_at_ms);
