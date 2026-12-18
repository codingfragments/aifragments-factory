# Workflow: `superpowers-tdd-v2` (Superpowers + Strict Test-First Isolation)

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `superpowers-tdd-v2` |
| **Workflow Family** | `superpowers-tdd` |
| **Branch Strategy** | `rebase_on_main` (merge mode: `squash`) |
| **Change Execution** | `sequential` (`plan.yaml#changes`) |
| **Human Gates** | 2 (`plan_signoff`, `pr_signoff`) + head-bound `merge` confirm |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
Superpowers brainstorm, strict test-first writer/implementer isolation, and two-stage spec + quality review.

## Best Use
Security-sensitive code, core domain invariants, public APIs, and bug-prone modules where strict TDD and independent two-stage review matter most.

## Detailed Overview
High-assurance engineering playbook combining Obra Superpowers discipline with strict Test-First isolation. Starts with interactive brainstorming and micro-planning before touching code, then enforces three separated execution contexts per Change:
1. **`write_failing_tests` (`test-verifier`)** authors failing unit/integration tests strictly from `design.md` and `acceptance_criteria` before any production code exists.
2. **`implement` (`Green: Implement Without Gaming Tests`, `careful-implementer`)** writes production code to pass those tests without weakening or deleting assertions.
3. **Two-Stage Review:** **`test_review` (`Review Stage 1: Spec Compliance`, `test-verifier`)** verifies behavioral spec compliance and test integrity first, followed by **`code_quality_review` (`Review Stage 2: Adversarial Code Quality`, `adversarial-reviewer`)**—running on an independent model family by default—auditing architecture, edge cases, error handling, and living docs.

---

## Stage Pipeline

```mermaid
flowchart LR
    BS["brainstorm\n(staff-architect: ask/brief/grill)"] --> MP["micro_plan\n(staff-architect -> plan.yaml)"]
    MP --> PS{"plan_signoff\n(human, allow_plan_edit)"}
    PS -- revise --> MP
    PS -- back_to_brainstorm --> BS
    PS -- approve --> Loop

    subgraph Loop["execute_tdd (change_loop · sequential)"]
        Red["write_failing_tests\n(test-verifier)"] --> Green["implement\n(Green · careful-implementer)"]
        Green --> R1["test_review\n(Stage 1: Spec Compliance · test-verifier)"]
        R1 -- backtrack_implement --> Green
        R1 -- pass --> R2["code_quality_review\n(Stage 2: Code Quality · adversarial-reviewer)"]
        R2 -- backtrack_implement --> Green
        R2 -- pass --> Sign{"pr_signoff\n(human)"}
        Sign -- revise --> Green
        Sign -- approve --> Push["push_pr\n(release-operator)"]
        Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
        Wait -- "review/ci feedback" --> Green
        Wait -- "restack_conflict" --> CR["conflict_resolve\n(careful-implementer)"]
        CR --> MV["merge_verify\n(merge-verifier)"]
        MV -- pass --> R1
        MV -- fail --> CR
        Wait -- "approved_and_green" --> Mrg["merge\n(release-operator, confirm)"]
        Mrg -- conflict --> Int(["$needs_intervention"])
    end

    Loop -- all_merged --> Doc["compound_docs\n(docs-curator)"]
```

---

## Stage Reference

### Outer Stages
| Stage ID | Kind | Column | Persona | Key Outputs / Tools | Transitions |
|---|---|---|---|---|---|
| `brainstorm` | `harness` | `discover` | `staff-architect` | `design.md`, `ask`/`brief`/`grill` | `pass -> micro_plan` |
| `micro_plan` | `harness` | `plan` | `staff-architect` | `plan.md`, `plan.yaml` | `pass -> plan_signoff` |
| `plan_signoff` | `human` | `plan` | — | Reviews `design.md`, `plan.md`, `plan.yaml` (`allow_plan_edit: true`) | `approve -> execute_tdd`, `revise -> micro_plan`, `back_to_brainstorm -> brainstorm`, `cancel -> $cancelled` |
| `execute_tdd` | `change_loop` | `implement` | — | `source: plan.yaml#changes`, `sequential` | `all_merged -> compound_docs`, `plan_invalidated -> micro_plan` |
| `compound_docs` | `harness` | `done` | `docs-curator` | `docs-summary.md`, `memory-proposals.json` | `pass -> $completed` |

### Inner Change Loop (`execute_tdd`)
| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `write_failing_tests` | `harness` | `implement` | `test-verifier` | `failing-tests.md` (Red phase) | `pass -> implement`, `plan_broken -> $replan` |
| `implement` *(Green: Implement Without Gaming Tests)* | `harness` | `implement` | `careful-implementer` | `impl-notes.md`, `in_repo_memory_editable: true` (Green/Refactor phase) | `pass -> test_review`, `plan_broken -> $replan` |
| `test_review` *(Review Stage 1: Spec Compliance)* | `harness` | `verify` | `test-verifier` | `tests`, `spec-review.md`, `test-report.json` | `pass -> code_quality_review`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `code_quality_review` *(Review Stage 2: Adversarial Code Quality)* | `harness` | `verify` | `adversarial-reviewer` | `tests`, `cross-arch`, `living-docs`, `review.md`, `arch-check.json`, `docs-diff.md` | `pass -> pr_signoff`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `pr_signoff` | `human` | `pr_and_merge` | — | Reviews `failing-tests.md`, `spec-review.md`, `review.md`, `docs-diff.md` | `approve -> push_pr`, `revise -> implement` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $change_done`, `restack_conflict -> conflict_resolve`, feedback -> `implement` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true` | `pass -> $change_done`, `conflict -> $needs_intervention` |
| `conflict_resolve` | `harness` | `implement` | `careful-implementer` | `conflict-resolution.md` | `pass -> merge_verify` |
| `merge_verify` | `harness` | `verify` | `merge-verifier` | `merge-verify.md` | `pass -> test_review`, `fail -> conflict_resolve` |

---

## Memory & Compounding
- **Initiative Task Memory:** `design.md`, `plan.yaml`.
- **Change Task Memory:** `failing-tests.md`, `impl-notes.md`, `spec-review.md`, `review-comments.json`, `conflict-summary.md`.
- **Compounding:** `compound_docs` proposes promotions to `[project, repo, workflow_type, persona]`.

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow superpowers-tdd-v2 \
  --title "Implement RBAC token verification and rotation" \
  --desc "Enforce strict signature expiry, key rotation, and zero-trust boundary tests."
```
