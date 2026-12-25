-- Track 2C: Opt-in per-Run Auto-Merge Stack When Green flag (default OFF).

ALTER TABLE runs
    ADD COLUMN auto_merge_when_green INTEGER NOT NULL DEFAULT 0;
