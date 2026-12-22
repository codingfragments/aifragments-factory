-- First-class Requirement Work Type (`story`, `feature`, `improvement`, `bug`, `refactor`, `spike`, `docs`).
ALTER TABLE requirements ADD COLUMN work_kind TEXT NOT NULL DEFAULT 'story';
