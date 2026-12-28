-- Phase D6: Per-Project and Per-Repository declarative PR plugin bindings.
-- Stores ONLY logical non-secret plugin profile IDs (e.g. 'github-personal', 'github-work');
-- actual `!command` secret resolvers remain strictly in local `<config_dir>/plugins/*.yaml`.

ALTER TABLE projects ADD COLUMN pr_plugin_id TEXT;
ALTER TABLE repositories ADD COLUMN pr_plugin_id TEXT;
