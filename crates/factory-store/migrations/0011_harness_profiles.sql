-- Vendor-neutral multi-harness profiles and per-node provided harness declarations.
CREATE TABLE IF NOT EXISTS harness_profiles (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    profile_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

ALTER TABLE nodes ADD COLUMN provided_harnesses_json TEXT NOT NULL DEFAULT '[]';
