# Phased Delivery & Dogfooding Roadmap

> **Strategy:** Ship a tight, single-node dogfooding MVP first — with clean M2/M3 adapter seams and meaningful hints for every future pillar — then use **M1** to build **M2** and **M3** in parallel.

---

## 1. Milestone Overview

| Milestone | Objective | Strictly IN Scope | Explicitly Deferred |
|---|---|---|---|
| **M0: Walking Skeleton** | Prove the riskiest Rex + Pi + Coordinator seam end-to-end | Cargo workspace (`domain`, `store`, `transport[local+notify]`, `mux[rex]`, `harness[pi]`, `daemon`), `ts-rs` typegen, `factory-bridge.ts` v0 (events, steering, takeover lease, 1-strike settlement guard), single-stage run in local Rex pane, Rex focus switch, minimal SvelteKit shell with live SSE + **Static Demo Mode** + **Local Feedback Button** | Full 6-stage DAG, multi-repo worktrees, remote SSH, Herder, TUI |
| **M1a: Single-Node Factory Loop** | Parallel multi-worktree SDLC runs with interactive gates | `factory-engine` configurable 6-stage DAG + `RequirementWorkspace` (1..N repo worktrees + PR sets), `factory-memory` Layers 0–2 + FTS5, live web `ask` / `brief` / `grill` gate UX, deterministic + advisory Cross-Arch & Living-Docs checks, Persona ordered model failover & budget cap + global/project/persona MCP allowlists, SvelteKit **Swimlane Kanban** + PR Gate UI | Task-History Graph, Ratatui TUI, full Hub editors, remote SSH |
| **M1b: Full Dogfooding Cockpit** | Daily driver ready to build M2 in parallel | **Graph-Based Single-Task History View**, **Ratatui Native TUI Cockpit** (status, approvals, feedback hotkey, one-key Rex jump, demo mode), all 6 **Meaningful-Hint Hub Views** (Config/Personas, Skills/Extensions, Memory Promotion, Nodes, Plugins, Run Telemetry) | Multi-node SSH scheduling, cost/observability charts, multi-user auth/RBAC |
| **M2: Zero-Inbound Multi-Node Fleet & Plugin SDK** | Scale across remote boxes & integrate external ecosystems | One-way SSH `NodeTransport` (OpenSSH ControlMaster + multiplexed per-host SSH watcher + `tar \| ssh` sync + `rex -S ssh://HOST`); `HerderAdapter` fallback; out-of-process JSON-RPC Plugin SDK; first optional plugins (GitHub/Linear + external Datadog Workspaces / `pup` CLI plugins outside core) | Multi-tenant hosted SaaS, enterprise SSO |
| **M3: Multi-Harness, Cost Control & AI Observability** | Harden governance & multi-harness portability | Second harness adapter (Claude Code / Codex) + PTY fallback verification; advanced progress control & intervention playbooks; Session Insights (retroactive over M0+ SQLite event history); hard cost budgets & alerts; OTel + optional Datadog LLM Observability & Cost plugin | — |

---

## 2. M1 "Meaningful Hints" Checklist

Every future platform pillar must appear in M1 as a **real, working slice** backed by live schemas and data (no fake placeholders):

- [ ] **Centralized Config & Personas:** Real YAML-backed Persona list/editor showing primary model, ordered fallback chain, budget cap, and stage assignment.
- [ ] **Skills & Extensions Registry:** Real view of central `pi.dev` skills/extensions included in each stage's Execution Bundle.
- [ ] **Multi-Layer Memory:** Live inspector for Layers 0–2 (Git Markdown indexed in SQLite FTS5) and Layer 3 (run artifacts) with a working promotion accept/reject action at the PR gate.
- [ ] **Node & Multiplexer View:** First-class `local` node card displaying health, active worktrees, and live Rex session/window/block IDs — structurally identical to M2 remote SSH nodes.
- [ ] **Plugin Registry:** Live list showing core built-in adapters (`local`, `rex`, `pi.dev`, `sqlite-ledger`) and their declared capabilities, ready for external M2 plugins.
- [ ] **Telemetry & Cost Summary:** Per-run and per-stage duration, model failover log, retry count, and token/cost summary bar populated from real SQLite event records.
- [ ] **Global Local Feedback & Static Demo Mode:** Persistent local feedback button across all Web/TUI views (stored in SQLite `feedback_items`) plus deterministic static/demo fixture mode (`factoryd --demo` / frontend fixtures) for learning, demos, and unit/E2E tests.

---

## 3. M1 Dogfooding Exit Criterion

M1 is **done** when we can execute the following end-to-end on a single machine:

1. File **two real M2 requirements simultaneously** (e.g., *"Implement `SshTransport` over one-way SSH"* and *"Implement `HerderAdapter` fallback"*) on `aifragments-factory`.
2. Both run concurrently in isolated git worktrees via `rex` + `pi.dev`.
3. Complete **Discover -> Plan** and approve both plans using the embedded web `ask` / `brief` / `grill` gate workspace.
4. Watch both progress on the **Swimlane Kanban**, inspect one's **DAG Task History**, intervene or jump straight into its live **Rex pane** from the Web UI or TUI, and let **Implement -> Test -> Review / Cross-Arch / Docs** run autonomously.
5. Review diffs, arch/docs verdicts, and memory promotions at the **PR Gate**, approve, and merge real PRs into the repository.

---

## 4. Next Step — M0 Technical RFCs (Rust Workspace)

Before writing implementation code for M0, produce three short **M0 Technical RFCs** (under `docs/planning/rfcs/`) covering the highest-risk seams:
1. **RFC-001:** `RexAdapter` & One-Way SSH Bundle Sync Contract (including Rex client focus switching & `Herder` fallback interface).
2. **RFC-002:** `PiHarnessAdapter` Protocol (structured RPC/JSON mode + event normalization + PTY fallback).
3. **RFC-003:** DAG State Machine, Interactive Gate Schema (`ask`/`brief`/`grill`), and Hybrid Layered Memory Storage.
