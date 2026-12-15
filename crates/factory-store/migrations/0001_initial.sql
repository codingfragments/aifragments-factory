-- Initial schema for aifragments-factory Coordinator (RFC-003).

CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    workflow_id TEXT NOT NULL,
    memory_root TEXT NOT NULL,
    trust_project_pi INTEGER NOT NULL DEFAULT 0,
    strict_arch_blocking INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS repositories (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    local_path TEXT NOT NULL,
    default_branch TEXT NOT NULL,
    arch_role TEXT NOT NULL,
    UNIQUE(project_id, slug)
);

CREATE TABLE IF NOT EXISTS nodes (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    transport_kind TEXT NOT NULL,
    mux_kind TEXT NOT NULL,
    ssh_host TEXT,
    work_root TEXT NOT NULL,
    health_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS personas (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    persona_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS requirements (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    target_repos_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    created_at_ms INTEGER NOT NULL,
    UNIQUE(project_id, slug)
);

CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,
    requirement_id TEXT NOT NULL REFERENCES requirements(id) ON DELETE CASCADE,
    workflow_id TEXT NOT NULL,
    workflow_yaml TEXT NOT NULL,
    status TEXT NOT NULL,
    current_stage TEXT NOT NULL,
    workspace_json TEXT NOT NULL,
    pr_set_json TEXT NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_runs_requirement_id ON runs(requirement_id);
CREATE INDEX IF NOT EXISTS idx_runs_status ON runs(status);

CREATE TABLE IF NOT EXISTS stage_attempts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    stage_id TEXT NOT NULL,
    attempt_no INTEGER NOT NULL CHECK(attempt_no >= 1),
    parent_attempt_id TEXT,
    transition_reason TEXT,
    node_id TEXT NOT NULL REFERENCES nodes(id),
    persona_id TEXT NOT NULL,
    mux_handle_json TEXT,
    last_event_offset INTEGER NOT NULL DEFAULT 0 CHECK(last_event_offset >= 0),
    status TEXT NOT NULL,
    verdict TEXT,
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    UNIQUE(run_id, id),
    UNIQUE(run_id, stage_id, attempt_no),
    FOREIGN KEY (run_id, parent_attempt_id) REFERENCES stage_attempts(run_id, id) ON DELETE RESTRICT
);

CREATE INDEX IF NOT EXISTS idx_stage_attempts_run_id ON stage_attempts(run_id);

CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY,
    attempt_id TEXT NOT NULL REFERENCES stage_attempts(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_artifacts_attempt_id ON artifacts(attempt_id);

CREATE TABLE IF NOT EXISTS gates (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    gate_type TEXT NOT NULL,
    status TEXT NOT NULL,
    request_json TEXT NOT NULL,
    response_json TEXT,
    created_at_ms INTEGER NOT NULL,
    resolved_at_ms INTEGER,
    FOREIGN KEY (run_id, attempt_id) REFERENCES stage_attempts(run_id, id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_gates_run_status ON gates(run_id, status);

CREATE TABLE IF NOT EXISTS telemetry_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    source_offset INTEGER NOT NULL CHECK(source_offset >= 0),
    event_index INTEGER NOT NULL CHECK(event_index >= 0),
    event_kind TEXT NOT NULL,
    event_json TEXT NOT NULL,
    ts_ms INTEGER NOT NULL,
    UNIQUE(attempt_id, source_offset, event_index),
    FOREIGN KEY (run_id, attempt_id) REFERENCES stage_attempts(run_id, id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_telemetry_events_run_id ON telemetry_events(run_id, ts_ms);

CREATE TABLE IF NOT EXISTS memory_docs (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    layer TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    content_sha256 TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    title,
    body,
    rel_path,
    content='memory_docs',
    content_rowid='rowid'
);

CREATE TRIGGER IF NOT EXISTS memory_docs_ai AFTER INSERT ON memory_docs BEGIN
    INSERT INTO memory_fts(rowid, title, body, rel_path)
    VALUES (new.rowid, new.title, new.body, new.rel_path);
END;

CREATE TRIGGER IF NOT EXISTS memory_docs_ad AFTER DELETE ON memory_docs BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, title, body, rel_path)
    VALUES ('delete', old.rowid, old.title, old.body, old.rel_path);
END;

CREATE TRIGGER IF NOT EXISTS memory_docs_au AFTER UPDATE ON memory_docs BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, title, body, rel_path)
    VALUES ('delete', old.rowid, old.title, old.body, old.rel_path);
    INSERT INTO memory_fts(rowid, title, body, rel_path)
    VALUES (new.rowid, new.title, new.body, new.rel_path);
END;

CREATE TABLE IF NOT EXISTS memory_proposals (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    target_layer TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    target_path TEXT NOT NULL,
    rationale TEXT NOT NULL,
    diff_markdown TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS plugins (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    builtin INTEGER NOT NULL DEFAULT 0,
    capabilities_json TEXT NOT NULL,
    status TEXT NOT NULL,
    message TEXT
);

CREATE TABLE IF NOT EXISTS feedback_items (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    notes TEXT NOT NULL,
    route TEXT NOT NULL,
    project_id TEXT,
    run_id TEXT,
    stage_id TEXT,
    screenshot_path TEXT,
    status TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_feedback_items_status ON feedback_items(status, created_at_ms);
