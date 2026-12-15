-- Track durable delivery of resolved gate `.res.json` files to worker nodes (P0-4).
ALTER TABLE gates ADD COLUMN delivered_at_ms INTEGER;
CREATE INDEX IF NOT EXISTS idx_gates_undelivered ON gates(status, delivered_at_ms);
