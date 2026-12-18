-- RFC-006 Phase 3: Per-Node Concurrent Harness Stage Cap & Recoverable Admission Reservation.

ALTER TABLE nodes ADD COLUMN max_concurrent_stages INTEGER;
ALTER TABLE stage_attempts ADD COLUMN admitted_at_ms INTEGER;
ALTER TABLE stage_attempts ADD COLUMN spawn_started_at_ms INTEGER;
ALTER TABLE stage_attempts ADD COLUMN process_exited_at_ms INTEGER;
