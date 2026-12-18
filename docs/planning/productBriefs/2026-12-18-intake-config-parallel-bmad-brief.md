# Product & Architecture Briefing: Factory Intake, Config Model & Parallel BMAD Flow

> **Date:** 2026-12-18  
> **Status:** Completed — Decisions Locked (feeds [RFC-006](../rfcs/RFC-006-intake-config-portability-bmad-parallelism.md) and [Roadmap](../roadmap.md))  
> **Briefing ID:** `bp_yjlixotYcctV6jKa_4g`  
> **Context:** Post-M1b architectural deep-dive answering where inbound requests land, how manual progression works, canonical config entities & override hierarchies, supported vs. planned request import paths, and an end-to-end parallel BMAD-style walkthrough.

---

## 1. Original Questions & Scope

The operator requested a comprehensive briefing covering:

1. **Inbound request landing & manual progression:** Where an imported or manually injected request lands in the workflow state machine, and how it progresses manually into implementation.
2. **Supported vs. planned request import paths:** What works today (`v0.1.0`) vs. planned external tracker integrations (GitHub Issues, Linear, Jira, APIs).
3. **Canonical config data elements & dependencies:** Reconciling mental-model terms (`project`, `repository`, `tasks/requirement`, `step`, `host/node`, `persona`, `workflow`, `agent harness`) with the canonical Rust contracts in `crates/factory-domain`.
4. **Configuration hierarchies & precedence:** What config layers, overrides, and security boundaries exist today vs. RFC-004 contracts.
5. **Hypothetical end-to-end BMAD walkthrough:** Tracing a single requirement from Linear or manual injection through Analyst → PM → Architect/SM → Sign-Off → parallel multi-artifact implementation (`dependency_dag` + `rebase_on_main` / `stacked`) → Closing Docs.
6. **Capturing open decisions & thoughts** to feed directly into an RFC.

---

## 2. Briefing Summary by Section

### Section 1 — Inbound Requests, Intake & Manual Progression
- Every Workflow v2 stage declares one of 7 global **Semantic Board Columns** (`intake`, `discover`, `plan`, `implement`, `verify`, `pr_and_merge`, `done`).
- In `feature-sdlc-v2`, stage 1 is `enqueue` (`kind: human`, `board_column: intake`) — a **zero-harness, zero-token, zero-Rex-pane** coordinator gate (`HumanStageDecision`) that parks the Run in `RunStatus::WaitingForHuman` until a human clicks `start` or `cancel`.
- **Identified `v0.1.0` gaps:** `RequirementStatus::Queued` exists in `factory-domain`, but today only `POST /api/requirements/start` exists — eagerly creating a `Run` + outer git worktree and requiring non-empty `target_repo_ids` before `enqueue`.

### Section 2 — Supported & Planned Ways to Import Requests
- **Live today (`v0.1.0`):** Web Mission Control modal, CLI (`factory run start` with `--desc-file` and custom `--workflow`), direct loopback HTTP `POST /api/requirements/start`, and local `FeedbackItem` backlog (`FeedbackStatus::Promoted` unwired).
- **Planned (`M2+`):** Out-of-process JSON-RPC 2.0 `VcsAndTrackerPlugin` pollers (zero-inbound networking, vendor-neutral core) and optional webhook/GitHub Action push bridges.
- **Schema gap:** `Requirement` lacks `source_plugin`, `external_id`, `external_key`, `external_url`, `priority`, and `labels` for idempotent external tracker deduplication.

