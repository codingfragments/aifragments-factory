# Phased Delivery & Dogfooding Roadmap

> **Strategy:** Ship a tight, single-node dogfooding MVP first — with clean M2/M3 adapter seams and meaningful hints for every future pillar — then use **M1** to build **M2** and **M3** in parallel.

---

## 1. Milestone Overview

| Milestone | Status | Objective | Strictly IN Scope | Explicitly Deferred |
|---|---|---|---|---|
| **M0: Walking Skeleton** | **Done** (`e9c20ff`, `37680b4`) | Prove the riskiest Rex + Pi + Coordinator seam end-to-end | Cargo workspace (`domain`, `store`, `transport[local+notify]`, `mux[rex]`, `harness[pi]`, `daemon`), `ts-rs` typegen, `factory-bridge.ts` (events, steering, takeover lease, settlement guard), Catppuccin Macchiato/Latte SvelteKit shell + SSE + **Static Demo Mode** + **Local Feedback Button** + `factoryd` lifecycle CLI | Full DAG, multi-repo worktrees, remote SSH, Herder, TUI |
| **M1a: Single-Node Factory Loop** | **Done** (`c5e8e19`) | Parallel multi-worktree SDLC runs with interactive gates | `factory-engine` 6-stage DAG + `RequirementWorkspace` (1..N repo worktrees + PR sets), `factory-memory` Layers 0–2 + FTS5, live web `ask`/`brief`/`grill` & `StageApproval` gates, deterministic + advisory Cross-Arch & Living-Docs checks, crash-safe reconciliation, SvelteKit **Swimlane Kanban** + Artifact/Cross-Arch viewer + 1-click Memory Promotion | Multi-Change Plans, zero-harness wait stages, DAG Graph, Ratatui TUI, full Hub editors |
| **M1b-Pre: Workflow v2, Plans/Changes, PR Sensors & Orthogonal Memory** | **Done** (`116808e`, `8948327`) | Land the generalized domain/engine/memory foundation **before** building M1b's UI/TUI so the cockpit is built once on the real model | First-class versioned `Plan` (owned by `Run`) → 1..N `Change` entities (`sequential` + opt-in `dependency_dag`, multi-repo PR aggregation), `StageKind` (`harness` / `human` / `wait` / `change_loop`), semantic `board_column` + private stage labels, vendor-neutral `ExternalEvent` API + out-of-process JSON-RPC GitHub PR sensor/ops plugin (`plugins/factory-plugin-github/`), optional `release-operator` merge stage, `rebase_on_main` + opt-in squash-safe `stacked` PRs + `merge-verifier` Persona, 6-dimension Orthogonal Hybrid Memory (`in_repo_memory_paths` in Change PR) + 3-tier Governance & crash-safe Awareness Feed | Multi-node SSH, Herder, full multi-vendor plugin SDK, multi-harness |
| **M1b: Full Dogfooding Cockpit** | **Implemented — Awaiting Live M1 Exit Check** (`af618ca`, `eb44cc3`, `9381586`) | Daily driver ready to build M2 in parallel | **Interactive Branching DAG Task-History Graph** (`Requirement -> Plan -> Changes -> StageAttempts`), 7-column semantic Swimlane Kanban on v2 + `HumanStageDecision` UI, **Full 6-Pillar Factory Hub** (Persona CRUD incl. `merge-verifier`/`docs-curator`, Workflow v2 Catalog, Persona Skills/Extensions & MCP Declarations, 6-Dimension Memory + Awareness Feed with 1-click Acknowledge/Revert, Node readiness, Built-in Plugins, Run Telemetry), **Ratatui Native TUI Cockpit** (`crates/factory-tui`: status, ASCII DAG, all 5 gate modals, feedback hotkey, one-key Rex jump, Catppuccin themes, `--demo`) | Multi-node SSH scheduling, cost/observability charts, multi-user auth/RBAC |
| **M2: Zero-Inbound Multi-Node Fleet, Intake & Plugin SDK** | **Next** (after M1 live dogfooding exit check) | Scale across remote boxes, open clean agent/tracker intake & integrate external ecosystems | One-way SSH `NodeTransport` (OpenSSH ControlMaster + multiplexed per-host SSH watcher + `tar \| ssh` sync + `rex -S ssh://HOST`) + portable multi-node `Repository` path resolution (`rel_path` / `git_url` mirrors); `HerderAdapter` fallback; pure `Queued` Requirement backlog + Generic Import API/CLI + `factory mcp` intake server; full/partial SQLite `factory export`/`import`; `max_concurrent_changes` + planning-phase concurrency/overlap analyzer (`RFC-006`); out-of-process JSON-RPC Plugin SDK with GitHub Issues → Linear tracker pollers, optional push bridge, and external Datadog Workspaces / `pup` CLI plugins outside core | Multi-tenant hosted SaaS, enterprise SSO |
| **M3: Multi-Harness, Cost Control & AI Observability** | Planned | Harden governance & multi-harness portability | Second harness adapter (Claude Code / Codex) + PTY fallback verification; advanced progress control & intervention playbooks; Session Insights (retroactive over M0+ SQLite event history); hard cost budgets & alerts; OTel + optional Datadog LLM Observability & Cost plugin | — |

