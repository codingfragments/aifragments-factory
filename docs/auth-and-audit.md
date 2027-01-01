# Coordinator access and operator audit

Issue and revoke credentials **on the Coordinator**. `factory token` uses the configured directory's `auth.db` (mode `0600`), separate from `state.db`. Only a hash, display prefix, ID, label, scopes and timestamps are retained there. The secret is shown once. `factory token list` shows metadata; `factory token revoke <id>` prevents further use. Revocation does not erase history.

## Trust boundary

The HTTP API trusts unauthenticated loopback clients for the local UI and CLI. Remote peers must authenticate. When supplied, `Authorization: Bearer …` is checked even on loopback: malformed, unknown and revoked credentials get 401, insufficient grants get 403. A local process or SSH tunnel that can reach loopback can omit the header, so restrict host and forwarding access. Keep the listener private. Workers do not call back to the Coordinator.

## Permission matrix

Paths below are relative to `/api`. Scopes combine by union. `read` and `intake:write` remain valid in older databases and CLI input and serialize as `read_only` and `intake`. **Intake does not include reads.** `operator` includes both grants; `admin` includes operator. Token creation defaults to `intake,read_only` for compatibility; specify one scope for least privilege.

| Method and route | Minimum grant |
| --- | --- |
| GET or HEAD, all routes (including state, diagnostics, SSE, sessions, gates and artifact content) | `read_only` |
| POST `/requirements`, `/requirements/import`; PATCH `/requirements/{id}` | `intake` (queued work only; forced non-queued imports require admin) |
| POST `/requirements/start`, `/requirements/{id}/start`, `/requirements/{id}/archive` | `operator` |
| POST `/runs/{id}/` + `analyze-plan`, `comments`, `abort`, `archive`, `unblock`, `intervene`, `stack-next`, `poll-pr`; PUT `/runs/{id}/auto-merge` | `operator` |
| POST `/stages/launch`, `/stages/{id}/` + `steer`, `handback`, `focus-rex`, `input`; POST `/gates/{id}/resolve` | `operator` |
| POST `/prs/poll`, `/prs/{id}/` + `poll`, `hide`, `merge` | `operator` |
| POST `/requirements/sync-tracker`, `/requirements/{id}/comment-pr-link` | `admin` |
| All other writes, including settings, personas, harnesses/tests/types/rules, nodes/groups, projects/repositories, plugins, memory and feedback | `admin` |

Authorization does not bypass workflow validation, demo restrictions, run locks or Human Takeover. A 409 on recovery means inspect current state and coordinate handback, not retry with a stronger token.

## CLI recipes

```sh
# Run on the Coordinator; store the one-time value in a secret manager.
factory token create --scope read_only --label diagnostics
factory token create --scope operator --label on-call

# Use a protected file containing only the token (not the creation output).
factory --token-file "$HOME/.config/factory/reader" run diagnose "$RUN"
factory --token-file "$HOME/.config/factory/operator" run unblock "$RUN" retry-stage --reason 'Restored workspace'
factory --token-file "$HOME/.config/factory/operator" run unblock "$RUN" override-wait --wait-id "$WAIT" --transition-key "$KEY" --reason 'Verified merge upstream'
```

`FactoryClient` uses `--token-file` first, otherwise `FACTORY_TOKEN`. A configured but empty or unreadable credential fails rather than falling back to anonymous access. Use a mode-0600 file or inject the variable only for the client process. Never put a secret in argv, URLs, logs, execution bundles, labels, notes or reasons. Authenticated requests do not follow redirects. Only target trusted Coordinator URLs.

`diagnose` and `unblock` print JSON. Other actions: `reconcile-watcher --attempt-id ID`, `cancel-attempt --attempt-id ID`, `poll-wait --wait-id ID`, `reingest`, `escalate`. Underscore action names also work. See [Diagnostics and unblocking](diagnostics-and-unblocking.md) for safety checks and examples.

## Reading the audit

In a Run, open **Decisions & Q&A → All Decisions**. Operator Audit cards show label, action, outcome and supplied reason. Run-wide events remain visible across stages; attempt events respect the selected stage and ancestor filter. `GET /api/runs/{id}/diagnostics` returns that run's `operator_audit_log`; `GET /api/state` and the Decision Trail use the latest 500 entries across all runs, including unresolved targets. Use run diagnostics for older entries. Rejected requests with HTTP 401 are recorded without triggering a live refresh.

Bearer-authenticated run aborts, including aborts via a handle-less human stage, return HTTP 409 while the run, any change or any attempt is paused for human takeover. This check runs under the run lock before teardown. The local human's direct abort remains available without a bearer token.

Migration 0022 adds `operator_audit_log` in `state.db`. Rows survive target deletion. Each has `id`, `created_at_ms`, nullable `actor_token_id`, `actor_label`, `actor_scope` (canonical grants, `loopback` or `unverified`), `action` (including unblock/intervene variant), nullable `run_id`, `attempt_id`, `gate_id`, `wait_id`, optional `reason` (including steering message or handback/intervention note, up to 4096 characters), `outcome` and `details_json` (HTTP status). Headers and raw gate answers are not copied. Treat snapshots as sensitive.

Run unblock, intervene, poll-pr and abort, gate resolution, stage steer and handback commit intent before dispatch, including authorization and validation rejections. Completion records `success`, `rejected` or `error` according to HTTP status, not eventual workflow success. A `pending` row can indicate an in-flight or interrupted request; check diagnostics before reissuing it.
