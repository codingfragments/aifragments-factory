-- RFC-006 Phase 3: Per-Node Concurrent Harness Stage Cap (Node.max_concurrent_stages).

ALTER TABLE nodes ADD COLUMN max_concurrent_stages INTEGER;