### Section 3 — Canonical Entities, Name Corrections & Dependency Graph
- **Config-Time Entities:** `Project` (1..N `Repository`), `Workflow` (`WorkflowSpecV2` containing `WorkflowStageSpecV2`), `Persona` (`ResolvedPersona`), `Node` (`NodeTransport` + `MultiplexerAdapter`), `PluginRecord`, and the **Factory Memory Git Repo** (`topology.yaml` + 5 durable memory dimensions).
- **Runtime Entities:** `Requirement` → `Run` (pins immutable `workflow_yaml`) → `Plan` (`v1..vN`, `plan.yaml`) → `Change` (1..N mergeable PR units with isolated git worktrees) → `ChangeRepoPr` (1..N per-repo PRs) + `StageAttempt` (branching DAG nodes; `change_id = NULL` for outer stages) + `Gate` + `ExternalWait` + `ArtifactRecord` + `TaskMemoryEntry`.
- **Terminology Corrections:**
  - "Tasks / Requirement" splits into **`Requirement` → `Run` → `Plan` → `Change`** ("Task" in Factory refers specifically to ephemeral **Task Memory** scratchpads).
  - "Step" splits into declarative **`Stage`** (`WorkflowStageSpecV2`) and runtime **`StageAttempt`**.
  - "Host" is **`Node`**.
  - "Agent Harness" is the runtime **`HarnessAdapter`** seam (`pi.dev`, `generic-pty`, future Claude Code/Codex), not a persisted DB config table.

### Section 4 — Configuration Hierarchies, Scopes & Precedence
Six explicit override chains govern Factory (distinguishing live `v0.1.0` behavior from RFC-004 target contracts):
1. **Daemon & Runtime Infra *(Live)*:** Defaults (`~/.aifragments-factory/`) → Env vars (`FACTORY_URL`, `FACTORY_PR_PLUGIN_*`) → CLI flags (`--bind`, `--db`, `--work-root`, `--pr-plugin`).
2. **Workflow Resolution *(Partial in `v0.1.0`)*:** Built-in catalog + explicit per-Run YAML + immutable `Run.workflow_yaml` pin are **live**; Central Git Repo (`<factory_root>/workflows/*.yaml`) and opt-in repo override (`<repo>/.factory/workflows/*.yaml` when `trust_project_workflows: true`) are RFC-004 target contracts pending loader wiring.
3. **Delivery & Parallelism *(Partial in `v0.1.0`)*:** Workflow-level `WorkflowSpecV2.delivery` + `change_loop.execution` are **live**; `plan.yaml#delivery_override` is parsed in `plan_v2.rs` and applied on replan supersession, with initial `change_loop` activation propagation tracked for M2a.
4. **3-Layer Opt-In MCP Security Allowlist *(Partial in `v0.1.0`)*:** `Global Factory → Project → Persona` (`resolve_mcp_allowlist` in `factory-domain`; empty → `--no-mcp`; personal `~/.pi/agent/mcp.json` is never inherited; secrets strictly via `env_passthrough` var names). Live `v0.1.0` launches enforce the Persona layer; Global & Project MCP storage/UI are target contracts.
5. **Stage Execution Bundle & Trust *(Live)*:** `Project` (`trust_project_pi`, `strict_arch_blocking`) + `Stage` + `Persona` (`models` failover, `stage_budget_cap_usd`, `skills`, `extensions`, `mcp_allowlist`) → content-addressed Execution Bundle *(live v2 check-runner hook is a tracked follow-up)*.
6. **6-Dimension Orthogonal Memory & 3-Tier Governance *(Partial in `v0.1.0`)*:** Domain (`Global`, `Project`, `Repository` [Factory Repo + `in_repo_memory_paths`]) × Craft (`WorkflowType`, `Persona`) × Working (`Task`: `initiative` & `change`), governed by `strict_pr` / `approval_gate` / `auto_with_awareness`. FTS5, `task_memory_entries`, and Awareness Feed are **live**; `compile_memory_slice_v2` live bundle wiring is a tracked follow-up.

### Section 5 & Section 6 — Hypothetical BMAD Walkthrough & Parallel Implementation Artifacts
- Walkthrough requirement: **`LIN-412: Add Webhook Retry & Dead-Letter Queue`** across `atlas-commerce` (`api`, `worker`, `web`).
- BMAD phases map cleanly onto Workflow v2: Intake (`enqueue`, 0 tokens) → Analyst (`discover`) → PM (`discuss` with `ask`/`brief`/`grill`) → Architect + SM (`plan` → `plan.yaml` with 4 Changes) → Human Lead (`plan_signoff`, 0 tokens, `allow_plan_edit: true`) → Dev + QA (`execute_changes`, `execution: dependency_dag`) → Closing Docs (`doc`, `docs-curator`).
- Wave execution via `select_ready_changes`:
  - **Wave 1:** `ch-01-schema` (`api`)
  - **Wave 2 (parallel):** `ch-02-retry-worker` (`worker`, cross-repo logical `depends_on`) ⚡ `ch-03-dlq-api` (`api`, same-repo `depends_on` — stacks cleanly under `stacked`, or runs after merge under `rebase_on_main`)
  - **Wave 3:** `ch-04-dlq-ui` (`web`, depends on `ch-03-dlq-api`)
