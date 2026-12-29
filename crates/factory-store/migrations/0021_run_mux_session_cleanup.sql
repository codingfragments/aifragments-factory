-- Track Rex/multiplexer session teardown once a terminal Run's stage panes are all archived & closed
-- so the initial idle shell tab created by `rex new` is cleaned up idempotently across restarts.
ALTER TABLE runs ADD COLUMN mux_session_closed_at_ms INTEGER;
