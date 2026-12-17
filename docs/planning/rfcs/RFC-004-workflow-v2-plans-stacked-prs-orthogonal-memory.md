# RFC-004: Workflow v2, First-Class Plans & Changes, External PR Sensors, Stacked PRs & Orthogonal Memory

> **Status:** Accepted Design Contract (Pre-M1b Foundation)  
> **Depends On:** [RFC-001](RFC-001-transport-multiplexer-sync.md), [RFC-002](RFC-002-pi-harness-adapter.md), [RFC-003](RFC-003-dag-gates-layered-memory.md)  
> **Decision Record:** [2026 Workflow v2, Plans & Memory Briefing](../decisions/2026-workflow-v2-plans-memory-briefing.md)  
> **Scope:** Generalizes M1a's single-PR 6-stage harness loop into a multi-Change, playbook-driven engineering factory with zero-harness human & external-wait stages, asynchronous PR review/merge sensors, squash-safe stacked PRs, and a 6-dimension Hybrid Orthogonal Memory system.

---

## 1. Motivation & Design Principles

Milestone M1a proved the end-to-end single-node factory loop (`factory-memory` + `factory-engine` + `factoryd` + SvelteKit UI), but exposed four structural ceilings before building the M1b DAG Task-History Graph, 6-Pillar Hub, and Ratatui TUI:

1. **1 Requirement = 1 PR assumption:** Real planning frequently decomposes a `Requirement` into 2..N sequential or stacked PRs (`Change`s) that each run their own `implement -> test/review -> push_pr -> pr_review_wait -> merge` cycle.
2. **Every stage assumed a live Harness:** Pure human decision phases (`enqueue`, `plan_signoff`) and multi-hour PR review waits (`pr_review_wait`) should consume **zero LLM tokens**, spawn **zero Rex panes**, and advance deterministically on operator clicks or external PR events.
3. **Hardcoded SDLC shape:** Fast bugfixes, stacked refactors, doc-syncs, and no-PR research spikes need distinct, versioned **Workflows** coexisting cleanly on one Project Swimlane Kanban.
4. **Linear 4-layer memory ceiling:** `Workflow-Type`, `Persona`, and workflow-configured `Task` memories are **orthogonal** to `Global / Project / Repository` domain layers, and operational learnings need a non-blocking **Awareness Feed** with 1-click revert instead of forcing manual gate approvals on every minor tip.

### Preserved Core Invariants
- **Zero-Inbound Networking:** Coordinator-initiated polling (`gh` / GitHub REST) works behind NAT on laptops with zero inbound tunnels; optional push/webhook bridges feed the exact same `ExternalEvent` seam via out-of-process plugins.
- **Human Agency Always Wins:** A `PausedForTakeover` lease on a `Change` worktree immediately freezes stage advancement, automatic rebases/restacks, `git push --force-with-lease`, and automated merges until explicit handback.
- **Vendor-Neutral Core:** Zero vendor-specific code inside `crates/factory-*`; GitHub PR polling, CI adapters, and webhooks attach behind a clean `ExternalSensor` / plugin interface.
- **Single Source of Truth (`ts-rs`):** Every new domain, event, workflow, and API type lives in `crates/factory-domain` and exports directly to `web/src/lib/generated/`.

---

## 2. Canonical Glossary & Entity Hierarchy

```mermaid
erDiagram
    PROJECT ||--o{ REPOSITORY : owns
    PROJECT ||--o{ REQUIREMENT : tracks
    REQUIREMENT ||--o{ RUN : executes
    RUN ||--o{ PLAN : versions
    PLAN ||--o{ CHANGE : defines
    RUN ||--o{ STAGE_ATTEMPT : outer_stages
    CHANGE ||--o{ STAGE_ATTEMPT : change_stages
    STAGE_ATTEMPT ||--o{ ARTIFACT : emits
    STAGE_ATTEMPT ||--o{ GATE : human_gates
    STAGE_ATTEMPT ||--o{ EXTERNAL_WAIT : external_waits
```