---

## 2. M1 "Meaningful Hints" Checklist

Every future platform pillar must appear in M1 as a **real, working slice** backed by live schemas and data (no fake placeholders):

- [x] **Global Local Feedback & Static Demo Mode (M0 → M1b PR 3):** Persistent local feedback button across all Web views and `f` hotkey in `factory-tui` (stored in SQLite `feedback_items`) plus deterministic static/demo fixture mode (`factoryd --demo` / `?demo=1` / `factory-tui --demo`).
- [x] **6-Dimension Orthogonal Memory, FTS5 Promotions & Awareness Feed (M1a → M1b-Pre → M1b PR 2):** Live FTS5 search over Git-backed Markdown + read-only in-repo docs, atomic Tier-2 promotion proposals, and crash-safe Tier-3 Awareness Feed with 1-click Acknowledge and Git Revert. *(Follow-up: wire `compile_memory_slice_v2` into live stage-bundle construction alongside existing `compile_memory_slice`.)*
- [x] **Centralized Config, Personas & Workflow v2 Catalog (M1b PR 2):** Live Persona CRUD editor (`POST /api/personas`, `PUT`/`DELETE /api/personas/{id}`, primary model, ordered fallback chain, budget cap, lossless structured MCP allowlist editor, built-in `merge-verifier`/`docs-curator` protection) + exact Rust-synced Workflow v2 Catalog viewer & selector.
- [x] **Persona Skills, Extensions & MCP Declarations Audit (M1b PR 2):** Live Hub catalog aggregating Persona-declared skills, extensions, and Persona-layer MCP opt-in additions (written into isolated Pi agent profiles at launch). *(Follow-up: wire `local_registry_root` for live on-disk central skill/extension bundling in `factoryd`.)*
- [x] **Node Health & Toolchain Readiness View (M1a → M1b PR 2/3):** First-class `local` node entry displaying node identity, health status, transport/mux kind, and live `git`/`rex`/`pi` availability across both Web Hub and `factory-tui` (with `work_root` and optional SSH-host details displayed in the Web Hub). *(Follow-up: live per-node active worktree & Rex session/window/block inventory.)*
- [x] **Built-In Plugin Registry Visibility (M1a → M1b-Pre → M1b PR 2):** Live Hub & TUI listing of core built-in adapters (`local`, `rex`, `pi.dev`, `sqlite-ledger`) and their declared capabilities, while `plugins/factory-plugin-github/` runs out-of-process via `FACTORY_PR_PLUGIN_CMD`. *(Follow-up: register configured external JSON-RPC plugins and their discovered capabilities into the live snapshot `plugins` table.)*
- [x] **Telemetry & Cost Summary (M1a → M1b PR 2/3):** Aggregate Cost/Token/Cache-Read/Failover/Retry KPIs and per-run ledger populated from real SQLite event records across all runs.

---

## 3. M1 Dogfooding Exit Criterion

M1 is **done** when we can execute the following end-to-end on a single machine:

