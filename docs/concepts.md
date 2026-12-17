# Core Concepts & Canonical Glossary

**aifragments-factory** orchestrates parallel AI coding work across multiple projects, repositories, and machines as structured, inspectable engineering pipelines rather than ad-hoc terminal chats.

---

## 1. Work Hierarchy & Canonical Glossary

```text
Project (1..N Repositories)
 └── Requirement (1..N running concurrently, typed by `workflow_type`)
      └── Run (pinned instance of a Workflow playbook)
           ├── Outer Stages (`enqueue`, `discover`, `discuss`, `plan`, `plan_signoff`, `doc`)
           └── Plan v1..vN (first-class versioned entity declaring 1..N Changes)
                └── Change (1 PR or coordinated multi-repo PR set; isolated git worktree)
                     └── StageAttempt (one execution/retry of a `harness`, `human`, or `wait` stage)
```

| Term | Canonical Meaning |
|---|---|
| **Project** | A logical product or system spanning 1..N **Repositories**, shared architecture (`topology.yaml`), workflow preferences, and memory governance rules. |
| **Repository** | A concrete Git repository (`local_path`, `default_branch`, `arch_role`, and optional `in_repo_memory_paths`). |
| **Requirement** | A top-level unit of work tagged with a stable `workflow_family` (`feature-sdlc`, `bugfix-fast`, `refactor-stacked`, `research-spike`, `doc-sync`) tracked independently. Multiple requirements execute concurrently without colliding. |
| **Workflow** | A reusable, versioned YAML engineering playbook (`feature-sdlc-v2`, `bugfix-fast-v2`, etc.) belonging to a `workflow_family`. Pinned onto each Run at launch so edits never corrupt in-flight work. |
| **Plan** | A first-class, versioned entity (`plan.yaml` + `plan.md`) produced by planning and approved by a human, decomposing a Requirement into an ordered DAG of 1..N **Changes**. |
| **Change** | One concrete, mergeable delivery unit spawned from a Plan (a single-repo PR or coordinated cross-repo PR set) running its own `implement -> test_review -> push_pr -> pr_review_wait -> merge` loop in an isolated worktree. |
| **Stage** | A declared step in a Workflow with an explicit executor kind (`harness`, `human`, `wait`, or `change_loop`), a private display label, a global semantic `board_column`, memory rules, and named transitions. |
| **StageAttempt** | One concrete execution or retry of a Stage — forms a node in the branching Task-History DAG. |
| **Persona** | A centralized, versioned execution profile (instructions, ordered model failover chain, budget cap, skills, opt-in MCP allowlist) bound to `kind: harness` stages. |
| **Harness** | The underlying interactive coding-agent runtime (`pi.dev`, future Claude Code / Codex, or PTY fallback) running inside a multiplexer pane (Rex / Herder). |

- **Worktree Isolation:** Every `Change` gets its own git worktree and branch per affected repository, paired with a dedicated multiplexer session/pane so agents and humans never clobber each other's files or terminal state.

---

## 2. Generalized Workflows & Stage Executor Kinds

Workflows are configurable state-machine DAGs with **zero hardcoded stage names**. Every stage declares one of four executor kinds:

1. **`kind: harness`** — Spawns an interactive coding agent with a bound `Persona` inside Rex (`discover`, `discuss`, `plan`, `implement`, `test_review`, `push_pr`, `conflict_resolve`, `merge_verify`, `merge`, `doc`).
2. **`kind: human`** — Pure human decision phase (**zero harness, zero tokens, zero Rex pane**). Presents selected artifacts or plan checklists in the Web/TUI cockpit and waits for an explicit named decision (`start`, `approve`, `revise`, `cancel`).
3. **`kind: wait`** — Asynchronous external event phase (**zero harness, zero tokens**). Parks a `Change` in `WaitingForExternal` (e.g., `pr_review_wait`) while a zero-inbound scheduled coordinator sensor (or optional GitHub Action/webhook plugin) watches for PR review comments, failing CI checks, approvals, or external merges.
4. **`kind: change_loop`** — Fans out 1..N `Change`s declared in `plan.yaml`, executing them sequentially by default or concurrently via opt-in `dependency_dag` scheduling.

