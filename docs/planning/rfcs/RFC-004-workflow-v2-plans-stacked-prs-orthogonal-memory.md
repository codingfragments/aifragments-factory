# RFC-004: Workflow v2, First-Class Plans & Changes, External PR Sensors, Stacked PRs & Orthogonal Memory

> **Status:** Accepted Design Contract (Pre-M1b Foundation — Stress-Tested v2)  
> **Depends On:** [RFC-001](RFC-001-transport-multiplexer-sync.md), [RFC-002](RFC-002-pi-harness-adapter.md), [RFC-003](RFC-003-dag-gates-layered-memory.md)  
> **Decision Record:** [2026 Workflow v2, Plans & Memory Briefing](../decisions/2026-workflow-v2-plans-memory-briefing.md)  
> **Scope:** Generalizes M1a's single-PR 6-stage harness loop into a multi-Change, playbook-driven engineering factory with zero-harness human & external-wait stages, vendor-neutral external PR sensors, squash-safe stacked PRs, and a 6-dimension Hybrid Orthogonal Memory system.

---

## 1. Motivation & Design Principles

Milestone M1a proved the end-to-end single-node factory loop (`factory-memory` + `factory-engine` + `factoryd` + SvelteKit UI), while revealing four structural ceilings to resolve before building the M1b DAG Task-History Graph, 6-Pillar Hub, and Ratatui TUI:

1. **1 Requirement = 1 PR assumption:** Real planning frequently decomposes a `Requirement` into 2..N sequential or stacked PRs (`Change`s), each running its own `implement -> test_review -> push_pr -> pr_review_wait -> merge` loop.
2. **Every stage assumed a live Harness:** Pure human decision phases (`enqueue`, `plan_signoff`) and multi-hour PR review waits (`pr_review_wait`) must consume **zero LLM tokens**, spawn **zero Rex panes**, and advance deterministically on operator clicks or external PR events.
3. **Hardcoded SDLC shape:** Fast bugfixes, stacked refactors, doc-syncs, and no-PR research spikes need distinct, versioned **Workflows** coexisting cleanly on one Project Swimlane Kanban.
4. **Linear 4-layer memory ceiling:** `Workflow-Type`, `Persona`, and workflow-configured `Task` memories are **orthogonal** to `Global / Project / Repository` domain layers, and operational learnings need a crash-safe, non-blocking **Awareness Feed** with conflict-safe 1-click Revert.

### Preserved Core Invariants
- **Zero-Inbound Networking:** Coordinator-initiated polling works behind NAT on laptops with zero inbound tunnels; optional webhook / GitHub Action push bridges feed the exact same `ExternalEvent` seam via out-of-process plugins.
- **Vendor-Neutral Core:** Zero vendor-specific code (no GitHub API calls, no `gh` CLI logic, no Linear/Datadog code) inside `crates/factory-*`. Scheduling, normalized `ExternalEvent` ingestion, durable deduplication cursors, and state transitions live in core; GitHub polling, PR base retargeting, and PR merging attach via a minimal out-of-process JSON-RPC 2.0 stdio plugin (`plugins/factory-plugin-github/`).
- **Human Agency Always Wins:** A `PausedForTakeover` lease on a `Change` worktree is checked right before every destructive or mutating operation (`rebase`, `push --force-with-lease`, `retarget_base`, `merge_pr`, worktree teardown, and automatic stage advancement). External sensors may still record durable observations while paused, but execution stays frozen until explicit handback.
- **Single Source of Truth (`ts-rs`):** All new domain, event, workflow, and HTTP/SSE contracts live in `crates/factory-domain` and export to `web/src/lib/generated/`.

---

## 2. Canonical Glossary & Entity Hierarchy

```mermaid
erDiagram
    PROJECT ||--o{ REPOSITORY : owns
    PROJECT ||--o{ REQUIREMENT : tracks
    REQUIREMENT ||--o{ RUN : executes
    RUN ||--o{ PLAN : versions
    PLAN ||--o{ CHANGE : defines
    CHANGE ||--o{ CHANGE_REPO_PR : tracks_per_repo
    RUN ||--o{ STAGE_ATTEMPT : owns_attempts
    CHANGE |o--o{ STAGE_ATTEMPT : scopes_inner_attempts
    STAGE_ATTEMPT ||--o{ ARTIFACT : emits
    STAGE_ATTEMPT ||--o{ GATE : human_gates
    STAGE_ATTEMPT ||--o{ EXTERNAL_WAIT : external_waits
```

> **Optional Change ownership on `StageAttempt`:** Outer stages (`enqueue`, `discover`, `discuss`, `plan`, `plan_signoff`, `doc`) and legacy M1a runs have `change_id = NULL`. Inner `change_loop` stages and implicit singleton delivery workflows bind `StageAttempt` to `(run_id, change_id)`.

### Naming Taxonomy (Separating Kind, Family, and Versioned Template)

| Identifier | Example | Purpose |
|---|---|---|
| `requirement.workflow_family` | `feature-sdlc`, `bugfix-fast`, `refactor-stacked`, `research-spike`, `doc-sync` | Stable playbook family name used for UI filtering AND as the canonical key for **`WorkflowType` Memory** (`workflows/<workflow_family>/*.md`) so learnings survive `v2 -> v3` template bumps! |
| `workflow.id` | `feature-sdlc-v2`, `bugfix-fast-v2` | Specific versioned Workflow template ID selected at launch. |
| `runs.workflow_yaml` | *(full YAML snapshot)* | Immutable pinned copy frozen per Run so editing catalog files never corrupts in-flight work. |

| Term | Canonical Definition | Persistence |
|---|---|---|
| **Project** | Logical product/system owning 1..N `Repository` records, cross-repo `topology.yaml`, `trust_project_pi`, `trust_project_workflows` (default `false`), and memory governance overrides. | `projects` |
| **Repository** | Concrete Git repository (`local_path`, `default_branch`, `arch_role`, optional `in_repo_memory_paths`). | `repositories` |
| **Requirement** | Top-level user ask / work item tagged with `workflow_family`. | `requirements` |
| **Workflow** | Reusable declarative YAML playbook stored in Git (`<factory_root>/workflows/*.yaml`, plus opt-in trusted project override) and pinned onto `runs.workflow_yaml`. | Git catalog + `runs.workflow_yaml` |
| **Run** | Live execution instance of a `Workflow` for a `Requirement`. Owns outer stages and 0..N versioned `Plan`s (at most one `active`). | `runs` |
| **Plan** | First-class, versioned entity (`version = 1, 2, ...`, `implicit: bool`) backed by validated `plan.yaml` + `plan.md`, declaring an ordered DAG of 1..N `Change`s plus optional `delivery_override`. | `plans` |
| **Change** | One concrete, mergeable delivery unit spawned from a `Plan` (1 single-repo PR or 1 coordinated cross-repo PR set) owning isolated worktrees, per-repo PR state (`change_repo_prs`), and inner `StageAttempt`s. | `changes` + `change_repo_prs` |
| **Stage** | Declarative step in a Workflow with `kind`, private `label`/`id`, global semantic `board_column`, memory rules, cycle cap, and named `transitions`. | Inside `WorkflowSpecV2` |
| **StageAttempt** | One execution or retry of a Stage (outer Run-scoped or Change-scoped) — a node in the Task-History DAG. | `stage_attempts` |
| **Persona** | Versioned execution profile bound strictly to `kind: harness` stages (including `merge-verifier`, `release-operator`, `docs-curator`). | `personas` |

---

## 3. Generalized Stage Executor Model, Gates & State Machine