1. File **two real M2 requirements simultaneously** (e.g., *"Implement `SshTransport` over one-way SSH"* and *"Implement `HerderAdapter` fallback"*) on `aifragments-factory`.
2. Both run concurrently in isolated git worktrees via `rex` + `pi.dev`, decomposing into structured **Plans** with 1..N **Changes**.
3. Complete **Discover -> Discuss -> Plan** and approve both plans via zero-harness **`plan_signoff`** + embedded web `ask` / `brief` / `grill` gates.
4. Watch both progress on the **Swimlane Kanban** (unified semantic columns with per-card private stage labels), inspect a Run's branching **DAG Task History**, intervene or jump straight into its live **Rex pane** from the Web UI or Ratatui TUI, and let **`implement -> test_review -> push_pr -> pr_review_wait -> merge`** iterate autonomously (including PR review comment loops and optional stacked PR restacking).
5. Review diffs, Cross-Arch/Living-Docs verdicts, and Memory Proposals / Awareness Feed updates, and merge real PRs into the repository.

---

## 4. Technical RFCs & Decision Records

All major architectural seams are locked under `docs/planning/rfcs/`, `docs/planning/decisions/`, and `docs/planning/productBriefs/`:
1. **[RFC-001](rfcs/RFC-001-transport-multiplexer-sync.md):** `RexAdapter` & One-Way SSH Bundle Sync Contract (including Rex client focus switching & `Herder` fallback interface).
2. **[RFC-002](rfcs/RFC-002-pi-harness-adapter.md):** `PiHarnessAdapter` Protocol (`factory-bridge.ts`, takeover lease, failover, budget caps, PTY fallback).
3. **[RFC-003](rfcs/RFC-003-dag-gates-layered-memory.md):** M0/M1a Rust Workspace, DAG State Machine, Interactive Gate Schema (`ask`/`brief`/`grill`), and Initial 4-Layer Memory Storage.
4. **[RFC-004](rfcs/RFC-004-workflow-v2-plans-stacked-prs-orthogonal-memory.md):** Workflow v2 (`harness`/`human`/`wait`/`change_loop`), First-Class `Plan` & `Change` Entities, External PR Review/Merge Sensors, Stacked PRs + `merge-verifier`, and Orthogonal 6-Dimension Hybrid Memory + Awareness Feed *(backed by [Briefing & Decision Record](decisions/2026-workflow-v2-plans-memory-briefing.md))*.
5. **[RFC-005](rfcs/RFC-005-cli-packaging-release-homebrew.md):** Unified `factory` CLI, Embedded Web UI Assets, Cross-Platform Release Packaging & Homebrew Tap.
6. **[RFC-006](rfcs/RFC-006-intake-config-portability-bmad-parallelism.md):** Pure `Queued` Intake Backlog, Integration API & `factory mcp`, Phased External Tracker Import (Generic API/CLI → GitHub Issues → Linear), Multi-Node Portable `Repository` Paths (`rel_path` + `git_url` mirrors), Full/Partial SQLite `export`/`import`, and BMAD `max_concurrent_changes` + Planning-Phase Concurrency Analysis *(backed by [Product Briefing 2026-12-18](productBriefs/2026-12-18-intake-config-parallel-bmad-brief.md))*.

---

## 5. Optional Future Workflow & Methodology Ideas

All 10 shipped Workflow v2 playbooks (5 core + 5 methodology playbooks: GSD Waves, Superpowers TDD, OpenSpec Brownfield, Ralph Oracle, and BMAD Agile) are indexed in **[Workflow v2 Catalog & Index](../workflows/README.md)**.

Additional methodologies and orchestration extensions—including **GitHub Spec Kit (`speckit-constitution-v2`)**, **Kiro-style EARS SDD**, **Agent OS Standards Packs**, **Scheduled Compound Engineering Retro Loops**, **Multi-Model Council / Tournament Fan-Out (`StageKind::Fanout`)**, and **Persistent Issue-Graph Trackers (Beads / Gas Town / Linear / GitHub Issues)**—are explicitly marked as optional future enhancements and documented in **[Optional Future Workflow Enhancements & Roadmap Ideas](../workflows/future-roadmap.md)**.
