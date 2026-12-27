-- Phase D2: Node/NodeGroup work_root Run pinning, Project PR auto-reply toggle, and manual PR hiding.

ALTER TABLE projects ADD COLUMN pr_auto_reply INTEGER NOT NULL DEFAULT 1;
ALTER TABLE runs ADD COLUMN pinned_work_root TEXT;
ALTER TABLE change_repo_prs ADD COLUMN hidden_at_ms INTEGER;