### 3.1 Four Stage Executor Kinds (`StageKind`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StageKind {
    /// Spawns an interactive coding agent (Pi + factory-bridge.ts) inside Rex with a Persona.
    Harness,
    /// Pure human decision phase in Web UI / TUI: zero harness, zero tokens, zero Rex pane.
    Human,
    /// Asynchronous external wait (PR review / CI / merge): zero harness, zero tokens.
    Wait,
    /// Structured fan-out executing inner stages for each Change declared in the active Plan.
    ChangeLoop,
}
```

### 3.2 Semantic Board Columns + Private Stage Labels

Every stage declares a global **`SemanticBoardColumn`** that defines the Swimlane Kanban structure, while every card visibly displays **both** its workflow's private stage label/ID (e.g., `Architecture Discussion`, `PR Awaiting Review`) **and** its global semantic column badge:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SemanticBoardColumn {
    Intake,     // enqueue, triage
    Discover,   // discover, discuss, reproduce
    Plan,       // plan, plan_signoff
    Implement,  // implement, conflict_resolve
    Verify,     // test, test_review, merge_verify
    PrAndMerge, // pr_signoff, push_pr, pr_review_wait, merge
    Done,       // doc, completed, cancelled
}
```

### 3.3 Unified State Machine (Cleanly Separating Mid-Stage Gates vs. Human Stages)

Add `WaitingForExternal` to `RunStatus`, `StageAttemptStatus`, and `ChangeStatus`:

```mermaid
stateDiagram-v2
    [*] --> Queued
    Queued --> Running : kind=harness (spawn Rex + Pi + Persona)
    Queued --> WaitingForHumanStage : kind=human (open HumanStageDecision gate, 0 tokens)
    Queued --> WaitingForExternal : kind=wait (register ExternalWait sensor, 0 tokens)

    Running --> WaitingForWorkerGate : mid-stage ask / brief / grill tool
    WaitingForWorkerGate --> Running : .res.json delivered (resumes SAME harness)
    Running --> PausedForTakeover : human keyboard input in Rex pane
    PausedForTakeover --> Running : explicit handback (or NeedsIntervention if latched)
    Running --> NeedsIntervention : budget / failover / retry / invalid artifact
    Running --> TransitionEval : StageCompleted(transition)

    WaitingForHumanStage --> TransitionEval : operator picks named transition (consumes gate + attempt)
    WaitingForExternal --> TransitionEval : ExternalEvent or manual override matches transition

    TransitionEval --> Queued : next / backtrack / next Change
    TransitionEval --> Completed : $completed / $change_done
    TransitionEval --> Cancelled : $cancelled
    TransitionEval --> NeedsIntervention : $needs_intervention
```

### 3.4 Gate Classes & Coordinator-Only Consumption Contract

Partition `GateType` explicitly into two disjoint classes so worker-delivery reconciliation and coordinator-only reconciliation can never collide:

| Gate Class | `GateType` Variants | Requires `.res.json` Delivery? | Consumer & Lifecycle Effect |
|---|---|---|---|
| **Worker-Delivered** | `Ask`, `Brief`, `Grill` | **Yes** (`reconcile_undelivered_gates`) | Writes `<stage_dir>/gates/<gate_id>.res.json`; marks `delivered_at_ms`; **resumes the existing running harness** (`WaitingForHuman -> Running`, never advances workflow). |
| **Coordinator-Only (Legacy v1)** | `StageApproval` | **No** (excluded from `.res.json` & worker pending counts) | Belongs to an already-completed `Pass` attempt; `advance_after_stage_gate` consumes `gates.consumed_at_ms`. |
| **Coordinator-Only (v2 Human Stage)** | `HumanStageDecision` | **No** (excluded from `.res.json` & worker pending counts) | Belongs to an **unconsumed** `WaitingForHuman` `kind: human` attempt (`mux_handle = NULL`, `persona_id = NULL`). |

**Transactional `consume_human_stage_decision(run_id, gate_id)` contract:**
1. Runs under per-run async lock (`run_lock`).
2. Validates `response.transition` is a declared key in `stage.transitions` (before persisting `resolve_gate`!).
3. Validates `attempt_id` is current & unconsumed (`consumed_at_ms IS NULL`), belongs to the `active` Plan version (if Change-scoped), and has no active `PausedForTakeover`.
4. Atomically commits in one `BEGIN IMMEDIATE` transaction:
   - `gates.consumed_at_ms = now_ms`
   - `stage_attempts.status = 'succeeded'`, `stage_attempts.ended_at_ms = now_ms`, `stage_attempts.consumed_at_ms = now_ms`
   - Optional structured Plan edits (when `allow_plan_edit: true` on `plan_signoff`)
   - Next transition (`Queued` next attempt, `change_loop` fan-out, `$completed`, or `$cancelled`).
5. Startup and periodic reconciliation (`reconcile_unconsumed_coordinator_gates`) recovers both `StageApproval` and `HumanStageDecision` gates idempotently after a crash.

---

## 4. Declarative Workflow v2 YAML & Harness Outcome Contract

### 4.1 v2 Harness Outcome Contract (`StageOutcome`)

Legacy v1 `StageVerdict` only had 4 fixed variants (`Pass`, `BacktrackImplement`, `BacktrackPlan`, `NeedsHuman`). Workflow v2 generalizes `HarnessEvent::StageCompleted` cleanly while remaining 100% backward-compatible with v1 bridges:

```rust
// Inside HarnessEvent::StageCompleted:
StageCompleted {
    verdict: StageVerdict,
    /// Optional explicit v2 transition key (e.g. "pass", "re_discover", "plan_broken", "conflict", "fail").
    /// When omitted (legacy v1 bridge), mapped deterministically from `verdict`:
    /// Pass -> "pass", BacktrackImplement -> "backtrack_implement",
    /// BacktrackPlan -> "backtrack_plan", NeedsHuman -> "$needs_intervention".
    #[serde(default)]
    transition: Option<String>,
    summary: String,
    #[ts(type = "number")]
    ts_ms: i64,
}
```

When a harness emits an unrecognized `transition` key not present in `stage.transitions`, the engine refuses silent fallback and escalates cleanly to `NeedsIntervention`.

**Durable Persistence Across Crash Recovery:** The resolved transition key is persisted atomically in `stage_attempts.outcome_transition` inside `ingest_stage_events_with_transition_and_artifacts` (alongside `verdict` and `last_event_offset`). `reconcile_unconsumed_completions` ALWAYS reads `stage_attempts.outcome_transition` verbatim (falling back to the legacy v1 `verdict -> transition` mapping ONLY when `outcome_transition IS NULL`), guaranteeing non-default transitions such as `verdict: Pass, transition: "re_discover"` survive crashes identically!

### 4.2 Static Validation Rules (Enforced at Load & Launch Time)

1. **Scope-constrained control targets:**
   - Outer stages may target another outer stage ID, `$completed`, `$cancelled`, or `$needs_intervention`. (`$change_done` and `$replan` are **forbidden** outside `change_loop`.)
   - Inner `change_loop` stages may target another inner stage ID, `$change_done`, `$replan`, or `$needs_intervention`. (`$completed` and `$cancelled` are **forbidden** inside `change_loop` so one Change can never prematurely terminate the entire Run!)
2. **Executor purity & required fields:**
   - `kind: harness` MUST declare `persona` (non-empty) and `max_retries >= 1`. `outputs`, `memory`, and `artifact_inputs` are optional (defaulting to `[]` / default read policy).
   - `kind: human` and `kind: wait` MUST NOT declare `persona` and MUST declare `max_cycles >= 1` if participating in any cycle.
   - At most one `kind: change_loop` stage per workflow.
