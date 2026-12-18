-- Migration 0008: Persistent incremental sync cursors for vendor-neutral external tracker plugins (RFC-006 Phase 4/5).

CREATE TABLE IF NOT EXISTS tracker_sync_cursors (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    plugin_id TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    cursor_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, plugin_id, scope_key)
);
