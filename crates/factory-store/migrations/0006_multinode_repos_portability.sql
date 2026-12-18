-- RFC-006 Phase 2: Multi-Node Portable Repository Paths & Per-Node Path Overrides.

ALTER TABLE repositories ADD COLUMN git_url TEXT;
ALTER TABLE repositories ADD COLUMN rel_path TEXT;
ALTER TABLE nodes ADD COLUMN projects_root TEXT;

CREATE TABLE IF NOT EXISTS node_project_roots (
    node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    root_path TEXT NOT NULL,
    PRIMARY KEY (node_id, project_id)
);

CREATE TABLE IF NOT EXISTS node_repo_overrides (
    node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    repo_path TEXT NOT NULL,
    PRIMARY KEY (node_id, repo_id)
);
