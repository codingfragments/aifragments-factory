# Workflow: `ralph-oracle-v2` (Ralph Wiggum — Bounded Autonomous Oracle Loop)

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `ralph-oracle-v2` |
| **Workflow Family** | `ralph-oracle` |
| **Branch Strategy** | `rebase_on_main` (merge mode: `squash`) |
| **Plan Invalidation** | `auto_replan_v2` (up to `3` revisions) |
| **Change Execution** | **`dependency_dag`** (`plan.yaml#changes`) |
| **Human Gates** | **1** (`plan_signoff` only — **zero human gates inside the autonomous loop**, head-bound `merge` confirm still active) |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | **`6144` bytes (`6 KiB`)** |

---

## Short Summary
Bounded autonomous fresh-context loop iterating against a deterministic test/build oracle with zero inner human gates.

## Best Use
Mechanical migrations, SDK/dependency upgrades, lint or strict-typing sweeps, test backfills, and batch refactors with an unambiguous compiler/test oracle.

## Detailed Overview
Ralph-Wiggum-style autonomous iteration playbook built for verifiable batch work. After upfront checklist planning and a single human plan approval, each Change runs in a fresh isolated worktree iterating between `careful-implementer` and `test-verifier` (deterministic test/build/typecheck oracle) with **zero inner human sign-off gates** until green—bounded safely by `max_retries: 6`, Persona `stage_budget_cap_usd`, and the Human Takeover Lease—then opens PRs and polls CI/review automatically.

---

## Stage Pipeline

```mermaid
flowchart LR
    Scope["discover_scope\n(staff-explorer)"] --> Plan["plan\n(Plan Atomic Oracle Checklist · staff-architect)"]
    Plan --> PS{"plan_signoff\n(human, allow_plan_edit)"}
    PS -- revise --> Plan
    PS -- approve --> Loop

    subgraph Loop["oracle_loop (change_loop · dependency_dag · 0 inner human gates)"]
        Iter["implement\n(Iterate Against Oracle · careful-implementer, max_retries: 6)"] --> Oracle["test_review\n(Run Deterministic Oracle · test-verifier, max_retries: 6)"]
        Oracle -- backtrack_implement --> Iter
        Oracle -- pass --> Push["push_pr\n(release-operator)"]
        Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
        Wait -- "review/ci feedback" --> Iter
        Wait -- "restack_conflict" --> CR["conflict_resolve\n(careful-implementer)"]
        CR --> MV["merge_verify\n(merge-verifier)"]
        MV -- pass --> Oracle
        MV -- fail --> CR
        Wait -- "approved_and_green" --> Mrg["merge\n(release-operator, confirm)"]
        Mrg -- conflict --> Int(["$needs_intervention"])
    end

    Loop -- all_merged --> Doc["compound_docs\n(docs-curator)"]
```

---

## Safety Guardrails
Because `ralph-oracle-v2` removes inner pre-PR human gates to maximize hands-off throughput, it relies on four hard safety boundaries:
1. **Upfront `plan_signoff` (`allow_plan_edit: true`):** Confirm exact oracle commands and file scope before any worker launches.
2. **Mathematical Cycle Caps (`max_retries: 6`, `max_cycles: 5`, `max_plan_revisions: 3`):** Runaway retry loops escalate cleanly to `NeedsIntervention`.
3. **Per-Stage USD Budget Caps (`stage_budget_cap_usd`):** Configure Persona caps in `/hub?tab=personas` to bound spend per attempt.
4. **Head-Bound Merge Confirmation (`require_human_confirm: true`) & Human Takeover Lease:** No PR merges without SHA-pinned confirmation, and typing in a live Rex pane freezes automation immediately.

---

## Stage Reference

### Outer Stages
| Stage ID | Kind | Column | Persona | Key Outputs | Transitions |
|---|---|---|---|---|---|
| `discover_scope` | `harness` | `discover` | `staff-explorer` | `scope.md` (targets + oracle commands) | `pass -> plan` |
| `plan` *(Plan Atomic Oracle Checklist)* | `harness` | `plan` | `staff-architect` | `plan.md`, `plan.yaml` | `pass -> plan_signoff` |
| `plan_signoff` | `human` | `plan` | — | Reviews `scope.md`, `plan.md`, `plan.yaml` (`allow_plan_edit: true`) | `approve -> oracle_loop`, `revise -> plan`, `cancel -> $cancelled` |
| `oracle_loop` | `change_loop` | `implement` | — | `source: plan.yaml#changes`, **`dependency_dag`** | `all_merged -> compound_docs`, `plan_invalidated -> plan` |
| `compound_docs` | `harness` | `done` | `docs-curator` | `docs-summary.md`, `memory-proposals.json` | `pass -> $completed` |

### Inner Change Loop (`oracle_loop`)
| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `implement` *(Iterate Against Oracle)* | `harness` | `implement` | `careful-implementer` | `oracle-notes.md`, `max_retries: 6`, `in_repo_memory_editable: true` | `pass -> test_review`, `plan_broken -> $replan` |
| `test_review` *(Run Deterministic Oracle)* | `harness` | `verify` | `test-verifier` | `tests`, `test-report.json`, `oracle-notes.md`, `max_retries: 6` | `pass -> push_pr`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $change_done`, `restack_conflict -> conflict_resolve`, feedback -> `implement` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true` | `pass -> $change_done`, `conflict -> $needs_intervention` |
| `conflict_resolve` | `harness` | `implement` | `careful-implementer` | `conflict-resolution.md` | `pass -> merge_verify` |
| `merge_verify` | `harness` | `verify` | `merge-verifier` | `merge-verify.md` | `pass -> test_review`, `fail -> conflict_resolve` |

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow ralph-oracle-v2 \
  --title "Migrate all Svelte stores to runes and pass strict svelte-check" \
  --desc "Split packages into atomic Changes; oracle is pnpm check && pnpm test && pnpm build."
```
