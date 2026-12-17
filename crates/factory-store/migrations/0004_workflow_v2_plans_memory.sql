-- RFC-004 Migration 0004: Workflow v2, First-Class Plans & Changes, Multi-Repo PRs,
-- External Waits & Deduplication Ledger, Task Memory, and Crash-Safe Awareness Journal.
-- Executed under `run_migrations()` outside-transaction FK-off rebuild protocol with RAII restore,
-- pre/post dependent row-count assertions, PRAGMA foreign_key_check, and atomic schema_migrations insert.

ALTER TABLE projects ADD COLUMN trust_project_workflows INTEGER NOT NULL DEFAULT 0;
ALTER TABLE requirements ADD COLUMN workflow_family TEXT NOT NULL DEFAULT 'feature-sdlc';
ALTER TABLE repositories ADD COLUMN in_repo_memory_paths_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE memory_docs ADD COLUMN source_kind TEXT NOT NULL DEFAULT 'factory_repo';

-- 1. Versioned First-Class Plans (at most one `active` per Run)
CREATE TABLE plans (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    version INTEGER NOT NULL CHECK(version >= 1),
    implicit INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    summary TEXT NOT NULL,
    plan_yaml TEXT NOT NULL,
    delivery_override_json TEXT,
    created_at_ms INTEGER NOT NULL,
    approved_at_ms INTEGER,
    UNIQUE(run_id, id),
    UNIQUE(run_id, version)
);
CREATE UNIQUE INDEX idx_plans_single_active_per_run
    ON plans(run_id) WHERE status = 'active';
CREATE INDEX idx_plans_run_id ON plans(run_id);

