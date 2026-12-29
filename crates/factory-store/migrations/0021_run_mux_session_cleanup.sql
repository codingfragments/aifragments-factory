-- Track Rex/multiplexer session teardown once a terminal Run's stage panes are all archived & closed
-- so the initial idle shell tab created by `rex new` is cleaned up idempotently across restarts.
ALTER TABLE runs ADD COLUMN mux_session_closed_at_ms INTEGER;

-- Distinguish completed pane archival + block closure (`pane_cleaned_at_ms`) from generic
-- unexpected-exit process observations (`process_exited_at_ms`) so session teardown NEVER destroys
-- unarchived scrollback from retained `--keep-open` Exited panes.
ALTER TABLE stage_attempts ADD COLUMN pane_cleaned_at_ms INTEGER;
