-- Preserve attempted operations even for missing targets and after project deletion.
CREATE TABLE operator_audit_log (
    id TEXT PRIMARY KEY NOT NULL,
    actor_token_id TEXT,
    actor_label TEXT NOT NULL,
    actor_scope TEXT NOT NULL,
    action TEXT NOT NULL,
    run_id TEXT,
    attempt_id TEXT,
    gate_id TEXT,
    wait_id TEXT,
    reason TEXT,
    outcome TEXT NOT NULL,
    details_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX operator_audit_by_time ON operator_audit_log(created_at_ms);
CREATE INDEX operator_audit_by_run ON operator_audit_log(run_id, created_at_ms);
