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
