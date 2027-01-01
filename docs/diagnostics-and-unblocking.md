# Coordinator diagnostics and unblocking

Use the Coordinator's HTTP API instead of opening `state.db`, rewriting watcher offsets, or changing a row to `succeeded`. The Coordinator owns the Run lock, pinned workflow and transport. Workers need no inbound HTTP listener or callback. For remote operation forward the Coordinator's loopback port over SSH. Treat diagnostics as private: gate payloads, review text and artifacts may contain project material.

## Inspect first

Examples assume a trusted local Coordinator on the default port. Replace the IDs with values returned by your Coordinator. Use `curl -fsS` for reads and `--fail-with-body` to retain error details on writes.

```sh
api=http://127.0.0.1:4170/api
run=run-example
curl -fsS "$api/runs/$run/diagnostics" | jq '{run,changes,stage_attempts,external_waits}'
curl -fsS "$api/gates?run_id=$run&pending_only=true"
curl -fsS "$api/external-events?run_id=$run&repo_id=repo-example&pr_number=42"
```

All paths below are GETs relative to `/api`. List endpoints return JSON arrays. These reads do not poll providers, deliver gate answers or advance the workflow.

| Path | What replaces direct inspection |
| --- | --- |
| `/runs/{run_id}/diagnostics` | Run (including pinned workflow), Changes and stage attempts with parent IDs, times, status, verdict, `last_event_offset`, mux handle and intervention reason where present. Includes waits, up to 2,000 newest Run PR ledger entries, gates, artifact metadata, Run comments and decoded `pending_pr_feedback_replies` from `control/pending_pr_feedback_reply/*`. Malformed obligations are logged and skipped. `operator_audit_log` records [operator actions and outcomes](auth-and-audit.md). |
| `/external-waits` | Sensor configuration, status, resolution and consumption times. Optional `run_id` and `pending_only=true` (default false). |
| `/external-events` | Provider event ID, type, PR identity, payload JSON, head, observation time and consuming wait. Filter by `run_id`, `repo_id`, `pr_number` in combination. Run membership uses repository + number from the Run's PR records; filters apply **before** `limit` (default 500, maximum 2,000). |
| `/gates` and `/gates/{gate_id}` | Filter the list by `run_id` and/or `pending_only=true`; fetch one request, status and any response by ID. Use the existing gate resolution route to answer, not a wait override. |
| `/stages/{attempt_id}/artifacts` | Registered names, MIME types, relative paths and SHA-256 digests. |
| `/stages/{attempt_id}/artifacts/{name}/content` | Look up a unique registered name on that attempt, not a caller-supplied filesystem path. The Coordinator reads through the contained transport, rejects files over 256 KiB (400) and digest mismatch (409), and returns metadata and UTF-8 text with `truncated: false`. Missing records/files return 404. |
| `/nodes/health` | Node IDs, labels and stored health. This is not an active probe. |

For full HarnessEvent history use the existing `/runs/{run_id}/events`. Example artifact inspection:

```sh
attempt=att-example
curl -fsS "$api/stages/$attempt/artifacts"
curl -fsS "$api/stages/$attempt/artifacts/review.md/content" | jq -r .content
```

## Recover one Run

`POST /api/runs/{run_id}/unblock` takes an `action` object tagged by `kind` and an optional top-level `reason`. Supply a concise reason without secrets. The Coordinator records the requested operation as a Run comment before dispatch; comments are visible to later stages. A request record is **not** proof of success. Inspect the HTTP result (`ok`, `run_id`, `action`, `attempt_id`, `message`) and refresh diagnostics before retrying, especially after a timeout. Mutations are disabled in demo mode.

```sh
unblock() {
  curl -sS --fail-with-body -H 'Content-Type: application/json' \
    -d "$1" "$api/runs/$run/unblock"
}
unblock '{"action":{"kind":"poll_wait","wait_id":"wait-example"},"reason":"Review posted after last poll"}'
```

| `action.kind` | Additional action fields | Effect |
| --- | --- | --- |
| `reconcile_watcher` | `attempt_id` | Drain available complete LF-framed events from the persisted offset and reconcile gates using the watcher. Never rewind, skip bytes or assume a partial last line is complete. A completion can advance the DAG. |
| `poll_wait` | `wait_id` | Poll just this pending external wait through the configured sensor and normal ledger evaluation. “Still waiting” is a valid result. |
| `reingest` | none | Re-read verified completion inputs and retry advancement of the current stuck attempt, as for `intervene` → `reingest_and_advance`. Does not invent a verdict. |
| `retry_stage` | none | Use the existing intervention retry policy to create a fresh attempt; wait stages get a fresh wait. |
| `cancel_attempt` | `attempt_id` | Park the current harness attempt in `needs_intervention` and dispatch a stop to its handle when present. Does not abort sibling work or archive the Run. A dispatch failure can leave it parked; verify the process has exited before retrying. |
| `override_wait` | `wait_id`, `transition_key` | Apply a manual sensor transition to a current active-Plan Change wait. **Requires a non-blank reason**. The key must exactly match a declared transition of this wait stage in the pinned Workflow v2, not a target stage ID or an arbitrary verdict. Missing reason or undeclared key returns 400. The normal atomic wait consumption and successor/control-intent path runs without manufacturing external events. |
| `escalate` | none | Park a single unambiguous current recoverable attempt and its owning Change/Run for operator intervention. Also available via `POST /runs/{run_id}/intervene` with `{"action":"escalate","note":"..."}`. Escalation alone is not a process stop. |

`unblock`, every `intervene` action (including abort), and `poll-pr` check for Human Takeover under the same per-Run `run_lock`. A `PausedForTakeover` lease on the Run, **any** Change or **any** attempt vetoes dispatch with HTTP 409. Ask the person in the pane to hand back explicitly. Never use override to defeat takeover. IDs must belong to the addressed Run.

## Troubleshooting cookbook

1. **Watcher appears stalled:** compare attempt offset and event history. Check node health, then `unblock '{"action":{"kind":"reconcile_watcher","attempt_id":"att-example"}}'`. If the tail lacks a newline, wait for the writer. Do not edit the file or offset.
2. **Completion recorded but no successor:** check intervention reason and artifact digests. After correcting the underlying problem use `unblock '{"action":{"kind":"reingest"}}'`. If no authentic verdict exists, verify the old process stopped and use `unblock '{"action":{"kind":"retry_stage"},"reason":"Restart after interrupted turn"}'` instead.
3. **Review or merge not noticed:** compare external events, pending feedback replies and the current wait. Poll once. If the plugin is unavailable, repair its configuration first. Only after independently verifying the external condition and pinned workflow, for example, `unblock '{"action":{"kind":"override_wait","wait_id":"wait-example","transition_key":"review_comment"},"reason":"Confirmed review requests changes; provider event unavailable"}'`. An override can schedule work or completion and cannot be replayed against a consumed wait.
4. **Unresponsive harness:** confirm nobody is in the pane. Use `unblock '{"action":{"kind":"cancel_attempt","attempt_id":"att-example"},"reason":"Worker stopped responding"}'` for that attempt only. For an ambiguous failure with a single current attempt use `unblock '{"action":{"kind":"escalate"},"reason":"Manual diagnosis needed"}'`. If a gate is actually pending, inspect and answer it through the gate API instead.