```mermaid
flowchart LR
    Enq["Enqueue\n(human)"] --> Disc["Discover\n(harness)"]
    Disc --> Dsc["Discuss\n(harness: ask/brief/grill)"]
    Dsc --> Pln["Plan\n(harness -> plan.yaml)"]
    Pln --> G1{"Plan Sign-Off\n(human, 0 tokens)"}
    G1 -- Revise --> Pln
    G1 -- Approved --> Loop

    subgraph Loop["Per-Change Loop (1..N Changes)"]
        Imp["Implement\n(harness)"] --> TR["Test & Review\n+ Cross-Arch + Docs"]
        TR -- Backtrack --> Imp
        TR -- Pass --> Push["Push / Open PR\n(harness)"]
        Push --> Wait["PR Awaiting Review\n(wait sensor, 0 tokens)"]
        Wait -- "Review Comment / CI Fail" --> Imp
        Wait -- "Approved + Green" --> Mrg["Merge\n(optional release-operator)"]
        Wait -- "Merged Externally" --> DoneC([Change Merged])
        Mrg --> DoneC
    end

    Loop -- "All Changes Merged" --> Doc["Closing Docs & Memory\n(configurable)"]
```

### Semantic Kanban Columns & Mixed Workflows
Projects routinely run mixed Workflow types (`feature-sdlc`, `bugfix-fast`, `refactor-stacked`, `research-spike`) side by side. Every stage declares a global **Semantic Board Column** (`Intake`, `Discover`, `Plan`, `Implement`, `Verify`, `PR & Merge`, `Done`) that structures the unified Swimlane Kanban, while each card visibly displays **both** its workflow's private stage label (e.g., `discuss`, `pr_review_wait`) and its global semantic type.

### Branch & PR Strategies (`rebase_on_main` vs. `stacked`)
Multi-Change Plans support hierarchical delivery configuration (**Global → Project → Workflow → Plan**):
- **`rebase_on_main` *(default)*:** Each Change starts cleanly off updated `origin/main` after the previous Change merges — zero cascading restack churn for fast merge loops.
- **`stacked` *(opt-in)*:** Dependent Change N branches off Change N-1 right after Change N-1 pushes its PR, maximizing review throughput when human PR reviews take hours. When the parent PR squash-merges into `main`, the coordinator automatically runs squash-safe `git rebase --onto origin/main <old_parent_sha>` and retargets the GitHub PR base to `main` (strictly blocked during any active Human Takeover Lease).
- **Conflict Resolution & `merge-verifier`:** When an automated rebase hits a merge conflict (under `harness_resolve`), `careful-implementer` resolves markers, a dedicated **`merge-verifier`** Persona verifies semantic intent and diff integrity, and a full `test_review` pass runs before any push or merge.

### Mid-Flight Plan Revisions
If Change #2 invalidates an earlier Plan assumption after Change #1 is already merged, behavior is configurable per workflow (`escalate_human` by default, or `auto_replan_v2` which freezes merged Changes as immutable history, drafts `Plan v2`, and pauses at `plan_signoff`).

---

## 3. Human-in-the-Loop Interactive Gates & Human Agency

- **Structured Embedded Decisions:** Interactive stages embed structured **`ask`** (2–4 option choice cards), **`brief`** (paced multi-section briefings with diagrams & inline comments), and **`grill`** (adversarial pre-mortem stress-testing) directly in the Web UI and TUI.
- **Human Agency Always Wins:** At any moment during any `harness` stage, the operator can send steering instructions or **switch their active Rex pane straight to the running agent**. Keyboard input in Rex immediately acquires a durable **`PausedForTakeover`** lease that freezes auto-advancement, restacks, force-pushes, and automated merges until explicit handback.

---

## 4. Differentiating Quality Gates

