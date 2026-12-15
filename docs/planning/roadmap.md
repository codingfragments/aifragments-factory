# Phased Delivery & Dogfooding Roadmap

> **Strategy:** Ship a tight, single-node dogfooding MVP first — with clean M2/M3 adapter seams and meaningful hints for every future pillar — then use **M1** to build **M2** and **M3** in parallel.

---

## 1. Milestone Overview

| Milestone | Objective | Strictly IN Scope | Explicitly Deferred |
|---|---|---|---|
| **M0: Spine & Contracts** | Lock workspace, schemas & core adapter traits | Workspace layout, Coordinator Daemon + SQLite (WAL + FTS5), `NodeTransport` (`local`), `MultiplexerAdapter` (`rex` local), `HarnessAdapter` (`pi.dev` structured + PTY fallback contract), DAG state-machine schema, Persona & 4-Layer Memory schemas, Content-Addressed Bundle Builder, Raw event/usage telemetry logging | Remote SSH, Herder, second harness, out-of-process plugins, team auth |
| **M1: Single-Node Dogfooding MVP** | Use `aifragments-factory` daily to build M2 | Multi-project / multi-repo / isolated git worktree concurrency; configurable 6-stage SDLC DAG with Plan & PR human gates; web-native `ask` / `brief` / `grill` gate UX; v1 Cross-Architecture & Living-Docs check stages; Persona model fallback chain & budget cap; Git-backed Memory Layers 0–2 + promotion UI; SvelteKit + Tailwind v4 UI (**Swimlane Kanban** + **Graph Task History** + live output/steering + **Switch Rex Pane** button); **simple Native TUI Cockpit** (status, approvals, one-key Rex switch); **Meaningful-Hint views** for Config, Personas, Skills, Memory, Nodes, Plugins & Run Telemetry | Multi-node SSH scheduling, cost/observability charts, multi-user auth/RBAC |
| **M2: Zero-Inbound Multi-Node Fleet & Plugin SDK** | Scale across remote boxes & integrate external ecosystems | One-way SSH `NodeTransport` (OpenSSH ControlMaster + `rex -S ssh://HOST`); `HerderAdapter` fallback; remote push-bundle / pull-artifact sync; out-of-process JSON-RPC Plugin SDK; first optional plugins (GitHub/Linear + external Datadog Workspaces / `pup` CLI plugins outside core) | Multi-tenant hosted SaaS, enterprise SSO |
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

---

## 3. M1 Dogfooding Exit Criterion

M1 is **done** when we can execute the following end-to-end on a single machine:

1. File **two real M2 requirements simultaneously** (e.g., *"Implement `SshTransport` over one-way SSH"* and *"Implement `HerderAdapter` fallback"*) on `aifragments-factory`.
2. Both run concurrently in isolated git worktrees via `rex` + `pi.dev`.
3. Complete **Discover -> Plan** and approve both plans using the embedded web `ask` / `brief` / `grill` gate workspace.
4. Watch both progress on the **Swimlane Kanban**, inspect one's **DAG Task History**, intervene or jump straight into its live **Rex pane** from the Web UI or TUI, and let **Implement -> Test -> Review / Cross-Arch / Docs** run autonomously.
5. Review diffs, arch/docs verdicts, and memory promotions at the **PR Gate**, approve, and merge real PRs into the repository.

---

## 4. Recommended Next Step After Locking Runtime (Rust vs. Go)

Before writing implementation code for M0, produce three short **M0 Technical RFCs** (under `docs/planning/rfcs/`) covering the highest-risk seams:
1. **RFC-001:** `RexAdapter` & One-Way SSH Bundle Sync Contract (including Rex client focus switching & `Herder` fallback interface).
2. **RFC-002:** `PiHarnessAdapter` Protocol (structured RPC/JSON mode + event normalization + PTY fallback).
3. **RFC-003:** DAG State Machine, Interactive Gate Schema (`ask`/`brief`/`grill`), and Hybrid Layered Memory Storage.
