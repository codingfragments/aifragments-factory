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
| **`VcsAndTrackerPlugin`** | Poll PR review/CI/merge state (`pr.poll`), retarget stacked PR bases (`pr.retarget`), execute ordered merges (`pr.merge`), and sync trackers | `git-local` (core) | **`plugins/factory-plugin-github/`** *(shipped external JSON-RPC plugin)*, Linear, Jira, GitLab, Bitbucket, Buildkite |
| **`CliToolPlugin`** | Inject curated CLI tools, credentials hints, and tool schemas into stage bundles | — | `pup` CLI, internal deploy/migration CLIs, cloud CLIs |
| **`TelemetryAndCostPlugin`** | Consume normalized run/stage/token/cost events for dashboards, alerts, and budgets | `sqlite-ledger` | OpenTelemetry (OTLP), Datadog LLM Observability & Cost Tracking, Prometheus |
| **`HarnessPlugin`** | Drive additional coding-agent runtimes behind `HarnessAdapter` | `pi.dev`, `generic-pty` | Claude Code, OpenAI Codex CLI, OpenCode, Aider |

---

## 3. Shipped JSON-RPC 2.0 Stdio Host & Reference Plugin

The vendor-neutral plugin host lives in **`crates/factory-plugins`** (`JsonRpcStdioPrPlugin`), enforcing:
- **Unified Per-Call Deadline:** Bounded timeout across spawn, stdin write, stdout read, and process reap.
- **Short-Circuit Output Guard:** Immediately kills and reaps any plugin process exceeding the bounded stdout frame cap so a misbehaving child can never OOM or hang the coordinator.
- **Zero Vendor Code in Core:** `crates/factory-*` has zero `gh` / GitHub / Linear / Datadog dependencies.

The first external reference plugin ships at **`plugins/factory-plugin-github/factory-plugin-github.mjs`** and implements:
- `pr.poll` — Head-matched PR state, review comments, strict check conclusions, `approved_and_green_for_head_and_base`, and `already_merged_externally` detection with bounded cursor pagination.
- `pr.retarget` — Updates stacked child PR base branch after a parent squash-merge.
- `pr.merge` — Executes ordered squash/merge/rebase with `mergeCommit.oid` confirmation.

Wire it into `factoryd` at the composition root via `FACTORY_PR_PLUGIN_CMD` and `FACTORY_PR_PLUGIN_ARGS` (see [Quickstart](quickstart.md)).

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
