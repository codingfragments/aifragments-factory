# Architecture Briefing & Decision Record: Workflow v2, First-Class Plans, Stacked PRs & Orthogonal Memory

> **Date:** 2026-12-16  
> **Status:** Locked (feeds [RFC-004](../rfcs/RFC-004-workflow-v2-plans-stacked-prs-orthogonal-memory.md), `docs/concepts.md`, and `docs/planning/roadmap.md`)  
> **Context:** Conducted immediately after Milestone M1a merged to `main` (`c5e8e19`) and before starting Milestone M1b (DAG Task-History Graph, 6-Pillar Factory Hub, Ratatui TUI).  
> **Briefing ID:** `bGq3kjBLclFmUNaWe7Ew4v`

---

## 1. Original Prompts & Scope

Before beginning M1b UI/TUI implementation, the operator requested a detailed architectural briefing and adversarial grill covering:

1. **Generalized state model & end-to-end flow configuration** (`enqueue -> discover -> discuss -> plan -> implement -> test/review -> push/pr -> merge -> doc`).
2. **Plans as first-class entities** where a planning stage can emit multiple Changes running `implement -> test/review -> push/pr -> merge` sequentially (or in parallel when independent).
3. **Non-harness human decision phases** where no coding-agent harness edits any file.
4. **Asynchronous PR review & merge stages** where PRs sit open waiting for review; a scheduled check or GitHub Action detects review comments (triggering a new `implement`/fix loop) and detects merges (advancing the entity), alongside optional harness-driven merges with a dedicated Persona.
5. **Canonical glossary** locking unambiguous names across Rust, SQLite, TypeScript, Web UI, TUI, and docs.
6. **Stacked PRs vs. Rebase-on-Main** — when to use each, squash-safe rebase mechanics, conflict handling, and hierarchical configuration.
7. **The concept of Workflows** — typed playbook catalogs, mixed workflows on the Swimlane Kanban, and where custom workflows live.
8. **Expanded Layered Memory** — evolving from M1a's linear 4-layer stack (`Global`, `Project`, `Repository`, `Run`) to support `Global`, `Project`, `Repository`, `Workflow-Type`, `Persona`, and workflow-configured `Task` memories.
9. **Project & Repository memory governance** — where they live, how they mutate, and when explicit approval vs. raising awareness applies.

---

## 2. Briefing Sections & Locked Decisions

### Section 1 — Glossary & Entity Hierarchy

**Core Idea:** Separate `Requirement` (top-level user ask), `Plan` (first-class versioned decomposition), `Change` (concrete mergeable PR unit), and `StageAttempt` (one execution/retry of a stage) to eliminate M1a's `1 Requirement = 1 PR` bottleneck.

```mermaid
erDiagram
    PROJECT ||--o{ REPOSITORY : contains
    PROJECT ||--o{ REQUIREMENT : tracks
    REQUIREMENT ||--o{ RUN : executes
    RUN ||--o{ PLAN : versions
    PLAN ||--o{ CHANGE : defines
    RUN ||--o{ STAGE_ATTEMPT : owns_attempts
    CHANGE |o--o{ STAGE_ATTEMPT : scopes_inner_attempts
    STAGE_ATTEMPT ||--o{ ARTIFACT : emits
    STAGE_ATTEMPT ||--o{ GATE_OR_WAIT : pauses_at
    WORKFLOW ||--o{ STAGE_SPEC : declares
    STAGE_SPEC }o--o| PERSONA : binds_when_harness
```

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| What canonical term should we use for the per-PR sub-unit produced by a Plan? | **Change (Recommended)** | — |
| Should we keep `Requirement` as the top-level entity name or rename it? | **Keep Requirement + `workflow_type` (Recommended)** | — |

---

### Section 2 — Generalized State Model: Harness, Human & External Wait Phases

**Core Idea:** Decouple **Stage** from **Harness** using explicit stage executor kinds:
- `kind: harness` — spawns interactive agent (`pi` + `factory-bridge.ts`) inside Rex with a `Persona` and isolated worktree.
- `kind: human` — zero harness, zero tokens, zero Rex pane; renders selected artifacts/forms in Web/TUI and awaits an explicit operator decision transition (`approve`, `revise`, `cancel`).
- `kind: wait` — zero harness, zero tokens; parks the entity in `WaitingForExternal` until a coordinator sensor emits a typed `ExternalEvent` (`pr.review_comment`, `pr.changes_requested`, `pr.ci_failed`, `pr.approved_and_green`, `pr.merged_externally`).

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| How should PR review comments, CI failures, and external merges be detected? | **Unified event API + scheduled poller first (Recommended)** | — |
| How should PR merging be modeled in workflows? | **Support both external detection & optional merge persona (Recommended)** | — |