### Cross-Architecture Check
Validates a Change's diff against system-wide invariants before a PR reaches reviewers:
- Deterministic `topology.yaml` rules (`DeclaredRule` + `HardBlocker`) auto-backtrack by default.
- LLM-inferred architectural findings (`LlmInferred`) surface as actionable advisory cards at review gates unless `project.strict_arch_blocking` is enabled.
- Operates across **multiple repositories** within a Project so cross-cutting changes (e.g., API + SDK + Web) are verified coherently.

### Living Documentation Engine
Treats documentation as a first-class artifact alongside code and tests:
- Code-local docs and `in_repo_memory_paths` update inside each Change's own open PR (`living-docs` check in `test_review`).
- Cross-cutting narrative docs and Factory Memory Repo distillation run in a configurable closing `doc` stage after all Changes in a Plan merge (never mutating target code repositories outside an open PR).

---

## 5. Personas & Model Fallback Policies

A **Persona** is a centralized, versioned execution profile decoupled from any single coding-agent harness:
- **Built-In Roles:** `staff-explorer`, `staff-architect`, `careful-implementer`, `test-verifier`, `adversarial-reviewer`, `merge-verifier`, `release-operator`, and `docs-curator`.
- **Ordered Model Failover & Budget Caps:** Primary model plus ordered fallback chain with automatic failover on transient errors (`429`, `5xx`, timeouts), visible failover logging in the Task-History Graph, and hard per-stage budget caps.
- **Explicit 3-Layer Opt-In Tooling:** Skills, extensions, and MCP servers merge deterministically (`Global -> Project -> Persona`); personal `~/.pi/agent/mcp.json` is never silently inherited.

---

## 6. Orthogonal 6-Dimension Hybrid Memory

Institutional engineering knowledge is organized along **three orthogonal axes (six first-class dimensions)** so context compounds across runs without prompt bloat or silent rot:

| Axis | Dimension | Scope | Storage | Default Governance |
|---|---|---|---|---|
| **Domain (WHAT)** | **Global** | Org standards, security policies | Factory Memory Git Repo (`global/`) | `strict_pr` (never silent) |
| **Domain (WHAT)** | **Project** | `topology.yaml`, cross-repo ADRs, contracts | Factory Memory Git Repo (`projects/<slug>/`) | `strict_pr` (`topology.yaml`) / `approval_gate` (ADRs) |
| **Domain (WHAT)** | **Repository** | Build/test quirks, conventions, hot spots | **Hybrid:** Factory Memory Git Repo (`repos/<slug>/`) + optional `in_repo_memory_paths` (`AGENTS.md`, `docs/adr/`) | `auto_with_awareness` (factory-repo) / **edited inside Change PR** (in-repo) |
| **Craft (HOW)** | **Workflow-Type** | Playbook lessons per workflow (`bugfix-fast`, `refactor-stacked`) | Factory Memory Git Repo (`workflows/<id>/`) | `auto_with_awareness` |
| **Craft (HOW)** | **Persona** | Role heuristics (`adversarial-reviewer` traps, `merge-verifier` checks) | Factory Memory Git Repo (`personas/<id>/`) | `auto_with_awareness` |
| **Working (THIS)** | **Task** | Workflow-configured working memory (`initiative` & `change` scopes) | Coordinator workspace files + SQLite index (zero target-repo noise) | Ephemeral per Run/Change; promoted explicitly |

- **Per-Stage Deterministic Slicing:** Every stage declares exact `memory.read` scopes and byte budgets so `discover` receives broad architectural context while `implement` receives laser-focused repo rules, `plan.yaml`, and PR review comments.
- **3-Tier Governance & Awareness Feed:** High-impact rules (`Global`, `topology.yaml`, and `in_repo_memory_paths`) always require PR review or explicit approval. Low-risk operational learnings (`auto_with_awareness`) commit atomically to the Factory Memory Git Repo and surface in a non-blocking **Awareness Feed** with 1-click **Acknowledge**, **Edit**, and **Revert**.