| Term | Canonical Definition | SQLite Table |
|---|---|---|
| **Project** | Logical product/system owning 1..N `Repository` records, cross-repo `topology.yaml`, default workflow catalog preferences, and memory governance overrides. | `projects` |
| **Repository** | Concrete Git repository (`local_path`, `default_branch`, `arch_role`, optional `in_repo_memory_paths`). | `repositories` |
| **Requirement** | Top-level user ask / work item with an explicit `workflow_type` (`feature-sdlc`, `bugfix-fast`, `refactor-stacked`, `research-spike`, etc.). | `requirements` |
| **Workflow** | Reusable, versioned YAML playbook defining stages, executor kinds, semantic board columns, delivery policy, and memory bindings. Frozen into `runs.workflow_yaml` on start. | `workflows` (catalog) + `runs.workflow_yaml` (pinned) |
| **Run** | Live execution instance of a `Workflow` for a `Requirement`. Owns outer stages (`enqueue`, `discover`, `discuss`, `plan`, `doc`) and coordinates 0..N `Plan` versions. | `runs` |
| **Plan** | First-class, versioned entity (`version = 1, 2, ...`) backed by validated `plan.yaml` + `plan.md`, declaring an ordered DAG of 1..N `Change`s plus optional `delivery` overrides. | `plans` |
| **Change** | One concrete, mergeable delivery unit spawned from a `Plan` (1 single-repo PR or 1 coordinated cross-repo PR set) with its own isolated `RequirementWorkspace`, branch lineage, PR metadata, and inner `StageAttempt` loop. | `changes` |
| **Stage** | Declarative step in a Workflow with a `kind` (`harness`, `human`, `wait`, `change_loop`), private `label`/`id`, semantic `board_column`, `memory` rules, and named `transitions`. | Inside `WorkflowSpecV2` |
| **StageAttempt** | One execution or retry of a Stage (either outer-Run scoped or `Change`-scoped), forming a node in the Task-History Graph. | `stage_attempts` |
| **Persona** | Versioned execution profile bound to `kind: harness` stages (including `merge-verifier` and `release-operator`). | `personas` |

---

## 3. Generalized Stage Executor Model & State Machine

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
    /// Asynchronous external wait (e.g., GitHub PR review / CI / merge): zero harness, zero tokens.
    Wait,
    /// Structured fan-out executing inner stages for each Change declared in the active Plan.
    ChangeLoop,
}
```

### 3.2 Semantic Board Columns + Private Stage Labels

Mixed workflow types (`feature-sdlc`, `bugfix-fast`, `research-spike`, `doc-sync`) coexist on one Project Swimlane Kanban via **Semantic Board Columns**, while every card visibly displays **both** its workflow's private stage name/label (e.g., `discuss`, `pr_review_wait`, `merge_verify`) **and** its global semantic column badge:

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

### 3.3 Unified Lifecycle State Machine

Add `WaitingForExternal` to `RunStatus` and `StageAttemptStatus` (and `ChangeStatus` for per-Change tracking):

```mermaid
stateDiagram-v2
    [*] --> Queued
    Queued --> Running : kind=harness (spawn Rex + Pi + Persona)
    Queued --> WaitingForHuman : kind=human (open HumanStageDecision gate, 0 tokens)
    Queued --> WaitingForExternal : kind=wait (register ExternalWait sensor, 0 tokens)

    Running --> WaitingForHuman : mid-stage ask / brief / grill tool
    Running --> PausedForTakeover : human keyboard input in Rex pane
    PausedForTakeover --> Running : explicit handback (or NeedsIntervention if latched)
    Running --> NeedsIntervention : budget / failover / retry / invalid artifact
    Running --> TransitionEval : StageCompleted(verdict)

    WaitingForHuman --> TransitionEval : operator selects named transition
    WaitingForExternal --> TransitionEval : ExternalEvent matches transition
    WaitingForExternal --> WaitingForHuman : operator manual override

    TransitionEval --> Queued : next / backtrack / next Change
    TransitionEval --> Completed : $completed / $change_done
    TransitionEval --> Cancelled : $cancelled
