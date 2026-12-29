# Workflow: `gsd-waves-v2` (GSD — Spec-Driven Parallel Waves + UAT)

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `gsd-waves-v2` |
| **Workflow Family** | `gsd-waves` |
| **Branch Strategy** | **`stacked`** (`start_next_after: push_pr`, `restack_timing: on_parent_merge`, `retarget_base: true`, `restack_verifier_persona: test-verifier`) |
| **Change Execution** | **`dependency_dag`** (`plan.yaml#changes`, parallel wave fan-out) |
| **Human Gates** | 2 (`plan_signoff`, `uat_signoff`) + head-bound `merge` confirm |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | **`6144` bytes (`6 KiB`)** *(tight anti-context-rot cap)* |

---

## Short Summary
GSD spec-driven parallel waves with discuss-phase, dependency DAG fan-out, and UAT sign-off.

## Best Use
Medium-to-large greenfield features or milestone phases with multiple independent workstreams that benefit from parallel wave execution.

## Detailed Overview
Get-Shit-Done (GSD) context-engineered delivery playbook built to prevent context rot. Locks down gray areas in an interactive `discuss_phase` (`context.md`), decomposes work into atomic Changes grouped into dependency waves via `plan.yaml`, fans out independent Changes concurrently using `execution: dependency_dag` in isolated git worktrees with tight 6 KiB task memory budgets, verifies each Change goal-backwards against acceptance criteria, gates on human UAT, and compounds lessons into durable Factory Memory.

---

## Stage Pipeline

```mermaid
flowchart LR
    Res["research_phase\n(staff-explorer)"] --> Dsc["discuss_phase\n(staff-architect: ask/brief/grill)"]
    Dsc -- re_research --> Res
    Dsc --> Pln["plan_waves\n(staff-architect -> plan.yaml)"]
    Pln --> PS{"plan_signoff\n(human, allow_plan_edit)"}
    PS -- revise --> Pln
    PS -- back_to_discuss --> Dsc
    PS -- approve --> Loop

    subgraph Loop["execute_waves (change_loop · dependency_dag · stacked)"]
        Exec["implement\n(Execute Atomic Plan · careful-implementer)"] --> Ver["test_review\n(Goal-Backward Verification · test-verifier)"]
        Ver -- backtrack_implement --> Exec
        Ver --> UAT{"uat_signoff\n(human)"}
        UAT -- revise --> Exec
        UAT -- approve --> Push["push_pr\n(release-operator)"]
        Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
        Wait -- "review/ci feedback" --> Exec
        Wait -- "restack_conflict" --> CR["conflict_resolve\n(careful-implementer)"]
        CR --> MV["merge_verify\n(merge-verifier)"]
        MV -- pass --> Ver
        MV -- fail --> CR
        Wait -- "approved_and_green" --> Mrg["merge\n(release-operator, confirm)"]
        Mrg -- conflict --> Int(["$needs_intervention"])
    end

    Loop -- all_merged --> Doc["compound_docs\n(docs-curator)"]
```

---

## How Parallel Waves Work
In `plan_waves`, `staff-architect` structures `plan.yaml` so independent Changes have `depends_on: []` (Wave 1) and downstream Changes declare `depends_on: [<wave-1-slugs>]` (Wave 2, Wave 3, ...). Because `execute_waves` sets `execution: dependency_dag`, `select_ready_changes` launches every `Queued` Change whose predecessors are satisfied concurrently—each in its own isolated git worktree and fresh harness context.

---

## Stage Reference

### Outer Stages
| Stage ID | Kind | Column | Persona | Key Outputs / Tools | Transitions |
|---|---|---|---|---|---|
| `research_phase` | `harness` | `discover` | `staff-explorer` | `research.md` | `pass -> discuss_phase` |
| `discuss_phase` | `harness` | `discover` | `staff-architect` | `context.md`, `ask`/`brief`/`grill` | `pass -> plan_waves`, `re_research -> research_phase` |
| `plan_waves` | `harness` | `plan` | `staff-architect` | `plan.md`, `plan.yaml` (waves + `acceptance_criteria`) | `pass -> plan_signoff` |
| `plan_signoff` | `human` | `plan` | — | Reviews `context.md`, `plan.md`, `plan.yaml` (`allow_plan_edit: true`) | `approve -> execute_waves`, `revise -> plan_waves`, `back_to_discuss -> discuss_phase`, `cancel -> $cancelled` |
| `execute_waves` | `change_loop` | `implement` | — | `source: plan.yaml#changes`, **`dependency_dag`** | `all_merged -> compound_docs`, `plan_invalidated -> plan_waves` |
| `compound_docs` | `harness` | `done` | `docs-curator` | `docs-summary.md`, `memory-proposals.json` | `pass -> $completed` |

### Inner Change Loop (`execute_waves`)
| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `implement` *(Execute Atomic Plan)* | `harness` | `implement` | `careful-implementer` | `summary.md`, `in_repo_memory_editable: true` | `pass -> test_review`, `plan_broken -> $replan` |
| `test_review` *(Goal-Backward Verification)* | `harness` | `verify` | `test-verifier` | `tests`, `cross-arch`, `living-docs`, `verification.md`, `test-report.json` | `pass -> uat_signoff`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `uat_signoff` | `human` | `pr_and_merge` | — | Reviews `summary.md`, `verification.md`, `test-report.json` | `approve -> push_pr`, `revise -> implement` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $change_done`, `restack_conflict -> conflict_resolve`, feedback -> `implement` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true` | `pass -> $change_done`, `conflict -> $needs_intervention` |
| `conflict_resolve` | `harness` | `implement` | `careful-implementer` | `conflict-resolution.md` | `pass -> merge_verify` |
| `merge_verify` | `harness` | `verify` | `merge-verifier` | `merge-verify.md` | `pass -> test_review`, `fail -> conflict_resolve` |

---

## Memory & Compounding
- **Initiative Task Memory:** `research.md`, `context.md`, `plan.yaml`.
- **Change Task Memory:** `summary.md`, `verification.md`, `review-comments.json`, `conflict-summary.md`.
- **Compounding:** `compound_docs` proposes promotions to `[project, repo, workflow_type, persona]`.

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow gsd-waves-v2 \
  --title "Phase 2: Event webhooks & delivery dashboard" \
  --desc "Split schema, dispatcher, signing SDK, and dashboard into parallel waves."
```