- Safety invariants preserved: lazy Change worktree materialization, no octopus-stacking (`>1` same-repo parents always wait for `main`), squash-safe restacking + `merge-verifier` conflict auditing, mid-flight `Plan v1 → v2` supersession preserving already-merged Changes, and Human Takeover Lease (`PausedForTakeover`).

### Section 7 — Open Design Ledger & `v0.1.0` Wiring Gaps
Separated the four open design decisions below from already-tracked `v0.1.0` follow-up wiring (`v2` check-runner, `compile_memory_slice_v2` live bundle hook, external plugin registration into snapshot `plugins` table).

---

## 3. Locked Decisions & Verbatim Operator Feedback

| Topic | Locked Choice | Verbatim Operator Note |
|---|---|---|
| **1. Inbound Request Landing** | **Pure `Queued` Backlog + Run Start** | *"we may need to think about an mcp so that agents can enque new requirments, and an api access for integrations"* |
| **2. External Import Priority** | **Generic Import API / CLI First** | *"followed by github and then linear"* |
| **3. Config Storage & Portability** | **Git Config Repo + SQLite Store** | *"but i need a way to export sqllite content (fully or partially) for sharing and backup purpose"* |
| **4. BMAD & Parallelism Enhancements** | **Add `max_concurrent_changes` Cap** | *"also, have a planing phase detect possible dependencies that limit concurrency"* |
| **5. Next Step & Standing Rule** | **Draft an RFC from These Decisions** | *"and document the brief itself in a productBriefs subfolder of planing, do this for every Brief in this project from now on, make sure to remember this ask"* |

---

## 4. Inline Review Comments & Resolution

### Comment on Section 3 (`Repository.local_path`)
- **Quote:** `local_path`
- **Operator Question:** *"how can local path be consistent across multiple nodes, can it be a relative path to a project root directory ?"*
- **Resolution (specified in [RFC-006 §3](../rfcs/RFC-006-intake-config-portability-bmad-parallelism.md#3-multi-node-consistent-repository-path-resolution)):**
  - **Yes — great catch.** Passing a single absolute `Repository.local_path` directly to `git -C` works for M1 single-node notebooks (`crates/factory-engine/src/worktrees.rs`) but breaks on M2 multi-node fleets where macOS and Linux nodes have different home/workspace roots.
  - **Canonical multi-node model:** Add optional `Repository.rel_path` (validated relative to a project root, rejecting `..` and leading `/`) and `Repository.git_url` (canonical remote for managed bare mirror clones under `<node.work_root>/mirrors/<project>/<repo>.git`), paired with `Node.projects_root` and optional per-`(Node, Project)` / per-`(Node, Repository)` overrides.
  - Legacy `Repository.local_path` remains supported as an M1 local fallback, while `rel_path` + `git_url` make both multi-node scheduling and SQLite config exports (`factory export --redact-paths`) cleanly portable.

---

## 5. Resulting Artifacts

- **Technical RFC:** [RFC-006: Request Intake, Multi-Node Repo Paths, SQLite Portability & BMAD Concurrency Analysis](../rfcs/RFC-006-intake-config-portability-bmad-parallelism.md)
- **Roadmap Update:** [docs/planning/roadmap.md](../roadmap.md) (RFC index & M2 alignment)
- **Standing Project Rule:** Recorded in repository `AGENTS.md` so every future `brief_user` briefing in `aifragments-factory` is archived under `docs/planning/productBriefs/`.
