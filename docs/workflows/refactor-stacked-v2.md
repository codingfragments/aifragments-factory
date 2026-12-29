# Workflow: `refactor-stacked-v2`

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `refactor-stacked-v2` |
| **Workflow Family** | `refactor-stacked` |
| **Branch Strategy** | **`stacked`** (`start_next_after: push_pr`, `restack_timing: on_parent_merge`, `retarget_base: true`, `restack_verifier_persona: test-verifier`) |
| **Plan Invalidation** | `auto_replan_v2` (up to `3` revisions) |
| **Change Execution** | `sequential` (`plan.yaml#changes`) |
| **Human Gates** | 2 (`plan_signoff`, `pr_signoff`) + head-bound `merge` confirm |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
Stacked multi-PR refactor with squash-safe restacking, `merge-verifier` audits, and strict Cross-Arch checks.

## Best Use
Large multi-PR refactors, module extractions, or cross-repo migrations where stacked PRs keep human review velocity high.

## Detailed Overview
Architecture-focused refactoring playbook that decomposes large structural changes into a linear stack of small, reviewable PRs. Each Change branches off its predecessor immediately after `push_pr` so human reviews stay unblocked; when a parent squash-merges into `main`, the coordinator automatically runs squash-safe `git rebase --onto`, retargets the child PR base, and routes any conflicts through `careful-implementer` followed by semantic `merge-verifier` auditing.

---

## Stage Pipeline

```mermaid
flowchart LR
    Disc["discover\n(staff-explorer)"] --> Pln["plan\n(staff-architect -> plan.yaml)"]
    Pln --> PS{"plan_signoff\n(human, allow_plan_edit)"}
    PS -- revise --> Pln
    PS -- approve --> Loop

    subgraph Loop["execute_changes (change_loop · stacked)"]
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
| Stage ID | Kind | Column | Persona | Key Outputs | Transitions |
|---|---|---|---|---|---|
| `discover` | `harness` | `discover` | `staff-explorer` | `discovery.md` | `pass -> plan` |
| `plan` | `harness` | `plan` | `staff-architect` | `plan.md`, `plan.yaml` | `pass -> plan_signoff` |
| `plan_signoff` | `human` | `plan` | — | Reviews `plan.md`, `plan.yaml` (`allow_plan_edit: true`) | `approve -> execute_changes`, `revise -> plan`, `cancel -> $cancelled` |
| `execute_changes` | `change_loop` | `implement` | — | `source: plan.yaml#changes`, `sequential` stacked PRs | `all_merged -> doc`, `plan_invalidated -> plan` |
| `doc` | `harness` | `done` | `docs-curator` | `docs-summary.md`, `memory-proposals.json` | `pass -> $completed` |

### Inner Change Loop (`execute_changes`)
| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `implement` | `harness` | `implement` | `careful-implementer` | Stacked branch implementation | `pass -> test_review`, `plan_broken -> $replan` |
| `test_review` | `harness` | `verify` | `adversarial-reviewer` *(or `test-verifier` on clean `post_restack_verify`)* | `verification-report.md`, `arch-check.json` (`tests`, `cross-arch`, `living-docs`) | `pass -> pr_signoff`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `pr_signoff` | `human` | `pr_and_merge` | — | Reviews `review.md`, `engine-arch-check.json`, `merge-verify.md` | `approve -> push_pr`, `revise -> implement` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` (unblocks next stacked Change) | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $change_done`, `restack_conflict -> conflict_resolve`, feedback -> `implement` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true` | `pass -> $change_done`, `conflict -> conflict_resolve` |
| `conflict_resolve` | `harness` | `implement` | `careful-implementer` | Reads `conflict-report.md`, `original.diff`, `parent-merge.diff` | `pass -> merge_verify` |
| `merge_verify` | `harness` | `verify` | `merge-verifier` | Semantic audit (`merge-verify.md`) against SHA-256-pinned diffs | `pass -> test_review`, `fail -> conflict_resolve` |

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow refactor-stacked-v2 \
  --title "Extract billing storage adapter into dedicated crate" \
  --desc "Split storage traits, migrate callers, and remove legacy adapter in stacked PRs."
```
