-- Phase A: Global Factory Default Harness, Run-level (node_id, harness_id) binding,
-- per-StageAttempt executed harness_id, and Requirement preferred_harness_id.
CREATE TABLE IF NOT EXISTS factory_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

ALTER TABLE runs ADD COLUMN harness_id TEXT NOT NULL DEFAULT 'pi-plain';
ALTER TABLE runs ADD COLUMN node_id TEXT NOT NULL DEFAULT 'local';
ALTER TABLE stage_attempts ADD COLUMN harness_id TEXT;
ALTER TABLE requirements ADD COLUMN preferred_harness_id TEXT;

-- Backfill existing Runs from their Project's configured default harness (if any) and earliest
-- recorded StageAttempt node_id so upgrades never silently rebind live runs to `pi-plain` / `local`.
UPDATE runs
SET harness_id = COALESCE(
    (SELECT p.default_harness_id
     FROM requirements req
     JOIN projects p ON p.id = req.project_id
     WHERE req.id = runs.requirement_id
       AND p.default_harness_id IS NOT NULL
       AND TRIM(p.default_harness_id) != ''),
    'pi-plain'
);

UPDATE runs
SET node_id = COALESCE(
    (SELECT a.node_id
     FROM stage_attempts a
     WHERE a.run_id = runs.id
       AND a.node_id IS NOT NULL
       AND TRIM(a.node_id) != ''
     ORDER BY a.started_at_ms ASC, a.rowid ASC
     LIMIT 1),
    'local'
);