-- 2. First-Class Changes (same-Run + same-Plan composite FK guarantees)
CREATE TABLE changes (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    plan_id TEXT NOT NULL,
    slug TEXT NOT NULL,
    title TEXT NOT NULL,
    target_repos_json TEXT NOT NULL,
    depends_on_json TEXT NOT NULL DEFAULT '[]',
    acceptance_criteria_json TEXT NOT NULL DEFAULT '[]',
    workspace_json TEXT NOT NULL,
    branch_strategy TEXT NOT NULL DEFAULT 'rebase_on_main',
    status TEXT NOT NULL,
    current_stage TEXT,
    review_cycle_count INTEGER NOT NULL DEFAULT 0 CHECK(review_cycle_count >= 0),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    merged_at_ms INTEGER,
    UNIQUE(run_id, id),
    UNIQUE(plan_id, id),
    UNIQUE(plan_id, slug),
    FOREIGN KEY (run_id, plan_id) REFERENCES plans(run_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_changes_run_id ON changes(run_id);
CREATE INDEX idx_changes_plan_id ON changes(plan_id);

-- 3. Per-Repository PR State & Same-Plan/Same-Repo Stacked Lineage
CREATE TABLE change_repo_prs (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    plan_id TEXT NOT NULL,
    change_id TEXT NOT NULL,
    repo_id TEXT NOT NULL REFERENCES repositories(id),
    repo_slug TEXT NOT NULL,
    branch TEXT NOT NULL,
    base_branch TEXT NOT NULL,
    merge_order INTEGER NOT NULL DEFAULT 0,
    pr_number INTEGER,
    pr_url TEXT,
    expected_head_sha TEXT,
    remote_head_sha TEXT,
    pre_push_remote_sha TEXT,
    pending_push_head_sha TEXT,
    parent_change_id TEXT,
    branch_point_sha TEXT,
    restack_state TEXT NOT NULL DEFAULT 'idle',
    merge_commit_sha TEXT,
    state TEXT NOT NULL DEFAULT 'draft',
    cursor_json TEXT NOT NULL DEFAULT '{}',
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(change_id, repo_id),
    UNIQUE(plan_id, change_id, repo_id),
    CHECK(parent_change_id IS NULL OR parent_change_id != change_id),
    FOREIGN KEY (run_id, change_id) REFERENCES changes(run_id, id) ON DELETE CASCADE,
    FOREIGN KEY (plan_id, change_id) REFERENCES changes(plan_id, id) ON DELETE CASCADE,
    FOREIGN KEY (plan_id, parent_change_id, repo_id) REFERENCES change_repo_prs(plan_id, change_id, repo_id)
);
CREATE INDEX idx_change_repo_prs_change_id ON change_repo_prs(change_id);

-- 4. Transactional Rebuild of `stage_attempts`:
--    Preserves all M1a checks (`attempt_no >= 1`, `last_event_offset >= 0`), `idx_stage_attempts_run_id`,
--    `consumed_at_ms`, `parent_attempt_id` self-FK, and nullable non-FK `persona_id`.
CREATE TABLE stage_attempts_new (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    change_id TEXT,
    stage_id TEXT NOT NULL,
    stage_kind TEXT NOT NULL DEFAULT 'harness',
    board_column TEXT NOT NULL DEFAULT 'implement',
    stage_label TEXT,
    attempt_no INTEGER NOT NULL CHECK(attempt_no >= 1),
    parent_attempt_id TEXT,
    transition_reason TEXT,
    node_id TEXT REFERENCES nodes(id),
    persona_id TEXT,
    mux_handle_json TEXT,
    last_event_offset INTEGER NOT NULL DEFAULT 0 CHECK(last_event_offset >= 0),
    status TEXT NOT NULL,
    verdict TEXT,
    outcome_transition TEXT,
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    consumed_at_ms INTEGER,
    UNIQUE(run_id, id),
    CHECK(
        (stage_kind = 'harness' AND node_id IS NOT NULL AND persona_id IS NOT NULL)
        OR (stage_kind != 'harness' AND persona_id IS NULL)
    ),
    FOREIGN KEY (run_id, change_id) REFERENCES changes(run_id, id) ON DELETE CASCADE,
    FOREIGN KEY (run_id, parent_attempt_id) REFERENCES stage_attempts_new(run_id, id) ON DELETE RESTRICT
);

INSERT INTO stage_attempts_new (
    id, run_id, change_id, stage_id, stage_kind, board_column, stage_label,
    attempt_no, parent_attempt_id, transition_reason, node_id, persona_id,
    mux_handle_json, last_event_offset, status, verdict, outcome_transition,
    started_at_ms, ended_at_ms, consumed_at_ms
)
SELECT
    id,
    run_id,
    NULL,
    stage_id,
    'harness',
    CASE stage_id
        WHEN 'enqueue' THEN 'intake'
        WHEN 'triage' THEN 'intake'
        WHEN 'discover' THEN 'discover'
        WHEN 'discuss' THEN 'discover'
        WHEN 'reproduce' THEN 'discover'
        WHEN 'plan' THEN 'plan'
        WHEN 'plan_signoff' THEN 'plan'
        WHEN 'implement' THEN 'implement'
        WHEN 'conflict_resolve' THEN 'implement'
        WHEN 'test' THEN 'verify'
        WHEN 'review' THEN 'verify'
        WHEN 'test_review' THEN 'verify'
        WHEN 'merge_verify' THEN 'verify'
        WHEN 'pr_signoff' THEN 'pr_and_merge'
        WHEN 'push_pr' THEN 'pr_and_merge'
        WHEN 'pr_review_wait' THEN 'pr_and_merge'
        WHEN 'merge' THEN 'pr_and_merge'
        WHEN 'pr_deploy' THEN 'pr_and_merge'
        WHEN 'doc' THEN 'done'
        ELSE 'implement'
    END,
    stage_id,
    attempt_no,
    parent_attempt_id,
    transition_reason,
    node_id,
    persona_id,
    mux_handle_json,
    last_event_offset,
    status,
    verdict,
    NULL,
    started_at_ms,
    ended_at_ms,
    consumed_at_ms
FROM stage_attempts;

DROP TABLE stage_attempts;
ALTER TABLE stage_attempts_new RENAME TO stage_attempts;

CREATE INDEX idx_stage_attempts_run_id ON stage_attempts(run_id);
CREATE INDEX idx_stage_attempts_change_id ON stage_attempts(change_id);
CREATE UNIQUE INDEX idx_stage_attempts_outer_unique
    ON stage_attempts(run_id, stage_id, attempt_no) WHERE change_id IS NULL;
CREATE UNIQUE INDEX idx_stage_attempts_change_unique
    ON stage_attempts(run_id, change_id, stage_id, attempt_no) WHERE change_id IS NOT NULL;

-- 5. External Waits (Change ownership derived strictly via `(run_id, attempt_id)`)
CREATE TABLE external_waits (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    plugin_id TEXT NOT NULL,
    status TEXT NOT NULL,
    sensor_config_json TEXT NOT NULL DEFAULT '{}',
    created_at_ms INTEGER NOT NULL,
    resolved_at_ms INTEGER,
    consumed_at_ms INTEGER,
    FOREIGN KEY (run_id, attempt_id) REFERENCES stage_attempts(run_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_external_waits_run_status ON external_waits(run_id, status);

CREATE TABLE external_event_ledger (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    repo_id TEXT NOT NULL REFERENCES repositories(id),
    pr_number INTEGER NOT NULL,
    external_event_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    head_sha TEXT,
    payload_json TEXT NOT NULL,
    observed_at_ms INTEGER NOT NULL,
    consumed_by_wait_id TEXT REFERENCES external_waits(id),
    UNIQUE(provider, repo_id, pr_number, external_event_id)
);

-- 6. Workflow-Configured Task Memory (NULL-safe partial unique indexes!)
CREATE TABLE task_memory_entries (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    change_id TEXT,
    scope_kind TEXT NOT NULL,
    mem_key TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision >= 1),
    content TEXT NOT NULL,
    content_sha256 TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK(
        (scope_kind = 'initiative' AND change_id IS NULL)
        OR (scope_kind = 'change' AND change_id IS NOT NULL)
    ),
    FOREIGN KEY (run_id, change_id) REFERENCES changes(run_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX idx_task_memory_initiative_unique
    ON task_memory_entries(run_id, mem_key) WHERE change_id IS NULL;
CREATE UNIQUE INDEX idx_task_memory_change_unique
    ON task_memory_entries(run_id, change_id, mem_key) WHERE change_id IS NOT NULL;

-- 7. Crash-Safe Memory Awareness Journal (supports pending_write & reverting recovery!)
CREATE TABLE memory_awareness_events (
    id TEXT PRIMARY KEY,
    operation_id TEXT NOT NULL UNIQUE,
    revert_operation_id TEXT UNIQUE,
    proposal_id TEXT NOT NULL UNIQUE REFERENCES memory_proposals(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    change_id TEXT REFERENCES changes(id) ON DELETE SET NULL,
    persona_id TEXT,
    target_layer TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    before_file_sha256 TEXT,
    after_file_sha256 TEXT,
    revert_expected_file_sha256 TEXT,
    promoted_block_sha256 TEXT NOT NULL,
    edited_block_sha256 TEXT,
    commit_sha TEXT,
    revert_commit_sha TEXT,
    diff_markdown TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    acknowledged_at_ms INTEGER,
    reverted_at_ms INTEGER
);
CREATE INDEX idx_memory_awareness_status ON memory_awareness_events(status, created_at_ms DESC);
