-- Operator comments/notes attached to a Run. `stage_id`/`attempt_id` capture where the operator
-- wrote them (typically a human gate); later harness stages always receive every comment for their
-- Run as an `## Operator Comments` prompt section (feedback fb-37dc8f1d).
CREATE TABLE IF NOT EXISTS run_comments (
  id TEXT PRIMARY KEY,
  run_id TEXT NOT NULL,
  requirement_id TEXT NOT NULL,
  stage_id TEXT,
  attempt_id TEXT,
  body TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_run_comments_run ON run_comments (run_id, created_at_ms);
