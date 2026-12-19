# Plugin Architecture

**aifragments-factory** keeps its core **100% vendor-neutral**. Organization-specific infrastructure, internal CLIs, issue trackers, cloud workspaces, and observability platforms attach strictly through the public **Plugin SDK**.

---

## 1. Design Principles

1. **Zero Internal Coupling in Core:** No proprietary workspace provider, internal CLI wrapper, or single vendor's telemetry backend ships inside the core orchestrator.
2. **Language-Agnostic Out-of-Process Plugins:** Plugins run as isolated child processes speaking **JSON-RPC 2.0 over stdio** (similar to MCP / HashiCorp `go-plugin`). Teams can author plugins in TypeScript, Rust, Go, or Python without recompiling the coordinator.
3. **Capability-Scoped Permissions:** Each plugin declares the exact hooks it implements and the resources/env vars it requires in a `plugin.toml` / `plugin.json` manifest.
4. **Dogfooded Through the Public API:** Any internal enterprise integrations (for example, Datadog Workspaces, `pup` CLI, or Datadog LLM Observability & Cost Tracking) are built strictly as optional external plugins, continuously validating the public SDK.

---

## 2. Plugin Extension Points

| Interface | Responsibility | Core Built-Ins | Example External / Optional Plugins |
|---|---|---|---|
| **`ComputePlugin`** | Provision, discover, start/stop, and resolve SSH endpoints for worker nodes | `local`, `generic-ssh` | Datadog Workspaces, AWS EC2/SSM, GCP, DevPod, Tailscale SSH |
| **`VcsAndTrackerPlugin`** | Poll PR review/CI/merge state (`pr.poll`), retarget stacked PR bases (`pr.retarget_base`), execute ordered merges (`pr.merge`), and sync trackers (`tracker.poll_issues`, `tracker.comment_pr_link`) | `git-local` (core) | **`plugins/factory-plugin-github/`** & **`plugins/factory-plugin-linear/`** *(shipped external JSON-RPC plugins)*, Jira, GitLab, Bitbucket, Buildkite |
| **`CliToolPlugin`** | Inject curated CLI tools, credentials hints, and tool schemas into stage bundles | — | `pup` CLI, internal deploy/migration CLIs, cloud CLIs |
| **`TelemetryAndCostPlugin`** | Consume normalized run/stage/token/cost events for dashboards, alerts, and budgets | `sqlite-ledger` | OpenTelemetry (OTLP), Datadog LLM Observability & Cost Tracking, Prometheus |
| **`HarnessPlugin`** | Drive additional coding-agent runtimes behind `HarnessAdapter` | `pi.dev`, `generic-pty` | Claude Code, OpenAI Codex CLI, OpenCode, Aider |

---

## 3. Shipped JSON-RPC 2.0 Stdio Host & Reference Plugin

The vendor-neutral plugin host lives in **`crates/factory-plugins`** (`JsonRpcStdioPrPlugin` & `JsonRpcStdioTrackerPlugin`), enforcing:
- **Unified Post-Spawn Deadline:** Bounded timeout covering stdin request delivery, stdout/stderr draining, and child exit wait after spawning the plugin process.
- **Bounded Output & Overflow Termination:** Enforces a strict stdout byte cap (1 MiB), immediately killing and reaping any child process that overflows the buffer.
- **Zero Vendor Code in Core:** `crates/factory-*` has zero `gh` / GitHub / Linear / Datadog dependencies.

The first external reference plugin ships at **`plugins/factory-plugin-github/factory-plugin-github.mjs`** (requires an installed, authenticated `gh` CLI) and implements:
- **PR Sensor & Operations (`PrSensorPlugin`):**
  - `pr.poll` — Inspects PR state, review comments, strict check conclusions, `approved_and_green_for_head_and_base`, and external merge event detection, returning bounded cursor metadata (head SHA and timestamp).
  - `pr.retarget_base` — Updates a stacked child PR's base branch after its parent squash-merges.
  - `pr.merge` — Executes ordered squash/merge/rebase with `mergeCommit.oid` confirmation and head-matched `already_merged_externally` handling.
- **External Issue Tracker (`TrackerPlugin`, RFC-006 Phase 4):**
  - `tracker.poll_issues` — Paginates GitHub Issues ascending by `updated_at` (`sort=updated&direction=asc` + `since` + `page`) via `gh api`, filtered by `config.repo` (`owner/repo`), `config.labels` (e.g. `["factory-intake"]`), `config.milestone`, `config.assignee`, and `config.state`, mapping priority labels (`priority:urgent`/`p0`, `priority:high`/`p1`, `priority:low`/`p3`) and returning case-normalized `external_id` (`github:issue:<lowercase-owner/repo>#N`), display `external_key` (`owner/repo#N`), and resumable `next_cursor_json`.
  - `tracker.comment_pr_link` — Checks the complete paginated comment history (`gh api --paginate --slurp`) for an embedded HTML marker (`<!-- aifragments-factory:pr-link:<url> -->`), validates a credential-free HTTPS URL without query/fragment, and posts once via `gh issue comment --body-file -` on stdin.