3. **Mathematical cycle bounding (zero unbounded cycles or subcycles):**
   - Construct the full directed transition graph `G = (V, E)` over ALL transition edges in each scope.
   - Let `V_unbounded` be all vertices in `V` that do NOT declare an explicit positive cycle cap (`max_retries >= 1` for `harness`, `max_cycles >= 1` for `human`/`wait`).
   - Run Kahn's topological sort on the induced subgraph `G[V_unbounded]`: **the workflow is rejected unless `G[V_unbounded]` is strictly acyclic!** This mathematically proves every cycle — including nested subcycles inside larger SCCs — traverses at least one bounded vertex.
   - Counters are scoped strictly to `(run_id, change_id_or_outer, stage_id)`. Exceeding any cap deterministically transitions to `$needs_intervention`.
4. **Delivery, Memory & Artifact-Input Bounds:**
   - `branch_strategy` is strictly `rebase_on_main | stacked` (parallelism is controlled strictly via `execution: sequential | dependency_dag`).
   - Every `memory.read` entry (including `task`) carries an explicit `max_bytes` (or inherits `memory_defaults.task_max_bytes`, default `8192`).
   - Large full-fidelity inputs (such as conflict diffs for `merge-verifier`) are delivered via **`artifact_inputs`** — immutable, SHA-256-verified files materialized under `<stage_dir>/inputs/` with **no byte truncation**; missing or digest-mismatched required `artifact_inputs` fail closed (`NeedsIntervention`).
   - `in_repo_memory_editable: true` is permitted on any `change_loop` stage operating inside a Change's own isolated worktree (pre-PR or open-PR, so edits land in that Change's PR), and is **forbidden** on post-merge outer stages (such as closing `doc`).

### 4.3 Reference End-to-End Workflow (`feature-sdlc-v2` — Passes Every Validator Rule!)

```yaml
id: feature-sdlc-v2
version: 2
workflow_family: feature-sdlc
description: Enqueue, discover, discuss, plan 1..N Changes, PR review/merge loop, and closing docs.

memory_defaults:
  task_max_bytes: 8192

delivery:
  branch_strategy: rebase_on_main          # rebase_on_main | stacked
  on_plan_invalidated: escalate_human      # escalate_human | auto_replan_v2
  max_plan_revisions: 3                    # Bounds `plan_invalidated -> plan` cycles!
  stacked:
    start_next_after: push_pr              # test_review | push_pr | pr_approved
    restack_timing: on_parent_merge        # on_parent_merge | eager
    retarget_base: true                    # Vendor-neutral! Implemented by PR plugin.
    push_mode: force_with_lease_expected_sha
  rebase_on_main:
    auto_rebase_before_pr: true
    auto_rebase_on_main_drift: on_merge
  conflict_policy:
    mode: harness_resolve                  # harness_resolve | human_gate
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash

task_memory:
  initiative:
    - { key: discovery_notes, file: discovery.md }
    - { key: decisions, file: decisions.md }
    - { key: plan_spec, file: plan.yaml }
  change:
    - { key: impl_notes, file: impl-notes.md }
    - { key: review_comments, file: review-comments.json }
    - { key: conflict_summary, file: conflict-summary.md }

stages:
  - id: enqueue
    label: "Triage & Enqueue"
    kind: human
    board_column: intake
    max_cycles: 1
    prompt: "Confirm target repos, priority, and delivery overrides before spending tokens."
    transitions:
      start: discover
      cancel: $cancelled

  - id: discover
    label: "Codebase Discovery"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2                         # Bounds `discuss -> re_discover -> discover`!
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
        - { scope: persona, max_bytes: 6144 }
      write: [task.initiative.discovery_notes]
    outputs: [discovery.md]
    transitions:
      pass: discuss

  - id: discuss
    label: "Architecture Discussion"
    kind: harness
    board_column: discover
    persona: staff-architect
    max_retries: 3                         # Bounds `plan_signoff -> back_to_discuss`!
    interactive_tools: [ask, brief, grill]
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 8192 }
        - { scope: task, keys: [initiative.discovery_notes], max_bytes: 8192 }
      write: [task.initiative.decisions]
    outputs: [decisions.md]
    transitions:
      pass: plan
      re_discover: discover

  - id: plan
    label: "Multi-Change Planning"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 4                         # Bounds `plan_signoff -> revise` and replans!
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
        - { scope: task, keys: [initiative.discovery_notes, initiative.decisions], max_bytes: 12288 }
      write: [task.initiative.plan_spec]
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff

  - id: plan_signoff
    label: "Plan Sign-Off"
    kind: human
    board_column: plan
    max_cycles: 4
    review_artifacts: [plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: execute_changes
      revise: plan
      back_to_discuss: discuss
      cancel: $cancelled

  - id: execute_changes
    label: "Change Delivery Loop"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential                  # sequential | dependency_dag
    transitions:
      all_merged: doc                      # Set `$completed` on workflows without closing docs
      plan_invalidated: plan
    stages:
      - id: implement
        label: "Implement Change"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.plan_spec, change.review_comments], max_bytes: 12288 }
          write: [task.change.impl_notes]
          in_repo_memory_editable: true    # Edits to `in_repo_memory_paths` ride in this Change's PR!
        transitions:
          pass: test_review
          plan_broken: $replan

      - id: test_review
        label: "Test, Review & Arch Check"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        outputs: [test-report.json, review.md, arch-check.json, docs-diff.md]
        transitions:
          pass: pr_signoff
          backtrack_implement: implement
          backtrack_plan: $replan

      - id: pr_signoff
        label: "Pre-PR Sign-Off"
        kind: human
        board_column: pr_and_merge
        max_cycles: 5
        review_artifacts: [review.md, engine-arch-check.json, docs-diff.md]
        transitions:
          approve: push_pr
          revise: implement

      - id: push_pr
        label: "Push & Open/Update PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait

      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor                # Vendor-neutral plugin capability name!
          poll_interval_secs: 90
          config:                          # Opaque JSON passed to external plugin
            ignore_authors: ["dependabot[bot]"]
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve   # Triggered by coordinator when parent-merge restack conflicts!
          closed_without_merge: $needs_intervention
          approved_and_green: merge            # Omit to wait strictly for manual merge
          merged_externally: $change_done

      - id: merge
        label: "Automated Merge"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        memory:
          read:
            - { scope: repo, max_bytes: 6144 }
            - { scope: persona, max_bytes: 4096 }
            - { scope: task, keys: [initiative.plan_spec], max_bytes: 8192 }
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: conflict_resolve

      - id: conflict_resolve
        label: "Resolve Rebase Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 2
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        memory:
          read:
            - { scope: repo, max_bytes: 8192 }
            - { scope: task, keys: [initiative.plan_spec, change.conflict_summary], max_bytes: 12288 }
        outputs: [conflict-resolution.md]
        transitions:
          pass: merge_verify

      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 2                     # Bounds `merge_verify -> fail -> conflict_resolve`!
        # Full, hash-pinned, untruncated diffs materialized in `<stage_dir>/inputs/` (fail-closed if missing/mismatched!):
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        memory:
          read:
            - { scope: repo, max_bytes: 8192 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.plan_spec, change.conflict_summary], max_bytes: 12288 }
        outputs: [merge-verify.md]
        transitions:
          pass: test_review                # Flows through test_review -> pr_signoff -> push_pr!
          fail: conflict_resolve

  - id: doc
    label: "Closing Docs & Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.plan_spec, initiative.decisions], max_bytes: 12288 }
      propose_promotions: [project, repo, workflow_type, persona]
      in_repo_memory_editable: false       # All Changes already merged; emits Factory Memory promotions only!
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
```