---

### Section 3 — Configuring an End-to-End Flow (Workflow v2)

**Core Idea:** Express `enqueue -> discover -> discuss -> plan -> plan_signoff -> [1..N Changes: implement -> test_review -> pr_signoff -> push_pr -> pr_review_wait -> merge] -> doc` using orthogonal YAML primitives (`kind`, `board_column`, `memory`, `transitions`, and `change_loop`) with zero hardcoded stage IDs in `factory-engine`.

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| Which workflow composition model fits your needs best? | **Outer stages + single `change_loop` (Recommended)** | *"let's start with the simple and find it's limitations"* |
| Where should the `doc` stage run in a multi-Change Plan? | **Per-Change code docs + closing cross-cutting doc stage (Recommended)** | *"and the plan/workflow configures this, at the end i can see us having different workflow or plan patterns configured"* |

---

### Section 4 — Plans as First-Class Entities & Multi-Change Execution

**Core Idea:** `plan` emits structured `plan.yaml` + human-readable `plan.md`. The coordinator persists a versioned `Plan` entity owning 1..N `Change` entities (`id`, `title`, `target_repos`, `depends_on`, `acceptance_criteria`, optional `branch_strategy` override). Already-merged Changes remain immutable across Plan revisions (`Plan v1 -> Plan v2`).

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| How should multi-Change execution ordering work inside a Plan? | **Sequential default, optional `dependency_dag` parallelism (Recommended)** | — |
| How should mid-flight Plan invalidation behave when earlier Changes are already merged? | *(Initially left unresolved in briefing; settled in follow-up grill below)* **Configurable: `escalate_human` (default) or `auto_replan_v2` (Recommended)** | — |

---

### Section 5 — Stacked PRs vs. Rebase-on-Main Strategy & Configuration

**Core Idea:** Both strategies belong as overridable `delivery:` policies (`Global -> Project -> Workflow -> Plan`):
- **`rebase_on_main` (Default):** Clean linear history, zero restack churn; each Change starts from updated `origin/main` after the parent Change merges.
- **`stacked` (Opt-in):** Dependent Change N starts right after Change N-1 pushes its PR (`feat/ch-N` targeting `feat/ch-(N-1)`). On parent squash-merge, coordinator executes squash-safe `git rebase --onto origin/main <old_parent_sha>` and retargets the PR base to `main` via the external PR plugin (`pr.retarget_base`), strictly gated by Human Takeover Leases.

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| What should the default `branch_strategy` be for multi-Change Plans? | **Default `rebase_on_main`, opt-in `stacked` (Recommended)** | — |
| For stacked PRs, when should downstream branches restack? | **Restack on parent merge (Recommended)** | — |
| How should merge conflicts during rebase/restack be handled? | **Harness resolve + mandatory `test_review` re-run (Recommended)** | *"with an extra run of a merge verifier persona (or backed into the merge persona)"* |
| *(Follow-up grill)* Should conflict verification be a dedicated Persona or folded into an existing one? | **Dedicated `merge-verifier` Persona (Recommended)** | — |

---

### Section 6 — The Concept of Workflows & Multi-Playbook Catalogs

**Core Idea:** Workflows are a versioned catalog of typed engineering playbooks (`feature-sdlc`, `bugfix-fast`, `refactor-stacked`, `research-spike`, `doc-sync`), pinned per Run/Plan at launch time so template edits never corrupt active work.

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| How should mixed Workflow Types render on the Swimlane Kanban? | **Unified semantic board columns (Recommended)** | *"the semantic define the structure, the tasks can have and show a private state lable or name but need to mention the global semantic type,"* |
| Where should custom Workflow definitions live? | **Central catalog + opt-in trusted project override (Recommended)** | — |

---

### Section 7 — Expanded Layered Memory Architecture

**Core Idea:** Replace M1a's linear 4-layer stack with a **3-Axis / 6-Dimension Orthogonal Memory Matrix**:
- **Domain Scope Axis (WHAT):** `Global` → `Project` → `Repository`
- **Craft & Playbook Axis (HOW):** `Workflow-Type` + `Persona`
- **Task Memory Axis (THIS WORK — declared in Workflow YAML):** `Task` with `initiative` (shared across all Changes in a Plan) and `change` (isolated per Change PR loop, e.g., `review_comments`).

Each stage explicitly declares `memory.read` scopes + byte budgets and `memory.write` / `propose_promotions` targets so bundles stay focused, deterministic, and SHA-256 verifiable.

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| Should `Workflow-Type` and `Persona` be first-class Memory dimensions alongside `Global`, `Project`, `Repo`, and `Task`? | **Full 6-dimension orthogonal matrix (Recommended)** | — |
| Where should ephemeral Task Memory live during an Initiative/Plan? | **Coordinator-managed workspace files + SQLite index (Recommended)** | — |

