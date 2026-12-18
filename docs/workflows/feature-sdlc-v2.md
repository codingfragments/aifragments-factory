# Workflow: `feature-sdlc-v2`

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `feature-sdlc-v2` |
| **Workflow Family** | `feature-sdlc` |
| **Branch Strategy** | `rebase_on_main` (merge mode: `squash`) |
| **Change Execution** | `sequential` (`plan.yaml#changes`) |
| **Human Gates** | 3 (`enqueue`, `plan_signoff`, `pr_signoff`) + head-bound `merge` confirm |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
Full multi-PR feature pipeline with interactive discovery, human sign-offs, PR review wait, and closing docs.

## Best Use
Standard single- or multi-repo product features that benefit from upfront architectural alignment and clean sequential rebase-on-main PRs.

## Detailed Overview
End-to-end feature delivery playbook spanning triage, codebase discovery, interactive architecture discussion (`ask`/`brief`/`grill`), versioned multi-Change planning with human plan sign-off, sequential per-Change implementation, adversarial test/cross-architecture/living-docs verification, pre-PR human approval, zero-token external PR review polling, head-bound merge confirmation, conflict resolution with semantic `merge-verifier` auditing, and closing documentation plus memory distillation.

---

## Stage Pipeline

```mermaid
flowchart LR
    Enq["enqueue\n(human)"] --> Disc["discover\n(staff-explorer)"]
    Disc --> Dsc["discuss\n(staff-architect: ask/brief/grill)"]
    Dsc -- re_discover --> Disc
    Dsc --> Pln["plan\n(staff-architect -> plan.yaml)"]
    Pln --> PS{"plan_signoff\n(human, allow_plan_edit)"}
    PS -- revise --> Pln
    PS -- back_to_discuss --> Dsc
    PS -- approve --> Loop

    subgraph Loop["execute_changes (change_loop · sequential)"]
        Imp["implement\n(careful-implementer)"] --> TR["test_review\n(adversarial-reviewer)"]
        TR -- backtrack_implement --> Imp
        TR --> Sign{"pr_signoff\n(human)"}
        Sign -- revise --> Imp
        Sign -- approve --> Push["push_pr\n(release-operator)"]
        Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
        Wait -- "review/ci feedback" --> Imp
        Wait -- "restack_conflict" --> CR["conflict_resolve\n(careful-implementer)"]
        CR --> MV["merge_verify\n(merge-verifier)"]
        MV -- pass --> TR
        MV -- fail --> CR
        Wait -- "approved_and_green" --> Mrg["merge\n(release-operator, confirm)"]
        Mrg -- conflict --> CR
    end

    Loop -- all_merged --> Doc["doc\n(docs-curator)"]
```

---

## Stage Reference

### Outer Stages
| Stage ID | Kind | Column | Persona | Key Outputs / Tools | Transitions |
|---|---|---|---|---|---|
| `enqueue` | `human` | `intake` | — | Confirm target repos, priority, overrides | `start -> discover`, `cancel -> $cancelled` |
| `discover` | `harness` | `discover` | `staff-explorer` | `discovery.md` | `pass -> discuss` |
| `discuss` | `harness` | `discover` | `staff-architect` | `decisions.md`, `ask`/`brief`/`grill` | `pass -> plan`, `re_discover -> discover` |
| `plan` | `harness` | `plan` | `staff-architect` | `plan.md`, `plan.yaml` | `pass -> plan_signoff` |
| `plan_signoff` | `human` | `plan` | — | Reviews `plan.md`, `plan.yaml` (`allow_plan_edit: true`) | `approve -> execute_changes`, `revise -> plan`, `back_to_discuss -> discuss`, `cancel -> $cancelled` |
| `execute_changes` | `change_loop` | `implement` | — | `source: plan.yaml#changes`, `sequential` | `all_merged -> doc`, `plan_invalidated -> plan` |
| `doc` | `harness` | `done` | `docs-curator` | `docs-summary.md`, `memory-proposals.json` | `pass -> $completed` |

### Inner Change Loop (`execute_changes`)
| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `implement` | `harness` | `implement` | `careful-implementer` | `in_repo_memory_editable: true` | `pass -> test_review`, `plan_broken -> $replan` |
| `test_review` | `harness` | `verify` | `adversarial-reviewer` | `tests`, `cross-arch`, `living-docs` | `pass -> pr_signoff`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `pr_signoff` | `human` | `pr_and_merge` | — | Reviews `review.md`, `engine-arch-check.json`, `docs-diff.md` | `approve -> push_pr`, `revise -> implement` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $change_done`, feedback -> `implement`, `restack_conflict -> conflict_resolve` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true`, `merge-result.json` | `pass -> $change_done`, `conflict -> conflict_resolve` |
| `conflict_resolve` | `harness` | `implement` | `careful-implementer` | `conflict-resolution.md` | `pass -> merge_verify` |
| `merge_verify` | `harness` | `verify` | `merge-verifier` | `merge-verify.md` | `pass -> test_review`, `fail -> conflict_resolve` |

---

## Memory & Compounding
- **Initiative Task Memory:** `discovery.md`, `decisions.md`, `plan.yaml`.
- **Change Task Memory:** `impl-notes.md`, `review-comments.json`, `conflict-summary.md`.
- **Compounding:** Closing `doc` stage runs `docs-curator` with `propose_promotions: [project, repo, workflow_type, persona]` and `in_repo_memory_editable: false`.

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow feature-sdlc-v2 \
  --title "Add idempotency keys across API and SDK" \
  --description "Support Idempotency-Key header end-to-end with replay-safe storage."
```