### Discovering & Running External Tracker Plugins

The coordinator discovers installed tracker plugins strictly on the local host (rejecting symlinked plugin folders/executables escaping the trusted plugin directory; HTTP callers select only pre-registered `plugin_id` slugs and both `/api/requirements/sync-tracker` and `/api/requirements/{id}/comment-pr-link` are loopback-only, never callable by scoped `intake:write` tokens):
1. Explicit env override: `FACTORY_TRACKER_PLUGIN_ID` + `FACTORY_TRACKER_PLUGIN_CMD` (+ optional `FACTORY_TRACKER_PLUGIN_ARGS`)
2. `FACTORY_PLUGINS_DIR/factory-plugin-<id>/factory-plugin-<id>.mjs`
3. `<config_dir>/plugins/factory-plugin-<id>/factory-plugin-<id>.mjs`
4. `./plugins/factory-plugin-<id>/factory-plugin-<id>.mjs`

Example usage with the shipped GitHub Issues plugin (fish shell):

```fish
# Preview labeled GitHub Issues without mutating SQLite or advancing cursor
factory req sync --project atlas --plugin github --repo acme/api --label factory-intake --dry-run

# Import idempotently into the Queued backlog (0 worktrees, 0 tokens, org/repo#N badge)
factory req sync --project atlas --plugin github --repo acme/api --label factory-intake --target-repo api

# Optionally post an idempotent PR link comment back to the upstream issue
factory req comment-pr req-1234abcd --pr-url https://github.com/acme/api/pull/99 --pr-number 99
```

The second shipped external tracker plugin lives at **`plugins/factory-plugin-linear/factory-plugin-linear.mjs`** (RFC-006 Phase 5 — zero Linear code inside `crates/factory-*`). It authenticates strictly via the coordinator environment variable `LINEAR_API_KEY` (never in CLI argv or `config` JSON), maps Linear's immutable issue UUID to `linear:issue:<uuid>` and `LIN-NNN` to `external_key`, maps Linear priorities `1/2/3/4` to `urgent/high/normal/low`, safely truncates titles (`> 300` UTF-8 bytes) and descriptions (`> 65,536` UTF-8 bytes) on Unicode code-point boundaries and normalizes/deduplicates labels (`<= 32` labels, `<= 64` UTF-8 bytes each, control characters stripped) to match coordinator intake bounds (`metadata_json.title_truncated` / `description_truncated` / `labels_truncated`), bounds aggregate responses below the coordinator's 1 MiB JSON-RPC cap, and implements bounded descending-window GraphQL pagination plus idempotent PR-link comments:

```fish
# Set Linear API key in the coordinator environment (never in config JSON or argv)
set -x LINEAR_API_KEY lin_api_...

# Preview labeled Linear issues for team ENG without mutating SQLite
factory req sync --project atlas --plugin linear --config-json '{"team":"ENG","states":["Todo","Backlog"],"labels":["factory-intake"]}' --target-repo api --dry-run

# Import idempotently into the Queued backlog with LIN-NNN badges
factory req sync --project atlas --plugin linear --config-json '{"team":"ENG","states":["Todo","Backlog"],"labels":["factory-intake"]}' --target-repo api

# Post an idempotent PR link comment back to the Linear issue
factory req comment-pr req-5678efgh --pr-url https://github.com/acme/api/pull/99 --pr-number 99
```

Wire PR sensors into `factoryd` at the composition root via `FACTORY_PR_PLUGIN_CMD` and `FACTORY_PR_PLUGIN_ARGS` (see [Quickstart](quickstart.md)).

---

## 4. Lifecycle & Protocol Contract (High-Level)

```text
Coordinator Daemon <--(JSON-RPC 2.0 over stdio)--> Plugin Process
  1. initialize(config, capabilities) -> manifest + supported hooks
  2. hook invocation (e.g. compute.resolve_ssh, telemetry.emit_batch, vcs.open_pr)
  3. healthcheck() / shutdown()
```

- **Crash Isolation:** A failing telemetry or tracker plugin never crashes the coordinator or kills active agent runs; failures surface visibly in the UI plugin status bar and logs.
- **Registry Visibility:** Every installed plugin (including built-in core adapters) appears in the Browser UI **Plugins** view with its version, declared capabilities, health state, and configuration status.
