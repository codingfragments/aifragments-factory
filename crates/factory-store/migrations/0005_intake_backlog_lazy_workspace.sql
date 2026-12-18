-- RFC-006 Phase 1: Pure Queued Requirement Backlog, External Ref Dedup & Lazy Outer Worktree (workspace_materialized).

ALTER TABLE requirements ADD COLUMN source_plugin TEXT;
ALTER TABLE requirements ADD COLUMN external_id TEXT;
ALTER TABLE requirements ADD COLUMN external_key TEXT;
ALTER TABLE requirements ADD COLUMN external_url TEXT;
ALTER TABLE requirements ADD COLUMN priority TEXT NOT NULL DEFAULT 'normal';
ALTER TABLE requirements ADD COLUMN labels_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE requirements ADD COLUMN preferred_workflow_id TEXT;
ALTER TABLE requirements ADD COLUMN external_metadata_json TEXT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_requirements_external_dedup
    ON requirements (project_id, source_plugin, external_id)
    WHERE source_plugin IS NOT NULL AND external_id IS NOT NULL;

ALTER TABLE runs ADD COLUMN workspace_materialized INTEGER NOT NULL DEFAULT 1;
