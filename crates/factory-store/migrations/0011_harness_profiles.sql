-- Vendor-neutral multi-harness types, harness profiles, per-project default harness, and per-node provided harnesses.
CREATE TABLE IF NOT EXISTS harness_types (
    kind TEXT PRIMARY KEY,
    config_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS harness_profiles (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    profile_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

ALTER TABLE nodes ADD COLUMN provided_harnesses_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE projects ADD COLUMN default_harness_id TEXT;