---

### Section 8 — Project & Repo Memory Storage, Mutation & Governance

**Core Idea:** Pair **Hybrid Storage** with **3-Tier Governance**:
- **Factory Memory Git Repo:** Holds `global/`, `projects/<slug>/` (`topology.yaml`, cross-repo ADRs, contracts), `repos/<slug>/` (local/private repo quirks), `workflows/<id>/`, and `personas/<id>/`.
- **Optional `in_repo_memory_paths`:** Target repos can opt in to indexing and updating team-visible files (`AGENTS.md`, `docs/adr/`, `.factory/memory/`) directly inside the Change's own feature PR.
- **3-Tier Governance:**
  1. `strict_pr` — Global security policies, `topology.yaml`, and in-repo files (PR or strict approval; never silent auto-apply).
  2. `approval_gate` — Project ADRs & service contracts (1-click Accept/Edit/Reject diff card at gate).
  3. `auto_with_awareness` — Low-risk operational learnings (Repo build quirks, Persona & Workflow-Type tips): atomic Git commit in Factory Memory Repo + Unread Awareness Feed badge + 1-click **Acknowledge / Edit / Revert**.

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| Which storage model should we adopt for Project and Repository memories? | **Hybrid: Factory Memory Repo + optional in-repo paths (Recommended)** | — |
| *(Follow-up grill)* How should agent-proposed updates to `in_repo_memory_paths` be applied? | **Update inside the Change's own PR (Recommended)** | — |
| Which approval & awareness policy should govern memory changes? | **Tiered: Approval/PR for high-impact + Awareness Feed for low-risk (Recommended)** | — |

---

### Final Sequencing & Documentation Directives

| Question | Selected Option | Verbatim Operator Comment |
|---|---|---|
| How should we sequence these Workflow v2, Plan/Change, Stacked PR, and Memory decisions relative to M1b? | **Write RFC-004 & upgrade domain/engine before M1b UI/TUI (Recommended)** | — |
| What other workflow edge cases, glossary terms, or constraints do you want to add or grill next? | *(Open response)* | *"also, keep this briefing and my comments and decisions, as allways. persist it in the repo. this will be used when writing the detailed docs"* |

---

## 3. Master Decision Matrix (Quick Reference for Implementers & Doc Authors)

1. **Hierarchy:** `Project -> Repository (1..N)` and `Project -> Requirement (+ workflow_family) -> Run -> Plan (v1..vN) -> Change (1..N) -> StageAttempt (1..N, outer stages with change_id = NULL)`.
2. **Stage Executors:** `harness` | `human` | `wait` | `change_loop` — zero hardcoded stage IDs in engine.
3. **PR Sensors (Vendor-Neutral):** Unified `ExternalEvent` contract in core; ship zero-inbound scheduled GitHub poller as a minimal out-of-process JSON-RPC plugin (`plugins/factory-plugin-github/`) first; support optional GitHub Action / webhook push later.
4. **Merge Mode:** Both external merge detection (`pr.merged`) and optional harness `merge` stage (`release-operator` Persona).
5. **Workflow Composition:** Flat outer stages + single `change_loop`; `doc` timing configurable per workflow/plan (per-Change code docs + optional closing cross-cutting `doc` stage).
6. **Multi-Change Scheduling:** `sequential` default, opt-in `dependency_dag` parallelism; mid-flight plan invalidation configurable (`escalate_human` default, `auto_replan_v2` opt-in freezing merged Changes).
7. **Branch Strategy:** `rebase_on_main` default, opt-in `stacked` (restack on parent merge via `git rebase --onto` + base retargeting); merge conflicts run `careful-implementer` → dedicated `merge-verifier` Persona → mandatory `test_review`.
8. **Board & Catalog:** Unified semantic `board_column` structure + card-level private stage label displaying its semantic type; central Git workflow catalog + opt-in trusted project override.
9. **Memory Matrix:** 6 orthogonal dimensions (`global`, `project`, `repo`, `workflow_type`, `persona`, `task[initiative|change]`), coordinator-managed workspace files + SQLite index for Task memory, Hybrid storage (`in_repo_memory_paths` updated inside the Change's own PR), and 3-tier governance (`strict_pr`, `approval_gate`, `auto_with_awareness` with 1-click Acknowledge/Edit/Revert).
10. **Delivery Order:** Land RFC-004 + v2 domain/store/memory/engine foundation **before** building M1b's DAG Graph, 6-Pillar Hub, and Ratatui TUI.
