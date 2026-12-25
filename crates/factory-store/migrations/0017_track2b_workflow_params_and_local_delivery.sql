-- Track 2B: Workflow v2 parameter defaults/overrides (`fb-0960371b`) & per-repository DeliveryMode (`fb-1bbd62e1`).

ALTER TABLE projects
    ADD COLUMN workflow_param_defaults_json TEXT NOT NULL DEFAULT '{}';

ALTER TABLE repositories
    ADD COLUMN delivery_mode TEXT NOT NULL DEFAULT 'auto';

ALTER TABLE requirements
    ADD COLUMN preferred_workflow_params_json TEXT NOT NULL DEFAULT '{}';

ALTER TABLE runs
    ADD COLUMN workflow_params_json TEXT NOT NULL DEFAULT '{}';

ALTER TABLE runs
    ADD COLUMN pinned_delivery_modes_json TEXT NOT NULL DEFAULT '{}';

ALTER TABLE change_repo_prs
    ADD COLUMN delivery_mode TEXT NOT NULL DEFAULT 'remote_pr';
