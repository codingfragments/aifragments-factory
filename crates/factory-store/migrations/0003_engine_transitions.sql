-- Durable single-consumption markers for stage attempts and StageApproval gates (M1a P0 #1 & #2).
ALTER TABLE stage_attempts ADD COLUMN consumed_at_ms INTEGER;
ALTER TABLE gates ADD COLUMN consumed_at_ms INTEGER;
