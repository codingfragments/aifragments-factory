-- Phase C: Logical NodeGroups (shared harness allowlist policies), Run-level `node_group_id`
-- policy retention, and declarative Persona -> Harness automatic fallback rules evaluated ahead of
-- the `HarnessSelection` human gate.
CREATE TABLE IF NOT EXISTS node_groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    group_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS harness_fallback_rules (
    id TEXT PRIMARY KEY,
    priority INTEGER NOT NULL DEFAULT 100,
    rule_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

ALTER TABLE runs ADD COLUMN node_group_id TEXT;