```

### 3.4 Pure Human Decision Stages (`kind: human`)
- Entering a `kind: human` stage creates a `StageAttempt` (`status: WaitingForHuman`, `mux_handle: None`) and opens a coordinator-owned `GateRecord` (`GateType::HumanStageDecision`) referencing `review_artifacts` and the declared `transitions` map (e.g., `approve`, `revise`, `back_to_discuss`, `cancel`).
- No worktree file is touched, no Rex session is spawned, and no model is called.
- Resolving the gate under the per-run lock atomically consumes the gate (`consumed_at_ms`), records the operator's chosen transition key + optional structured notes/Plan edits, and advances the state machine cleanly — using the exact same crash-recovery guarantees hardened in M1a (`reconcile_unconsumed_stage_approvals`).

---

## 4. Declarative Workflow v2 YAML Specification

### 4.1 Schema & Static Validation

A Workflow v2 YAML file (`version: 2`, backward-compatible with M1a `version: 1` flat workflows via a deterministic upgrader in `factory-engine`) declares:
- Top-level metadata: `id`, `version`, `workflow_type`, `description`
- `delivery`: default `branch_strategy`, `stacked` / `rebase_on_main` options, `conflict_policy`, `merge_mode`, `on_plan_invalidated`
- `task_memory`: declared `initiative` and `change` working-memory keys
- `stages`: ordered outer stage definitions, optionally containing **at most one** `kind: change_loop` stage (start simple, discover real-world limits before considering arbitrarily nested sub-workflows).

**Static Validation Rules (enforced at load and launch time):**
1. Every `transitions` target must name an existing stage ID in the same scope, or a reserved terminal/control target (`$completed`, `$cancelled`, `$change_done`, `$replan`).
2. `$change_done` and `$replan` are only valid inside a `change_loop`.
3. Every `kind: harness` stage must specify a valid `persona`; `kind: human` and `kind: wait` stages must NOT specify a `persona`.
4. Every stage must declare a valid `board_column` (`SemanticBoardColumn`) and optional human-friendly `label` (defaults to `id`).
5. The forward `pass` / `approve` graph must remain acyclic; backtrack/retry edges (`revise`, `backtrack_implement`, `review_comment`, `ci_failed`, `conflict`) must obey explicit `max_retries` or `max_cycles` bounds so runaway loops escalate to `NeedsIntervention`.

### 4.2 Reference End-to-End Workflow (`feature-sdlc-v2`)

```yaml
id: feature-sdlc-v2
version: 2
workflow_type: feature
description: Enqueue, discover, discuss, plan 1..N Changes, PR review/merge loop, and closing docs.

delivery:
  branch_strategy: rebase_on_main          # rebase_on_main | stacked | parallel
  on_plan_invalidated: escalate_human      # escalate_human | auto_replan_v2
  stacked:
    start_next_after: push_pr              # test_review | push_pr | pr_approved
    restack_timing: on_parent_merge        # on_parent_merge | eager
    retarget_github_base: true
    push_mode: force_with_lease
  rebase_on_main:
    auto_rebase_before_pr: true
    auto_rebase_on_main_drift: on_merge
  conflict_policy:
    mode: harness_resolve                  # harness_resolve | human_gate
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier       # Dedicated conflict verification persona!
    require_test_review: true
  merge_mode: squash

task_memory:
  initiative:
    - key: discovery_notes
      file: discovery.md
    - key: decisions
      file: decisions.md
    - key: plan_spec
      file: plan.yaml
  change:
    - key: impl_notes
      file: impl-notes.md
    - key: review_comments
      file: review-comments.json
    - key: conflict_report
      file: conflict-report.md

