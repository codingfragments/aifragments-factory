ALTER TABLE requirements ADD COLUMN ephemeral INTEGER NOT NULL DEFAULT 0
    CHECK (ephemeral IN (0, 1) AND (ephemeral = 0 OR status <> 'archived'));
ALTER TABLE runs ADD COLUMN ephemeral INTEGER NOT NULL DEFAULT 0
    CHECK (ephemeral IN (0, 1) AND (ephemeral = 0 OR archived_at_ms IS NULL));