### 4.4 Built-In Workflow Catalog & Implicit Singleton Execution Owner

| Template ID | `workflow_family` | Execution Owner | Shape |
|---|---|---|---|
| `feature-sdlc-v2` | `feature-sdlc` | Explicit `Plan` → 1..N `Change`s | Full flow above |
| `bugfix-fast-v2` | `bugfix-fast` | **Implicit singleton `Plan` (`implicit=true`) + singleton `Change` (`slug="default"`)** | `reproduce -> implement -> test_review -> push_pr -> pr_review_wait -> merge` |
| `refactor-stacked-v2` | `refactor-stacked` | Explicit `Plan` → 1..N `Change`s (`branch_strategy: stacked`, `strict_arch_blocking: true`) | `discover -> plan -> plan_signoff -> execute_changes -> doc` |
| `research-spike-v2` | `research-spike` | **Run-only (zero Plans, zero Changes, zero PRs)** | `discover -> discuss -> brief_signoff(human) -> doc` |
| `doc-sync-v2` | `doc-sync` | **Implicit singleton `Plan` + singleton `Change`** | `discover -> doc -> pr_signoff(human) -> push_pr -> pr_review_wait` |

- **Why implicit singleton `Plan`/`Change` for `bugfix-fast-v2` and `doc-sync-v2`?** Every delivery workflow with PR waits shares one uniform `Change` + `change_repo_prs` + `ExternalEvent` machinery, while non-delivery workflows (`research-spike-v2`) stay genuinely Plan/PR-free!
- **Catalog storage:** Central Git-backed Factory Config/Memory Repo (`<factory_root>/workflows/*.yaml`), with optional repo override (`<repo>/.factory/workflows/*.yaml`) honored **only** when `project.trust_project_workflows == true` (default `false`).

---

## 5. First-Class `Plan`, Multi-Repo `Change`s & Replanning Semantics

### 5.1 Active Plan Uniqueness, Replanning & Supersession
1. **Single Active Plan:** Partial unique index guarantees at most one `plans.status = 'active'` row per `run_id`.
2. **Supersession Rules (`on_plan_invalidated`):**
   - `escalate_human` *(default)*: Halts unstarted Changes and transitions Run to `NeedsIntervention`; operator chooses **Replan (`Plan v2`)**, **Patch Current Change**, or **Split Requirement**.
   - `auto_replan_v2` *(opt-in, bounded by `delivery.max_plan_revisions`)*:
     - If any non-merged Change currently holds `PausedForTakeover`, supersession **pauses in `NeedsIntervention`** instead of tearing down or hijacking an active human terminal!
     - Otherwise, all non-merged Changes from `Plan v1` are atomically marked `status = 'superseded'` (invalidating their open `external_waits` and pending coordinator gates; open remote PRs are recorded as `superseded` and left intact for human cleanup or draft conversion).
     - Already-`Merged` Changes are carried forward as immutable `Merged` entries into `Plan v2`.
     - Late events or webhook payloads referencing a `Superseded` Plan/Change/wait are archived for audit and **deterministically ignored** (zero state mutation).
3. **Run Status Aggregation Across Concurrent Changes (`dependency_dag`):**
   When multiple Changes execute concurrently, `runs.status` computes deterministically by strict priority:
   `PausedForTakeover` > `NeedsIntervention` > `WaitingForHuman` > `Running` > `WaitingForExternal` > `Queued` > `Completed`.
4. **Pinned Task Memory Revisions:** Every `task_memory_entries` update increments `revision` (and stores immutable `content_sha256`). Each stage attempt's bundle manifest records the exact `(mem_key, revision, content_sha256)` sliced, so revising `plan.yaml` in `Plan v2` never rewrites the audit trail of earlier attempts.

### 5.2 Multi-Repository `Change` PR Set Aggregation & Merge-Eligibility Invariant

A single `Change` (such as `ch-03-sdk-web` spanning `[atlas-sdk, atlas-web]`) owns one `change_repo_prs` row per affected repository (recording `repo_id`, `branch`, `base_branch`, `merge_order`, `pr_number: Option<u32>`, `expected_head_sha`, `remote_head_sha`, `pre_push_remote_sha`, `pending_push_head_sha`, `parent_change_id`, `branch_point_sha`, `restack_state`, `merge_commit_sha`, `state`, `cursor_json`).

**Per-Repository Merge Eligibility Invariant (Mandatory for Stacked & Multi-Repo Safety):**
A `change_repo_prs` entry is eligible for automated `merge` (`approved_and_green -> merge`) OR counted as integrated toward `merged_externally -> $change_done` **ONLY IF ALL FOUR HOLD:**
1. **Restack Idle & Parent Integrated:** `restack_state = 'idle' AND (parent_change_id IS NULL OR parent.state = 'merged')` (unconditionally requiring `restack_state = 'idle'` even for parentless PRs undergoing a `main`-drift rebase!).
2. **Final Integration Base Verified:** Live PR `base_branch` (and for `PrMerged`, `merged_into_branch`) equals `repository.default_branch` (e.g., `main`). Merging a stacked child PR into its unmerged parent feature branch **NEVER** satisfies Change completion — it instead escalates both child and parent to `NeedsIntervention` because the parent branch head was mutated out-of-band!
3. **Head SHA Verified:** Live PR head SHA equals `expected_head_sha` (re-verified after any restack).
4. **Checks & Approval Valid on Final Base:** Approval and green CI checks apply specifically to `(expected_head_sha, repository.default_branch)`.

**Aggregation Rules for `pr_review_wait` and `merge`:**
- **Partial Merge Never Completes a Change:** `merged_externally` (`$change_done`) fires **only when EVERY required repository PR in `change_repo_prs` has `state = Merged` into its final `repository.default_branch`**.
- **Ordered Merge:** Automated `merge` merges eligible required PRs strictly in ascending `(merge_order, repo_slug)` order (derived from `topology.yaml`), passing `expected_head_sha` to `pr.merge`.
- **Partial Merge + Sibling Failure:** If `atlas-sdk` merged while `atlas-web` received `ChangesRequested` or `ChecksFailed`, the coordinator **never** attempts to auto-revert `atlas-sdk`; it preserves `atlas-sdk`'s `Merged` state and routes only the unmerged `atlas-web` PR back through `implement` (or `NeedsIntervention` on `ClosedWithoutMerge`).

---

## 6. Vendor-Neutral External PR Sensor & Event Ledger

### 6.1 Out-of-Process Plugin Seam (`crates/factory-plugins` + `plugins/factory-plugin-github/`)
- **Core Coordinator (`crates/factory-daemon` + `crates/factory-engine`):** Owns the polling schedule, durable event ledger, per-PR cursor persistence, multi-repo aggregation, precedence rules, and workflow transitions — **zero GitHub code in `crates/factory-*`**.
- **External GitHub Plugin (`plugins/factory-plugin-github/`):** Minimal JSON-RPC 2.0 stdio plugin shipped in M1b-Pre implementing three methods over `gh` / GitHub REST:
  - `pr.poll(repo_remote, pr_number, cursor) -> { events[], next_cursor, live_head_sha, live_state }`
  - `pr.retarget_base(repo_remote, pr_number, new_base_branch)`
  - `pr.merge(repo_remote, pr_number, merge_mode, expected_head_sha)`