stages:
  - id: enqueue
    label: "Triage & Enqueue"
    kind: human
    board_column: intake
    prompt: "Confirm target repos, priority, and delivery overrides before spending tokens."
    transitions:
      start: discover
      cancel: $cancelled

  - id: discover
    label: "Codebase Discovery"
    kind: harness
    board_column: discover
    persona: staff-explorer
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
    interactive_tools: [ask, brief, grill]
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 8192 }
        - { scope: task, keys: [initiative.discovery_notes] }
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
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
        - { scope: task, keys: [initiative.discovery_notes, initiative.decisions] }
      write: [task.initiative.plan_spec]
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff

  - id: plan_signoff
    label: "Plan Sign-Off"
    kind: human
    board_column: plan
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
      all_merged: doc                      # Configurable: set `$completed` to skip closing doc!
      plan_invalidated: plan
    stages:
      - id: implement
        label: "Implement Change"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 3
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.plan_spec, change.review_comments, change.conflict_report] }
          write: [task.change.impl_notes]
          in_repo_memory_editable: true    # Edits to repo's `in_repo_memory_paths` land inside this PR!
        transitions:
          pass: test_review
          plan_broken: $replan

      - id: test_review
        label: "Test, Review & Arch Check"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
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
        review_artifacts: [review.md, engine-arch-check.json, docs-diff.md]
        transitions:
          approve: push_pr
          revise: implement

      - id: push_pr
        label: "Push & Open PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait

      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_review_cycles: 5
        sensor:
          provider: github_pr
          poll_interval_secs: 90
          ignore_authors: ["dependabot[bot]"]
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          approved_and_green: merge        # Omit or remove to wait strictly for manual GitHub merge
          merged_externally: $change_done

      - id: merge
        label: "Automated Merge"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        require_human_confirm: true        # Optional safety confirmation before running `gh pr merge`
        transitions:
          pass: $change_done
          conflict: conflict_resolve

      - id: conflict_resolve
        label: "Resolve Rebase Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 2
        memory:
          read:
            - { scope: repo, max_bytes: 8192 }
            - { scope: task, keys: [initiative.plan_spec, change.conflict_report] }
        transitions:
          pass: merge_verify

      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier            # Dedicated verifier checking semantic intent & clean diff
        outputs: [merge-verify.md]
        transitions:
          pass: test_review                # Mandatory full test_review re-run before push/merge!
          fail: conflict_resolve

  - id: doc
    label: "Closing Docs & Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.plan_spec, initiative.decisions] }
      propose_promotions: [project, repo, workflow_type, persona]
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
```

### 4.3 Built-In Workflow Catalog & Storage
- **Built-in templates shipped with `factoryd`:**
  1. `feature-sdlc-v2` — Full multi-Change SDLC shown above.
  2. `bugfix-fast-v2` — `reproduce -> implement -> test_review -> push_pr -> pr_review_wait -> merge`.
  3. `refactor-stacked-v2` — `discover -> plan -> plan_signoff -> execute_changes(branch_strategy: stacked, strict_arch_blocking: true) -> doc`.
  4. `research-spike-v2` — `discover -> discuss -> brief_signoff(human) -> doc` (**zero PRs**, outputs ADR + memory proposals).
  5. `doc-sync-v2` — `discover -> doc -> pr_signoff(human) -> push_pr -> pr_review_wait`.
- **Source of truth:** Central Git-backed Factory Config/Memory Repo (`<factory_root>/workflows/*.yaml`), with optional project-level override (`<repo>/.factory/workflows/*.yaml`) honored **only** when `project.trust_project_workflows == true` (mirroring `trust_project_pi` security posture).

---

## 5. First-Class `Plan` & `Change` Entities

### 5.1 Structured `plan.yaml` Schema

```yaml
plan_version: 1
summary: "Roll out idempotency keys across API, SDK, and Web in 3 reviewable Changes."
delivery_override:
  branch_strategy: stacked        # Optional Plan-level override
  closing_doc_stage: true         # Optional Plan-level toggle for closing doc stage
changes:
  - id: ch-01-schema
    title: "Add idempotency_keys migration and domain types"
    target_repos: [atlas-api]
    depends_on: []
    acceptance_criteria:
      - "Migration adds unique (tenant_id, key) index"
      - "Unit tests verify replay and conflict"

  - id: ch-02-middleware
    title: "Enforce Idempotency-Key header on POST /checkout"
    target_repos: [atlas-api]
    depends_on: [ch-01-schema]
    acceptance_criteria:
      - "Concurrent duplicate requests return identical response"

  - id: ch-03-sdk-web
    title: "Propagate Idempotency-Key in TypeScript SDK and Web Checkout"
    target_repos: [atlas-sdk, atlas-web]
    depends_on: [ch-02-middleware]
```

### 5.2 Scheduling & Mid-Flight Invalidation
- **Scheduling (`execution`):**
  - `sequential` *(default)*: Executes Changes strictly in topological `plan.yaml` order (`ch-01` → `ch-02` → `ch-03`), respecting `delivery.branch_strategy` (wait for merge under `rebase_on_main`, or start after `start_next_after` under `stacked`).
  - `dependency_dag` *(opt-in)*: Launches any Change whose `depends_on` predecessors have satisfied their readiness condition in its own isolated worktree concurrently (bounded by project/node concurrency limits).
- **Mid-Flight Invalidation (`delivery.on_plan_invalidated`):**
  - `escalate_human` *(default)*: Freezes unstarted Changes and transitions the Run to `NeedsIntervention` with the triggering Change's rationale; the operator chooses in Web/TUI to **Replan (`Plan v2`)**, **Patch Current Change**, or **Split into New Requirement**.
  - `auto_replan_v2` *(opt-in)*: Freezes all `Merged` Changes as immutable facts in `Plan v1`, automatically invokes `plan` with the merged diffs + failure rationale to produce **`Plan v2`**, and pauses at `plan_signoff` (`kind: human`) before resuming remaining Changes.

---

## 6. External PR Review & Merge Sensor (`ExternalEvent` API)

### 6.1 Unified `ExternalEvent` Contract

Both the **zero-inbound scheduled coordinator poller** (shipped first) and future **GitHub Action / webhook push plugins** emit the exact same normalized `ExternalEvent`:

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ExternalEvent {
    PrReviewComment {
        change_id: String,
        repo_slug: String,
        pr_number: u64,
        comment_id: String,       // Deduplication cursor key!
        author: String,
        body: String,
        path: Option<String>,
        line: Option<u32>,
        ts_ms: i64,
    },
    PrChangesRequested {
        change_id: String,
        repo_slug: String,
        pr_number: u64,
        review_id: String,
        author: String,
        body: String,
        ts_ms: i64,
    },
    PrChecksFailed {
        change_id: String,
        repo_slug: String,
        pr_number: u64,
        head_sha: String,
        failed_checks: Vec<String>,
        details_url: Option<String>,
        ts_ms: i64,
    },
    PrApprovedAndGreen {
        change_id: String,
        repo_slug: String,
        pr_number: u64,
        head_sha: String,
        ts_ms: i64,
    },
    PrMerged {
        change_id: String,
        repo_slug: String,
        pr_number: u64,
        merge_commit_sha: String,
        merged_by: Option<String>,
        ts_ms: i64,
    },
    PrClosedWithoutMerge {
        change_id: String,
        repo_slug: String,
        pr_number: u64,
        ts_ms: i64,
    },
}
```

### 6.2 Deduplication, Batching & Safety Rules
1. **Durable Cursor (`external_waits.cursor_json`):** Records `last_seen_comment_ids`, `last_seen_review_ids`, and `last_checked_head_sha` in SQLite so daemon restarts never replay old PR comments into duplicate fix loops.
2. **Comment Coalescing:** A single poll pass batches all new review comments on the PR into one `artifacts/review-comments.json` artifact (also copied into `task.change.review_comments`) before transitioning once to `implement` — preventing 5 review comments in one review from spawning 5 separate fix attempts.
3. **Self-Authored & Bot Filtering:** Ignores comments from configured `ignore_authors` and comments previously posted by the factory itself.
4. **Loop Protection:** `max_review_cycles` caps how many `pr_review_wait -> implement -> push_pr` cycles run before escalating to `NeedsIntervention`.
5. **Dual Merge Support:**
   - If a human clicks Merge on GitHub, the sensor emits `PrMerged` → matches `merged_externally: $change_done` → skips `merge` stage, records `merge_commit_sha`, and triggers downstream Change start / restack.
   - If `approved_and_green: merge` is configured, the engine enters the `merge` harness stage (`release-operator` Persona, optionally gated by `require_human_confirm: true`).

---

## 7. Branch & PR Strategies: Rebase-on-Main vs. Stacked PRs

### 7.1 Strategy Comparison & Hierarchy
Configuration cascades cleanly: **Global Default → Project → Workflow → Plan override** (`rebase_on_main` default; `stacked` opt-in).

```mermaid
flowchart TB
    P1[Change 1 PR #101 Merged via Squash\nold head: sha_c1_head -> main: sha_main_new] --> Detect[Sensor emits PrMerged]
    Detect --> Mode{Branch Strategy?}
    Mode -- rebase_on_main --> NextMain[Spawn Change 2 worktree directly\noff updated origin/main]
    Mode -- stacked --> Lease{Takeover Lease\non Change 2?}
    Lease -- Active --> Hold[Hold Restack\nMark NeedsRestack]
    Lease -- None --> Rebase["git rebase --onto origin/main <sha_c1_head> feat/ch-02"]
    Rebase -- Clean --> Retarget["gh pr edit #102 --base main\ngit push --force-with-lease"]
    Rebase -- Conflict --> Resolve[conflict_resolve: careful-implementer]
    Resolve --> Verify[merge_verify: merge-verifier Persona]
    Verify --> TestRev[Mandatory test_review re-run]
    TestRev -- Pass --> Retarget
```

### 7.2 Mandatory Stacked PR Safety Mechanics
1. **Squash-Safe `rebase --onto`:** Each stacked `Change` persists `parent_change_id` and `parent_head_sha_at_branch`. When the parent PR squash-merges into `main`, the engine runs:
   - `git fetch origin <default_branch>`
   - `git rebase --onto origin/<default_branch> <parent_head_sha_at_branch> <change_branch>`
   - `gh pr edit <pr_number> --base <default_branch>`
   - `git push --force-with-lease`
   This completely eliminates the classic duplicate-commit conflict bug caused by naive `git rebase origin/main` after a GitHub squash merge.
2. **Restack Timing Default (`on_parent_merge`):** Downstream stacked Changes restack once when their parent merges (avoiding CI storms and noisy force-pushes on every minor parent review comment). Projects can still opt into `restack_timing: eager`.
3. **Dedicated `merge-verifier` Persona on Conflicts:** When `conflict_policy.mode == harness_resolve` and a rebase hits a conflict:
   - Engine writes `conflict-report.md` (conflicting files, parent merge diff, conflict markers) into `task.change.conflict_report`.
   - `conflict_resolve` (`careful-implementer`) resolves markers and completes the rebase.
   - **`merge_verify` (`merge-verifier` Persona)** inspects the resolution diff against both parent and Change intent to verify zero silent regressions or dropped parent fixes.
   - **Mandatory `test_review`** re-runs full tests + Cross-Arch + Living-Docs before any push or merge!
4. **Takeover Protection:** Automatic rebase, restack, and `git push --force-with-lease` are **strictly refused** while `PausedForTakeover` is active on that Change.

---

## 8. Orthogonal 6-Dimension Memory Matrix & Governance

### 8.1 Three Axes, Six First-Class Dimensions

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

### 8.2 Layout & Deterministic Slicing
- **Factory Memory Git Repo (`<memory_root>/`):**
  - `global/*.md` — Org standards, security policies (`strict_pr`)
  - `projects/<project_slug>/topology.yaml` & `*.md` — Cross-repo topology (`strict_pr`) & ADRs/contracts (`approval_gate`)
  - `repos/<repo_slug>/*.md` — Private/local repo quirks, flaky tests (`auto_with_awareness`)
  - `workflows/<workflow_id>/*.md` — Workflow-type playbooks & checklists (`auto_with_awareness`)
  - `personas/<persona_id>/*.md` — Role-specific traps & heuristics (`auto_with_awareness`)
- **Hybrid In-Repo Memory (`repository.in_repo_memory_paths`):**
  - Each `Repository` may declare optional paths such as `["AGENTS.md", "docs/adr/", ".factory/memory/"]`.
  - Indexed read-only into SQLite FTS5 with `source_kind = InRepo` (tagged visually in Hub & bundles so provenance is always clear).
  - Agent updates to `in_repo_memory_paths` are **applied directly inside the Change's own PR worktree** during `implement`/`doc` (never silently committed out-of-band!), reviewed atomically alongside the code diff.
- **Coordinator-Managed Ephemeral Task Memory (`MemoryLayer::Task`):**
  - Materialized per stage bundle under `<stage_dir>/task-memory/` and tracked in SQLite (`task_memory_entries` keyed by `(run_id, change_id_or_empty, key)` + `sha256`).
  - Zero target-repo git clutter; survives restarts; shared cleanly across `initiative` keys (all Changes) vs. isolated `change` keys (e.g., `review_comments`, `conflict_report`).
- **Deterministic Per-Stage Slicing:** `compile_memory_slice_v2` evaluates each stage's `memory.read` list in declared order under explicit per-scope `max_bytes` caps, producing one reproducible `memory-slice.md` with source provenance headers and SHA-256 manifest.

### 8.3 3-Tier Governance & The Awareness Feed ("Raising Awareness")

| Target Scope | Default Policy | Mutation Path | Hard Floor |
|---|---|---|---|
| `Global`, `topology.yaml`, `in_repo_memory_paths` | `strict_pr` | Explicit Approval Gate or PR (in-repo edits ride in the Change PR) | **Never** auto-applied silently |
| `Project` ADRs & contracts | `approval_gate` | Diff card at gate / Hub queue (1-click Accept / Edit / Reject) | Overridable per project |
| `Repository` (factory-repo), `WorkflowType`, `Persona` | `auto_with_awareness` | Atomic write + Git commit in Factory Memory Repo (`[run:<id> change:<id> persona:<id>]`) + `memory_awareness_events` row | Bounded diff size, symlink-safe, idempotent marker, 1-click **Revert** |

**Awareness Feed UX (Web Hub & TUI):**
- Non-blocking top-bar badge (`N unread memory updates`) — never pauses a PR or merge!
- Each Awareness Event shows: timestamp, scope badge (`repo` / `workflow_type` / `persona`), source Run/Change/Persona link, unified diff, Git commit SHA, and three 1-click actions:
  1. **Acknowledge** (marks `acknowledged_at_ms`)
  2. **Edit** (opens inline Markdown editor + atomic commit + FTS5 re-index)
  3. **Revert** (reverts the exact promotion marker/commit in Factory Memory Repo, re-indexes FTS5 under `memory_sync_lock`, and marks `reverted_at_ms`)

---

## 9. SQLite Schema Migration (`0004_workflow_v2_plans_memory.sql`) & M1a Compatibility

### 9.1 New Tables & Additive Columns
- `requirements`: add `workflow_type TEXT NOT NULL DEFAULT 'feature'`.
- `repositories`: add `in_repo_memory_paths_json TEXT NOT NULL DEFAULT '[]'`.
- `plans`: `(id, run_id, version, status, summary, plan_yaml, delivery_override_json, created_at_ms, approved_at_ms, UNIQUE(run_id, version))`.
- `changes`: `(id, run_id, plan_id, slug, title, target_repos_json, depends_on_json, acceptance_criteria_json, workspace_json, pr_set_json, branch_strategy, parent_change_id, parent_head_sha, status, current_stage, review_cycle_count, created_at_ms, updated_at_ms, merged_at_ms)`.
- `stage_attempts`: add nullable `change_id TEXT REFERENCES changes(id)`, `stage_kind TEXT NOT NULL DEFAULT 'harness'`, `board_column TEXT NOT NULL DEFAULT 'implement'`, `stage_label TEXT`.
- `external_waits`: `(id, run_id, change_id, attempt_id, provider, status, sensor_config_json, cursor_json, created_at_ms, resolved_at_ms, consumed_at_ms)`.
- `task_memory_entries`: `(id, run_id, change_id, scope_kind, mem_key, content, content_sha256, updated_at_ms, UNIQUE(run_id, COALESCE(change_id, ''), scope_kind, mem_key))`.
- `memory_docs`: add `source_kind TEXT NOT NULL DEFAULT 'factory_repo'` (extend `layer` enum to include `workflow_type`, `persona`, `task`).
- `memory_awareness_events`: `(id, proposal_id, run_id, change_id, persona_id, target_layer, scope_id, rel_path, commit_sha, diff_markdown, status, created_at_ms, acknowledged_at_ms, reverted_at_ms)`.

### 9.2 Backward Compatibility With M1a
- Existing M1a `runs` (which have `change_id IS NULL` and `version: 1` `DEFAULT_WORKFLOW_YAML`) continue loading and executing cleanly via a deterministic `v1 -> v2` in-memory workflow adapter.
- Legacy `MemoryLayer::Run` values deserialize cleanly as `MemoryLayer::Task` via `#[serde(alias = "run")]`.

---

## 10. Stress-Test Invariants & Phased Implementation Order

### Key Edge Cases Enforced by Construction
1. **Duplicate PR Comment Replay After Crash:** Sensor persists `cursor_json` atomically alongside the `ExternalEvent` transition (`consumed_at_ms`), guaranteeing each review comment triggers at most one fix cycle.
2. **Manual GitHub Merge Racing Automated `merge` Stage:** Before `release-operator` executes `gh pr merge`, it checks live PR state; if already merged externally, it emits `StageCompleted(Pass)` with the external `merge_commit_sha` cleanly instead of failing.
3. **Human Takeover During Stacked Restack:** Restack checks `PausedForTakeover` under the per-Change lock and defers cleanly until handback.
4. **In-Repo Memory Symlink / Path Escape:** `in_repo_memory_paths` scanning and slicing strictly reuse symlink-safe canonical containment inside the repository root (identical to `factory-memory` and `factory-transport`).
5. **Memory Awareness Revert Safety:** 1-click Revert holds `memory_sync_lock` + canonical `memory_target_lock` and verifies the target file contains the expected promotion marker before rolling back and re-indexing FTS5.

### Delivery Sequence (Before M1b Cockpit UI/TUI)
1. **M1b-Pre PR 1 (`feat/v2-domain-plans-memory`):** `factory-domain` v2 types + `ts-rs` codegen, `factory-store` migration `0004`, and `factory-memory` 6-dimension Orthogonal Hybrid Memory + Awareness Feed + 1-click Revert.
2. **M1b-Pre PR 2 (`feat/v2-engine-sensors-stacked-prs`):** `factory-engine` v2 generic `harness`/`human`/`wait`/`change_loop` evaluator, `Plan` → `Change` scheduler, squash-safe `rebase_on_main`/`stacked` restacker + `merge-verifier` persona, and scheduled `github_pr` poller in `factoryd`.
3. **M1b PR 1–3:** Build the **Interactive Branching DAG Task-History Graph**, **Full 6-Pillar Factory Hub** (including Awareness Feed & Workflow Catalog), and **Ratatui Native TUI Cockpit** directly on top of the v2 model with zero throwaway work.
