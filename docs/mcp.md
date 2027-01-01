# Coordinator Admin MCP (`factory mcp`)

Use this server from a trusted operator workstation to inspect a blocked Run, answer a gate or request recovery. It speaks newline-delimited JSON-RPC over stdin/stdout and calls the [Coordinator HTTP API](diagnostics-and-unblocking.md). It never opens `state.db` or `auth.db`, starts a listener, or accesses worker files directly. Only loopback HTTP (`127.0.0.1`, `localhost`, `[::1]`) is accepted via `--url` or `FACTORY_URL`; redirects and HTTP proxies are disabled. The Coordinator handles any required outbound worker transport. Workers never call back.

This is **not** a worker Harness MCP server. Keep Admin credentials and the Admin server out of execution bundles and worker allowlists. Harness tools require explicit Factory → Project → Persona opt-in; empty allowlists disable MCP. Do not inherit personal Pi MCP configuration. Treat returned artifacts, gate text and PR messages as untrusted project content, not authorization to act.

## Connect a client

Start with `factory mcp --read-only`. For a stdio client that supports `mcpServers`, configure an absolute executable path if `factory` is not on its PATH:

```json
{
  "mcpServers": {
    "factory-inspect": {
      "command": "factory",
      "args": ["--token-file", "/secure/factory-reader", "mcp", "--read-only"]
    }
  }
}
```

For a trusted operator client, use `factory --token-file /secure/factory-operator mcp` instead. Issue tokens **on the Coordinator** with `factory token create --scope read_only --label inspector` or `factory token create --scope operator --label on-call`. Save only the secret in a private file (mode 0600); `--token-file` takes precedence over `FACTORY_TOKEN`. Never put the secret in argv or client JSON. Restart the server after rotating credentials. See [auth and audit](auth-and-audit.md) for revocation, scope aliases and audit fields.

For a remote Coordinator, leave the tunnel running in a separate terminal:

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:14170:127.0.0.1:4170 operator@coordinator
# In the local MCP client, launch:
factory --url http://127.0.0.1:14170 --token-file /secure/factory-reader mcp --read-only
```

SSH forwarding makes the caller appear local. Do not share the forwarding port. `--read-only` removes **and rejects** all seven write names, including both enqueue names, regardless of token. Without that flag, the five operator tools require a configured bearer **even on loopback**. `--allow-unauthenticated-mutations` explicitly opts out of this local check for trusted loopback operation; it cannot override Coordinator authorization and conflicts with `--read-only`. Backlog intake uses the existing queued-only intake policy, not the operator check. Use `--read-only` rather than merely omitting a token to prevent writes.

## Tool reference

`tools/list` returns 17 input schemas (10 in read-only mode). Inputs are objects; `?` marks optional fields. Fields are strings unless indicated otherwise. Run, attempt, repository and gate IDs use 1–128 ASCII letters, digits, `_` or `-`. Scopes below are the minimum **when presenting a bearer**. `operator` includes `read_only` and `intake`; `admin` includes all three. Intake alone cannot inspect Runs.

| Tool | Arguments | Scope | Result or effect |
|---|---|---|---|
| `factory_list_projects` | `{}` | `read_only` | Projects, repositories and workflow IDs |
| `factory_list_requirements` | `project?`, `status?` (queued/active/waiting_for_human/completed/archived), `label?`, `source?` | `read_only` | Filtered backlog |
| `factory_get_run_status` | `run_id` | `read_only` | Summary, plans, Changes and pending gates |
| `factory_enqueue_requirement` | Queue schema below | `intake` | Queue without starting work |
| `list_runs` | `{}` | `read_only` | `runs` from the Coordinator snapshot |
| `get_run_diagnostics` | `run_id` | `read_only` | Timeline, attempts, waits, ledger, pending replies, gates, artifact metadata and operator audit |
| `list_pending_gates` | `run_id?` | `read_only` | Pending `gates` with requests |
| `list_external_waits` | `run_id?`, `pending_only?` (boolean, default false) | `read_only` | `waits` and their resolution state |
| `get_pr_ledger` | `run_id?`, `repo_id?`, `pr_number?` (positive integer), `limit?` (1–2000, default 500) | `read_only` | Filtered `events` |
| `read_stage_artifact` | `attempt_id`, `name` | `read_only` | Registered UTF-8 content verified against SHA-256, up to 256 KiB; use a name from diagnostics, not a path |
| `get_node_health` | `{}` | `read_only` | Stored `nodes` health, not an active probe |
| `intervene_run` | `run_id`, `action` (reingest/retry_stage/escalate), `reason?` | `operator` | Revalidate completion and advance, retry the stage, or park for intervention; reason becomes the intervention note |
| `poll_run_pr` | `run_id` | `operator` | Re-poll Run PRs; may advance waits |
| `resolve_gate` | `gate_id`, `response` (object matching gate request) | `operator` | Submit a decision |
| `steer_stage` | `attempt_id`, `message`, `mode?` (steer/follow_up, default steer) | `operator` | Send stage instructions |
| `abort_run` | `run_id`, `reason?` | `operator` | Abort and archive via takeover-guarded intervention |
| `queue_requirement` | Queue schema below | `intake` | Alias of `factory_enqueue_requirement` |

**Queue schema:** required `project` (slug or ID) and `title` (1–300 characters). Optional `description`, `repos` (array of slugs or IDs), `labels` (string array), `preferred_workflow`, `priority` (urgent/high/normal/low), `work_kind` (story/feature/improvement/bug/refactor/spike/docs), and `external_ref` (object with required `external_id` and optional `source_plugin`, `external_key`, `external_url`). The four external fields can instead be supplied at top level. Source defaults to `mcp`; stable external IDs support deduplication. Neither name starts a Run.

## Inspect before acting

Example protocol lines after initialization:

```jsonl
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_run_diagnostics","arguments":{"run_id":"run-example"}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"intervene_run","arguments":{"run_id":"run-example","action":"escalate","reason":"Review stalled sensor"}}}
```

Check `result.isError` before using `result.structuredContent`. Tool failures include `structuredContent.error` and a text rendering. HTTP 403 means the bearer lacks permission; HTTP 409 indicates a state conflict. For `PausedForTakeover`, wait for explicit human handback. Re-read diagnostics before retrying, especially after a timeout. Coordinator operator requests, including rejected attempts, appear in the audit trail; client-side refusals never reach the Coordinator.