### 6.2 Normalized `ExternalEvent` Types & Canonical Mapping

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ExternalEvent {
    PrReviewComment {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String, // Stable provider ID for durable deduplication!
        head_sha: String,
        author: String,
        body: String,
        path: Option<String>,
        line: Option<u32>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrChangesRequested {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        head_sha: String,
        author: String,
        body: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrChecksFailed {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        head_sha: String,
        failed_checks: Vec<String>,
        details_url: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrApprovedAndGreen {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        head_sha: String,
        base_branch: String,       // Must match repository.default_branch for merge eligibility!
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrMerged {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        merged_into_branch: String, // Must match repository.default_branch; non-final base escalates!
        merge_commit_sha: String,
        merged_by: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrClosedWithoutMerge {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
}
```

| Rust Variant | Serde `type` Tag | Workflow YAML Transition Key | Poll Precedence (1 = Highest) |
|---|---|---|---|
| `PrClosedWithoutMerge` | `pr_closed_without_merge` | `closed_without_merge` | **1** (Immediate escalation) |
| `PrMerged` *(all required PRs merged)* | `pr_merged` | `merged_externally` | **2** (Completes Change) |
| `PrChangesRequested` | `pr_changes_requested` | `changes_requested` | **3** (Coalesced into `review-comments.json`) |
| `PrReviewComment` | `pr_review_comment` | `review_comment` | **4** (Coalesced into `review-comments.json`) |
| `PrChecksFailed` | `pr_checks_failed` | `ci_failed` | **5** (Only if `head_sha == expected_head_sha`) |
| `PrApprovedAndGreen` *(all required PRs ready)* | `pr_approved_and_green` | `approved_and_green` | **6** (Only if `head_sha == expected_head_sha`) |

### 6.3 Cross-Generation Deduplication, Head-SHA Verification & Concurrency
1. **Durable Event Ledger (`external_event_ledger`):** Uniquely indexed by `(provider, repo_id, pr_number, external_event_id)` — **persists across wait attempt generations** (`pr_review_wait #1 -> implement #2 -> push_pr #2 -> pr_review_wait #2`), making comment replay after restarts or re-entry impossible!
2. **Expected-Head Verification:** `PrChecksFailed` and `PrApprovedAndGreen` (and automated `pr.merge`) verify `event.head_sha == change_repo_pr.expected_head_sha`, rejecting delayed CI/approval signals from superseded commits.
3. **Atomic Compare-and-Consume:** Both sensor transitions and operator manual overrides acquire `run_lock` and atomically consume `external_waits.consumed_at_ms` + `stage_attempts.consumed_at_ms` in one `BEGIN IMMEDIATE` transaction so a manual click and a poll tick can never double-advance.

---

## 7. Branch & PR Strategies: Rebase-on-Main vs. Stacked PRs

### 7.1 Logical Dependencies vs. Same-Repository Branch Parents
- **`changes.depends_on` (Logical DAG):** Can span **different repositories** (e.g., `ch-03-sdk-web` logically depends on `ch-02-middleware` in `atlas-api`). Controls scheduling readiness.
- **`change_repo_prs.parent_change_id` & `branch_point_sha` (Git Lineage):** Strictly **same-repository**! A Change in `atlas-sdk` branches from `origin/main`, never from an `atlas-api` commit. If a Change has multiple logical parents in the same repo, it waits for all of them to merge into `main` (never attempting an unsupported octopus stack).

### 7.2 Squash-Safe Multi-Depth Stacked Restack & Crash Recovery

```mermaid
flowchart TB
    P1["Parent PR Merged into main (squash)\nold head: ch2.branch_point_sha -> main: sha_main_new"] --> Check{Takeover Lease\non Child Change?}
    Check -- Active --> Defer[Record observation;\nmark restack_state=Pending]
    Check -- None --> Rebase["git rebase --onto origin/main <ch2.branch_point_sha> <ch2_branch>"]
    Rebase -- Clean --> PersistPre["Persist pre_push_remote_sha + pending_push_head_sha\n(restack_state=rebased_pending_push)"]
    PersistPre --> Push["Re-check Takeover Lease;\ngit push --force-with-lease=<branch>:<pre_push_remote_sha>"]
    Push --> Retarget["restack_state=pushed_pending_retarget;\nplugin pr.retarget_base(pr, main);\nrestack_state=idle (preserve ch3's OLD branch_point_sha!)"]
    Retarget --> Grandchild["Topologically restack ch3 using ch3's OLD branch_point_sha\nonto ch2's new head, THEN update ch3.branch_point_sha"]
    Rebase -- Conflict --> Policy{conflict_policy.mode?}
    Policy -- human_gate --> HumPause[Pause in WaitingForHuman]
    Policy -- harness_resolve --> Suspend["Invalidate prior ExternalWait;\nwrite hash-pinned full diffs to <stage_dir>/inputs/"]
    Suspend --> Res[conflict_resolve: careful-implementer]
    Res --> Ver["merge_verify: merge-verifier Persona\n(full untruncated artifact_inputs)"]
    Ver -- Pass --> TR[Mandatory test_review -> pr_signoff -> push_pr]
    Ver -- Fail --> Res
```

**Hard Operational Guarantees:**
1. **Immutable `branch_point_sha` Per Child:** Recorded per repository at exact branch creation and **preserved unchanged until that specific child itself completes its own rebase** (retaining `ch-03.branch_point_sha` while `ch-02` pushes & retargets so `ch-03` can run `git rebase --onto <new_c2_sha> <ch03.branch_point_sha> feat/ch-03` before updating `ch-03.branch_point_sha = <new_c2_sha>`!).
2. **Pre-Push Crash-Safe Force-With-Lease Protocol:** Before running `git push --force-with-lease=<branch>:<pre_push_remote_sha>`, the coordinator durably persists BOTH `pre_push_remote_sha` (old remote head) and `pending_push_head_sha` (intended new local rebased head) with `restack_state = 'rebased_pending_push'`. On restart recovery:
   - Fetch `actual_remote_sha` for `<branch>`:
   - If `actual_remote_sha == pre_push_remote_sha` → push never landed; retry force-with-lease push.
   - If `actual_remote_sha == pending_push_head_sha` → push ALREADY landed before crash; advance directly to `pushed_pending_retarget` and invoke `pr.retarget_base`!
   - Otherwise → unexpected external commit on remote; escalate cleanly to `NeedsIntervention`.
3. **Full Untruncated Conflict-Verification Inputs:** Before launching `conflict_resolve` / `merge_verify`, the coordinator materializes immutable, SHA-256-verified full diff artifacts (`conflict-report.md`, `original.diff`, `parent-merge.diff`, and post-resolution `resolved.diff`) under `<stage_dir>/inputs/` without byte-cap truncation; missing or mismatched required `artifact_inputs` fail closed (`NeedsIntervention`).
4. **Per-Operation Takeover Guard:** `PausedForTakeover` is re-verified immediately before `git rebase`, `git push`, `pr.retarget_base`, and `pr.merge`.

---

## 8. Orthogonal 6-Dimension Hybrid Memory & Crash-Safe Governance

### 8.1 Three Axes, Six Dimensions & Backward-Compatible Alias

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryLayer {
    // Domain Scope Axis (WHAT)
    Global,
    Project,
    Repository,
    // Craft & Playbook Axis (HOW)
    WorkflowType,
    Persona,
    // Ephemeral Working Axis (THIS WORK — configured in Workflow YAML)
    #[serde(alias = "run")] // Deserializes legacy M1a "run" rows; always serializes canonical "task"!
    Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemorySourceKind {
    FactoryRepo,
    InRepo,
    CoordinatorTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryGovernancePolicy {
    StrictPr,
    ApprovalGate,
    AutoWithAwareness,
}
```

> **Preserved promotion boundary:** `MemoryLayer::Task` (like legacy `MemoryLayer::Run`) can NEVER be promoted directly as a target layer — agents promote distilled learnings **from** `Task` into durable layers (`Global`, `Project`, `Repository`, `WorkflowType`, `Persona`).

### 8.2 Collision-Free Canonical Identity & Hybrid Worktree Isolation

Every `MemoryDoc.id` is derived deterministically from `(source_kind, scope_owner_id, layer, normalized_rel_path)` — always including the stable `scope_owner_id` (`"global"`, `project.id`, `repository.id`, `workflow_family`, or `persona.id`):
- **`FactoryRepo`:** `sha256("factory_repo:" + canonical_memory_root + ":" + scope_owner_id + ":" + layer + ":" + normalized_rel_path)[..16]`. Repository notes use project-qualified paths `repos/<project_slug>/<repo_slug>/*.md`. Legacy M1a `repos/<repo_slug>/*.md` fallback is permitted **only when `repo_slug` resolves unambiguously to a single `Repository` under that `memory_root`**; if two projects sharing a `memory_root` both own a repo named `api`, the scanner emits an explicit diagnostic requiring migration to `repos/<project_slug>/<repo_slug>/` instead of silently colliding!
- **`InRepo`:** `sha256("in_repo:" + repository.id + ":repository:" + normalized_rel_path)[..16]` — two repositories both opting into `AGENTS.md` always produce distinct canonical IDs!
- **Revision & Isolation:**
  - Hub FTS5 indexes `in_repo_memory_paths` strictly from each repository's configured `default_branch` checkout (symlink-safe containment enforced inside repo root).
  - Running `Change` bundles slice `in_repo_memory_paths` from **that Change's own isolated worktree**, so concurrent Changes never leak unmerged memory edits into each other!
  - Updates to `in_repo_memory_paths` happen **exclusively inside a Change's own isolated worktree** (landing in that Change's PR, never out-of-band and never in post-merge outer `doc` stages).

### 8.3 Crash-Safe Awareness Feed & Conflict-Safe 1-Click Revert

| Target Scope | Default Policy | Hard Safety Floor |
|---|---|---|
| `Global`, `topology.yaml`, `in_repo_memory_paths` | `strict_pr` | **Never** auto-applied silently |
| `Project` ADRs & contracts | `approval_gate` | Explicit Accept / Edit / Reject card |
| `Repository` (factory-repo), `WorkflowType`, `Persona` | `auto_with_awareness` | Crash-safe journal + Git commit + Awareness Feed + conflict-safe 1-click Revert |

**Crash-Safe Write & Revert Protocol (`memory_awareness_events`):**
1. **Durable Operation Journal:** Every `auto_with_awareness` promotion generates a deterministic `operation_id` and `UNIQUE(proposal_id)` row in `memory_awareness_events` with `status = 'pending_write'` BEFORE touching disk, recording `before_file_sha256`, `promoted_block_sha256`, and delimited block markers:
   ```markdown
   <!-- factory-memory-proposal:<proposal_id>:start -->
   ...promoted content...
   <!-- factory-memory-proposal:<proposal_id>:end -->
   ```
2. **Atomic Write → Git Commit → Index:** Under `memory_sync_lock.read()` + canonical `memory_target_lock`, atomically replace the file, commit with Git trailer `Factory-Op: <operation_id>`, then atomically update `memory_awareness_events.status = 'indexed'`, `commit_sha`, `after_file_sha256`, and upsert `memory_docs` FTS5.
3. **Startup Reconciliation:** Any `pending_write` row on daemon boot checks Git log for `Factory-Op: <operation_id>` — if already committed, finalizes `indexed` + FTS5 without creating a duplicate commit; if absent, retries cleanly or marks `failed`.
4. **Crash-Idempotent, Conflict-Safe 1-Click Revert:**
   - Acquires `memory_sync_lock.read()` + canonical `memory_target_lock`.
   - If already `reverted`, returns idempotent `200 OK`.
   - Generates (or reuses existing) deterministic `revert_operation_id`, computes the exact post-revert file contents (preserving any unrelated edits elsewhere in the file) and its SHA-256 digest `revert_expected_file_sha256`, and durably persists `status = 'reverting'`, `revert_operation_id`, and `revert_expected_file_sha256` BEFORE mutating disk!
   - Reconciles against Git & disk (used identically on startup recovery AND repeated Revert calls):
     1. If Git log already contains trailer `Factory-Revert-Op: <revert_operation_id>` → finalize `status = 'reverted'`, record `revert_commit_sha`, re-index FTS5, return `200 OK`!
     2. Else if the delimited block is absent AND the on-disk file SHA-256 equals the persisted `revert_expected_file_sha256` (exact crash window between atomic file write and `git commit`) → commit `Factory-Revert-Op: <revert_operation_id>`, finalize `status = 'reverted'`, re-index FTS5, return `200 OK`!
     3. Else extract the block between `:start` and `:end` markers and verify its SHA-256 matches `promoted_block_sha256` (or `edited_block_sha256` if updated via Hub **Edit** — manual edits elsewhere in the file are 100% preserved!):
        - On clean match → remove the delimited block atomically, commit `Factory-Revert-Op: <revert_operation_id>`, re-index FTS5, mark `status = 'reverted'`, `reverted_at_ms`.
        - On hash mismatch or out-of-band deletion (where on-disk SHA-256 does NOT match `revert_expected_file_sha256`) → set `status = 'revert_conflict'` and surface the diff to the operator instead of silently overwriting human edits!

---

## 9. SQLite Migration `0004_workflow_v2_plans_memory.sql` & M1a Compatibility

### 9.1 Migration Runner Safety Protocol (`stage_attempts` Table Rebuild)

Because `FactoryStore::open` enables `PRAGMA foreign_keys = ON` and existing `artifacts`, `gates`, and `telemetry_events` reference `stage_attempts` with `ON DELETE CASCADE`, **dropping `stage_attempts` while `foreign_keys = ON` would destroy all existing M1a artifacts, gates, and telemetry!** Moreover, SQLite ignores `PRAGMA foreign_keys = OFF` inside an active transaction.

Therefore, `run_migrations()` MUST execute table-rebuilding migrations (`0004`) via a dedicated **outside-transaction rebuild protocol**:
1. Record pre-migration row counts of `stage_attempts`, `artifacts`, `gates`, and `telemetry_events`.
2. Execute `PRAGMA foreign_keys = OFF;` **outside** any transaction, guarded by an RAII drop guard that unconditionally executes `PRAGMA foreign_keys = ON;` on exit (success or error!).
3. Open `BEGIN IMMEDIATE`, run the executable Migration `0004` SQL below (preserving `attempt_no >= 1`, `last_event_offset >= 0`, `idx_stage_attempts_run_id`, and non-FK `persona_id TEXT` for legacy persona compatibility), copy all existing rows verbatim, swap tables, and create the new partial unique indexes.
4. Before `COMMIT` (still inside the same `BEGIN IMMEDIATE` transaction): run `PRAGMA foreign_key_check;` (abort & rollback if ANY row returns!), assert post-migration row counts for `stage_attempts`, `artifacts`, `gates`, and `telemetry_events` equal their pre-migration counts, and **insert the `0004` version record into `schema_migrations` atomically inside this transaction**!
5. `COMMIT`, then unconditionally restore `PRAGMA foreign_keys = ON;` via the RAII drop guard. Because `schema_migrations` is committed atomically with the schema swap, a crash immediately after `COMMIT` can never re-execute Migration `0004`.

### 9.2 Exact Executable SQLite Schema (`0004_workflow_v2_plans_memory.sql`)

```sql
-- Additive columns on existing tables
ALTER TABLE projects ADD COLUMN trust_project_workflows INTEGER NOT NULL DEFAULT 0;
ALTER TABLE requirements ADD COLUMN workflow_family TEXT NOT NULL DEFAULT 'feature-sdlc';
ALTER TABLE repositories ADD COLUMN in_repo_memory_paths_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE memory_docs ADD COLUMN source_kind TEXT NOT NULL DEFAULT 'factory_repo';

-- 1. Versioned First-Class Plans (at most one `active` per Run)
CREATE TABLE plans (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    version INTEGER NOT NULL CHECK(version >= 1),
    implicit INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL, -- draft | active | superseded | completed
    summary TEXT NOT NULL,
    plan_yaml TEXT NOT NULL,
    delivery_override_json TEXT,
    created_at_ms INTEGER NOT NULL,
    approved_at_ms INTEGER,
    UNIQUE(run_id, id),
    UNIQUE(run_id, version)
);
CREATE UNIQUE INDEX idx_plans_single_active_per_run
    ON plans(run_id) WHERE status = 'active';

-- 2. First-Class Changes (same-Run + same-Plan composite FK guarantees)
CREATE TABLE changes (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    plan_id TEXT NOT NULL,
    slug TEXT NOT NULL,
    title TEXT NOT NULL,
    target_repos_json TEXT NOT NULL,
    depends_on_json TEXT NOT NULL DEFAULT '[]',
    acceptance_criteria_json TEXT NOT NULL DEFAULT '[]',
    workspace_json TEXT NOT NULL,
    branch_strategy TEXT NOT NULL DEFAULT 'rebase_on_main',
    status TEXT NOT NULL, -- queued | running | waiting_for_human | waiting_for_external | paused_for_takeover | needs_intervention | merged | superseded | cancelled
    current_stage TEXT,
    review_cycle_count INTEGER NOT NULL DEFAULT 0 CHECK(review_cycle_count >= 0),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    merged_at_ms INTEGER,
    UNIQUE(run_id, id),
    UNIQUE(plan_id, id),
    UNIQUE(plan_id, slug),
    FOREIGN KEY (run_id, plan_id) REFERENCES plans(run_id, id) ON DELETE CASCADE
);

-- 3. Per-Repository PR State & Same-Plan/Same-Repo Stacked Lineage
CREATE TABLE change_repo_prs (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    plan_id TEXT NOT NULL,
    change_id TEXT NOT NULL,
    repo_id TEXT NOT NULL REFERENCES repositories(id),
    repo_slug TEXT NOT NULL,
    branch TEXT NOT NULL,
    base_branch TEXT NOT NULL,
    merge_order INTEGER NOT NULL DEFAULT 0,
    pr_number INTEGER,
    pr_url TEXT,
    expected_head_sha TEXT,
    remote_head_sha TEXT,
    pre_push_remote_sha TEXT,      -- Persisted BEFORE git push for crash-safe lease recovery!
    pending_push_head_sha TEXT,    -- Intended new local head SHA persisted BEFORE git push!
    parent_change_id TEXT,
    branch_point_sha TEXT,         -- Immutable parent head SHA until THIS child rebases!
    restack_state TEXT NOT NULL DEFAULT 'idle', -- idle | pending | rebased_pending_push | pushed_pending_retarget | conflict
    merge_commit_sha TEXT,
    state TEXT NOT NULL DEFAULT 'draft', -- draft | open | approved | checks_failed | changes_requested | merged | closed_without_merge
    cursor_json TEXT NOT NULL DEFAULT '{}',
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(change_id, repo_id),
    UNIQUE(plan_id, change_id, repo_id),
    CHECK(parent_change_id IS NULL OR parent_change_id != change_id),
    FOREIGN KEY (run_id, change_id) REFERENCES changes(run_id, id) ON DELETE CASCADE,
    FOREIGN KEY (plan_id, change_id) REFERENCES changes(plan_id, id) ON DELETE CASCADE,
    -- Enforces branch parent belongs to the EXACT SAME Plan AND EXACT SAME Repository!
    FOREIGN KEY (plan_id, parent_change_id, repo_id) REFERENCES change_repo_prs(plan_id, change_id, repo_id)
);

-- 4. Executable Transactional Rebuild of `stage_attempts` (executed under §9.1 FK protocol):
CREATE TABLE stage_attempts_new (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    change_id TEXT,
    stage_id TEXT NOT NULL,
    stage_kind TEXT NOT NULL DEFAULT 'harness',
    board_column TEXT NOT NULL DEFAULT 'implement',
    stage_label TEXT,
    attempt_no INTEGER NOT NULL CHECK(attempt_no >= 1),
    parent_attempt_id TEXT,
    transition_reason TEXT,
    node_id TEXT REFERENCES nodes(id),
    persona_id TEXT,               -- Matches M1a (no FK on personas) + nullable for human/wait!
    mux_handle_json TEXT,
    last_event_offset INTEGER NOT NULL DEFAULT 0 CHECK(last_event_offset >= 0),
    status TEXT NOT NULL,
    verdict TEXT,
    outcome_transition TEXT,       -- Durable resolved v2 transition key for crash recovery!
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    consumed_at_ms INTEGER,
    UNIQUE(run_id, id),
    CHECK(
        (stage_kind = 'harness' AND node_id IS NOT NULL AND persona_id IS NOT NULL)
        OR (stage_kind != 'harness' AND persona_id IS NULL)
    ),
    FOREIGN KEY (run_id, change_id) REFERENCES changes(run_id, id) ON DELETE CASCADE,
    FOREIGN KEY (run_id, parent_attempt_id) REFERENCES stage_attempts_new(run_id, id) ON DELETE RESTRICT
);

INSERT INTO stage_attempts_new (
    id, run_id, change_id, stage_id, stage_kind, board_column, stage_label,
    attempt_no, parent_attempt_id, transition_reason, node_id, persona_id,
    mux_handle_json, last_event_offset, status, verdict, outcome_transition,
    started_at_ms, ended_at_ms, consumed_at_ms
)
SELECT
    id, run_id, NULL, stage_id, 'harness', 'implement', stage_id,
    attempt_no, parent_attempt_id, transition_reason, node_id, persona_id,
    mux_handle_json, last_event_offset, status, verdict, NULL,
    started_at_ms, ended_at_ms, consumed_at_ms
FROM stage_attempts;

DROP TABLE stage_attempts;
ALTER TABLE stage_attempts_new RENAME TO stage_attempts;

CREATE INDEX idx_stage_attempts_run_id ON stage_attempts(run_id);
CREATE UNIQUE INDEX idx_stage_attempts_outer_unique
    ON stage_attempts(run_id, stage_id, attempt_no) WHERE change_id IS NULL;
CREATE UNIQUE INDEX idx_stage_attempts_change_unique
    ON stage_attempts(run_id, change_id, stage_id, attempt_no) WHERE change_id IS NOT NULL;

-- 5. External Waits (Change ownership derived strictly via `(run_id, attempt_id)` — zero dual-FK drift!)
CREATE TABLE external_waits (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    plugin_id TEXT NOT NULL,
    status TEXT NOT NULL, -- pending | resolved | superseded | cancelled
    sensor_config_json TEXT NOT NULL DEFAULT '{}',
    created_at_ms INTEGER NOT NULL,
    resolved_at_ms INTEGER,
    consumed_at_ms INTEGER,
    FOREIGN KEY (run_id, attempt_id) REFERENCES stage_attempts(run_id, id) ON DELETE CASCADE
);

CREATE TABLE external_event_ledger (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    repo_id TEXT NOT NULL REFERENCES repositories(id),
    pr_number INTEGER NOT NULL,
    external_event_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    head_sha TEXT,
    payload_json TEXT NOT NULL,
    observed_at_ms INTEGER NOT NULL,
    consumed_by_wait_id TEXT REFERENCES external_waits(id),
    UNIQUE(provider, repo_id, pr_number, external_event_id)
);

-- 6. Workflow-Configured Task Memory (NULL-safe partial unique indexes!)
CREATE TABLE task_memory_entries (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    change_id TEXT,
    scope_kind TEXT NOT NULL, -- initiative | change
    mem_key TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    content TEXT NOT NULL,
    content_sha256 TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK(
        (scope_kind = 'initiative' AND change_id IS NULL)
        OR (scope_kind = 'change' AND change_id IS NOT NULL)
    ),
    FOREIGN KEY (run_id, change_id) REFERENCES changes(run_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX idx_task_memory_initiative_unique
    ON task_memory_entries(run_id, mem_key) WHERE change_id IS NULL;
CREATE UNIQUE INDEX idx_task_memory_change_unique
    ON task_memory_entries(run_id, change_id, mem_key) WHERE change_id IS NOT NULL;

-- 7. Crash-Safe Memory Awareness Journal (supports both `pending_write` and `reverting` recovery!)
CREATE TABLE memory_awareness_events (
    id TEXT PRIMARY KEY,
    operation_id TEXT NOT NULL UNIQUE,
    revert_operation_id TEXT UNIQUE,
    proposal_id TEXT NOT NULL UNIQUE REFERENCES memory_proposals(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    change_id TEXT REFERENCES changes(id) ON DELETE SET NULL,
    persona_id TEXT,
    target_layer TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    before_file_sha256 TEXT,
    after_file_sha256 TEXT,
    revert_expected_file_sha256 TEXT, -- Computed & persisted BEFORE atomic revert write (preserves unrelated edits!)
    promoted_block_sha256 TEXT NOT NULL,
    edited_block_sha256 TEXT,
    commit_sha TEXT,
    revert_commit_sha TEXT,
    diff_markdown TEXT NOT NULL,
    status TEXT NOT NULL, -- pending_write | indexed | reverting | reverted | revert_conflict | failed
    created_at_ms INTEGER NOT NULL,
    acknowledged_at_ms INTEGER,
    reverted_at_ms INTEGER
);
```

### 9.3 Explicit M1a Backward Compatibility
- **Versionless v1 Workflow Adapter:** Any pinned `runs.workflow_yaml` lacking a `version` field (such as M1a's `id: default-sdlc-v1`) is validated against the v1 schema and deterministically adapted in memory to `WorkflowSpecV2` (every v1 stage maps to `kind: harness`, `gate_after` maps to `StageApproval`, and the original `runs.workflow_yaml` text stays untouched).
- **In-Flight Runs & Gates:** Existing `stage_attempts` (`change_id IS NULL`, `stage_kind = 'harness'`) and pending/resolved `StageApproval` gates keep running cleanly after Migration `0004`.
- **Legacy `MemoryLayer::Run`:** `#[serde(alias = "run")]` on `MemoryLayer::Task` reads existing rows seamlessly while writing canonical `"task"`.

---

## 10. Mandatory Acceptance Checks & Phased Delivery Order

### Acceptance Checks (Required Before Closing M1b-Pre)
1. **M1a Upgrade Migration & Post-Commit Restart:** Apply Migration `0004` through the real `run_migrations()` runner to a populated M1a database containing existing `artifacts`, `telemetry_events`, `last_event_offset`s, legacy `persona_id` references, an active `StageApproval` gate, a versionless `default-sdlc-v1` pinned workflow, and a legacy `"run"` memory row; assert identical row counts, `PRAGMA foreign_key_check` clean, `foreign_keys = ON` restored, atomic `schema_migrations` recording (reopening & re-running `run_migrations()` immediately after `COMMIT` is a clean no-op), and clean continuation.
2. **Schema & Partial-Index Invariants:** Insert two `implement` `attempt_no = 1` rows for different Changes in the same Run (succeeds); verify duplicate same-scope attempts, cross-Run `change_id` references, cross-repo `change_repo_prs` parent lineage, and duplicate NULL-scoped `initiative` Task memory keys are all rejected by SQLite.
3. **Cross-Generation PR Comment Deduplication & Named Transition Recovery:** Replay the exact same PR comment after a daemon restart AND after entering a new `pr_review_wait` attempt following a fix push (strictly one fix cycle); crash between ingesting a non-default named transition (`verdict: Pass, transition: "re_discover"`) and engine consumption, then verify restart recovery executes `"re_discover"` (not `"pass"`).
4. **Multi-Repo Change Aggregation & Stacked Merge Eligibility:** Merge 1 of 2 required PRs on a multi-repo Change (`atlas-sdk` merged, `atlas-web` open) and verify the Change stays in `WaitingForExternal`; fail CI on `atlas-web` and verify `atlas-sdk` stays `Merged` without rollback; verify automated or external merge of a stacked child PR into a non-final parent feature branch is **rejected** and never completes the Change!
5. **3-Deep Squash Stack + Conflict + Takeover + Crash Recovery + Full Diffs:** Exercise `ch-01 -> ch-02 -> ch-03` with `ch-01` squash-merge, `ch-02` human takeover deferring restack, simulated crash **immediately after `git push` succeeds but before SQLite updates `restack_state`** (verifying `pending_push_head_sha` recovery AND that `ch-03`'s old `branch_point_sha` survived intact!), post-handback conflict with **diffs exceeding 16 KiB** delivered via hash-pinned `artifact_inputs` to `careful-implementer` → failed then passing `merge-verifier` → mandatory `test_review` + `pr_signoff`, and crash recovery between push and `pr.retarget_base`.
6. **Concurrent Replan & Stale-Wait Rejection:** Trigger `auto_replan_v2` while another Change is running/waiting; verify merged Changes stay frozen, attempts to consume a superseded wait (even against another active Change in the same Run) are rejected, and active takeover blocks silent teardown.
7. **Crash-Safe Awareness Journal & Crash-Idempotent Revert:** Simulate crash between `Factory-Op` Git commit and SQLite `indexed` update (strictly one event, zero duplicate commits); make unrelated edits elsewhere in the file, start Revert, simulate crash **between atomic block removal and `Factory-Revert-Op` Git commit** (verifying recovery via `revert_expected_file_sha256` commits cleanly while preserving unrelated edits!); simulate crash **between `Factory-Revert-Op` Git commit and SQLite `reverted` update**, restart and retry Revert (cleanly finalizes idempotent `reverted`!); and verify overlapping edits inside the marker block return `revert_conflict`.

### Delivery Sequence (Before M1b Cockpit UI/TUI)
1. **M1b-Pre PR 1 (`feat/v2-domain-plans-memory`):** `factory-domain` v2 types + `ts-rs` codegen, `factory-store` Migration `0004` (with transactional `stage_attempts` rebuild & composite FKs), and `factory-memory` 6-dimension Orthogonal Hybrid Memory + crash-safe Awareness Journal + conflict-safe Revert.
2. **M1b-Pre PR 2 (`feat/v2-engine-sensors-stacked-prs`):** `factory-engine` v2 generic `harness`/`human`/`wait`/`change_loop` evaluator, `Plan` → `Change` scheduler, squash-safe `rebase_on_main`/`stacked` restacker + `merge-verifier` Persona, minimal JSON-RPC stdio plugin host (`crates/factory-plugins`), and out-of-process `plugins/factory-plugin-github/` sensor/PR plugin.
3. **M1b PR 1–3:** Build the **Interactive Branching DAG Task-History Graph**, **Full 6-Pillar Factory Hub** (Personas, Workflow Catalog, Skills, 6-Dimension Memory + Awareness Feed, Nodes, Plugins, Telemetry), and **Ratatui Native TUI Cockpit** natively on top of v2.
